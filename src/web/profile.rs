//! Server-rendered, accessible table analytics. All counts come from a single profile.
use super::Workspace;
use oxigindb::{Database, QueryResult, Schema, Value};
use std::fmt::Write as _;

const TABLE: &str = r#"<svg viewBox="0 0 24 24" aria-hidden="true"><rect x="3" y="4" width="18" height="16" rx="2"/><path d="M3 9h18M3 14.5h18M10 9v11"/></svg>"#;
const REFRESH: &str = r#"<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M3 11a9 9 0 0 1 15-5l3 3m0-6v6h-6M21 13a9 9 0 0 1-15 5l-3-3m0 6v-6h6"/></svg>"#;
const ARROW: &str =
    r#"<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M4 12h16m-7-7 7 7-7 7"/></svg>"#;

fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn brief(s: &str) -> String {
    // Keep arbitrarily large text values out of the generated page.
    if let Some((i, _)) = s.char_indices().nth(128) {
        format!("{}…", esc(&s[..i]))
    } else {
        esc(s)
    }
}

fn number(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn ratio(n: u64, d: u64) -> f64 {
    if d == 0 {
        0.0
    } else {
        n as f64 / d as f64 * 100.0
    }
}

fn percent(n: u64, d: u64) -> String {
    match (n, d) {
        (_, 0) => "—".into(),
        (0, _) => "0%".into(),
        (n, d) if n == d => "100%".into(),
        _ => {
            let p = ratio(n, d);
            if p < 0.1 {
                "&lt;0.1%".into()
            } else if p > 99.9 {
                "&gt;99.9%".into()
            } else {
                format!("{p:.1}%")
            }
        }
    }
}

fn value(v: &Value) -> String {
    match v {
        Value::Text(s) if s.is_empty() => "<span class=\"p-muted\">′′</span>".into(),
        Value::Text(s) => {
            let text = brief(s);
            format!("<span class=\"p-clip\" title=\"{text}\">{text}</span>")
        }
        Value::Int(n) if *n < 0 => format!("−{}", number(n.unsigned_abs())),
        Value::Int(n) => number(*n as u64),
        Value::Real(x) => {
            let rounded = if x.0 == 0.0 {
                "0".into()
            } else if !(0.0001..1.0e10).contains(&x.abs()) {
                format!("{:.4e}", x.0)
            } else {
                format!("{:.4}", x.0)
                    .trim_end_matches('0')
                    .trim_end_matches('.')
                    .to_string()
            };
            format!("<span title=\"{x}\">{rounded}</span>")
        }
        Value::Bool(v) => v.to_string(),
        Value::Null => "<span class=\"p-muted\" title=\"No value\">—</span>".into(),
    }
}

const TYPES: [&str; 4] = ["INTEGER", "TEXT", "REAL", "BOOLEAN"];
const LABELS: [&str; 4] = ["Integer", "Text", "Real", "Boolean"];

struct Stat<'a> {
    name: &'a str,
    kind: usize,
    count: u64,
    nulls: u64,
    distinct: u64,
    summary: &'a [Value],
}

impl<'a> Stat<'a> {
    fn read(row: &'a [Value]) -> Option<Self> {
        use Value::*;
        let [
            Text(name),
            Text(ty),
            Int(count),
            Int(nulls),
            _,
            _,
            _,
            Int(distinct),
        ] = row
        else {
            return None;
        };
        Some(Self {
            name,
            kind: TYPES.iter().position(|k| k == ty)?,
            count: *count as u64,
            nulls: *nulls as u64,
            distinct: *distinct as u64,
            summary: &row[4..7],
        })
    }
}

fn metrics(html: &mut String, stats: &[Stat]) {
    let rows = stats.first().map_or(0, |s| s.count + s.nulls);
    let nulls = stats.iter().map(|s| s.nulls).sum::<u64>();
    let cells = stats.iter().map(|s| s.nulls + s.count).sum::<u64>();
    let filled = cells - nulls;
    let _ = write!(
        html,
        r#"<dl class="panel p-metrics">
        <div><dt>Rows</dt><dd>{}</dd></div>
        <div><dt>Columns</dt><dd>{}</dd></div>
        <div><dt>Null values</dt><dd>{}</dd></div>
        <div title="{} of {} cells contain a value"><dt>Completeness</dt><dd>{}
        <span class="p-track" aria-hidden="true"><i style="width:{:.4}%"></i></span></dd></div>
        </dl>"#,
        number(rows),
        number(stats.len() as u64),
        number(nulls),
        number(filled),
        number(cells),
        percent(filled, cells),
        ratio(filled, cells)
    );
}

fn composition(html: &mut String, stats: &[Stat]) {
    let mut counts = [0u64; 4];
    for s in stats {
        counts[s.kind] += 1;
    }
    let total = stats.len() as u64;
    let kinds = counts.iter().filter(|&&c| c > 0).count();
    let mut legend = String::new();
    let mut start = 0.0;
    html.push_str(
        r#"<section class="panel p-types"><h2>Data types</h2><p>Share of columns by type</p>
        <div class="p-composition"><div class="p-donut" aria-hidden="true">
        <svg viewBox="0 0 120 120">"#,
    );
    for (i, &n) in counts.iter().enumerate() {
        if n == 0 {
            continue;
        }
        let arc = ratio(n, total);
        let gap = if kinds > 1 {
            (arc * 0.1).min(0.65)
        } else {
            0.0
        };
        let _ = write!(
            html,
            r#"<circle class="p-t{i}" cx="60" cy="60" r="50" pathLength="100" stroke-dasharray="{:.5} 100" stroke-dashoffset="-{start:.5}"/>"#,
            arc - gap
        );
        let _ = write!(
            legend,
            r#"<li class="p-t{i}"><i></i><span>{}</span><b>{}</b><small>{}</small></li>"#,
            LABELS[i],
            number(n),
            percent(n, total)
        );
        start += arc;
    }
    let _ = write!(
        html,
        r#"</svg><div><strong>{kinds}</strong><span>{}</span></div></div><ul>{legend}</ul></div></section>"#,
        if kinds == 1 { "type" } else { "types" }
    );
}

fn uniqueness(html: &mut String, stats: &[Stat]) {
    let mut sorted: Vec<_> = stats.iter().collect();
    sorted.sort_by(|a, b| ratio(b.distinct, b.count).total_cmp(&ratio(a.distinct, a.count)));
    let note = if sorted.len() > 6 { " · Top 6" } else { "" };
    let _ = write!(
        html,
        r#"<section class="panel p-unique"><h2>Column uniqueness</h2>
        <p>Distinct values as a share of non-null values{note}</p><ol>"#
    );
    for s in sorted.into_iter().take(6) {
        let label = brief(s.name);
        let _ = write!(
            html,
            r#"<li title="{label} · {} distinct among {} non-null values">
            <span class="p-clip">{label}</span>
            <span class="p-track" aria-hidden="true"><i style="width:{:.5}%"></i></span>
            <b>{}</b></li>"#,
            number(s.distinct),
            number(s.count),
            ratio(s.distinct, s.count),
            percent(s.distinct, s.count)
        );
    }
    html.push_str("</ol></section>");
}

fn grid(html: &mut String, stats: &[Stat]) {
    html.push_str(
        r#"<section class="panel p-details"><div class="p-heading"><h2>Column statistics</h2>"#,
    );
    let count = stats.len();
    let numeric = stats.iter().filter(|s| matches!(s.kind, 0 | 2)).count();
    let missing = stats.iter().filter(|s| s.nulls > 0).count();
    if (1..count).contains(&numeric) || (1..count).contains(&missing) {
        html.push_str(r#"<div class="p-filters" role="radiogroup" aria-label="Show columns">"#);
        for (name, title, n) in [
            ("all", "All", count),
            ("numeric", "Numeric", numeric),
            ("missing", "With nulls", missing),
        ] {
            if n == 0 || (name != "all" && n == count) {
                continue;
            }
            let checked = if name == "all" { " checked" } else { "" };
            let _ = write!(
                html,
                r#"<label><input type="radio" name="p-column-filter" value="{name}"{checked}><span>{title} <small>{n}</small></span></label>"#
            );
        }
        html.push_str("</div>");
    }
    html.push_str(
        r#"</div><div class="p-scroll" role="region" aria-label="Column statistics" tabindex="0">
        <table><thead><tr><th scope="col">Column</th><th scope="col">Type</th>
        <th scope="col">Non-null</th><th scope="col">Nulls</th><th scope="col">Distinct</th>
        <th scope="col">Min</th><th scope="col">Max</th><th scope="col">Average</th>
        </tr></thead><tbody>"#,
    );
    for s in stats {
        let label = brief(s.name);
        let _ = write!(
            html,
            r#"<tr data-number="{}" data-null="{}">
            <th scope="row"><span class="p-clip" title="{label}">{label}</span></th>
            <td><span class="p-tag p-t{}"><i></i>{}</span></td>
            <td>{}</td><td>{}</td><td>{}</td>"#,
            matches!(s.kind, 0 | 2),
            s.nulls > 0,
            s.kind,
            TYPES[s.kind],
            number(s.count),
            number(s.nulls),
            number(s.distinct)
        );
        for v in s.summary {
            let _ = write!(html, "<td>{}</td>", value(v));
        }
        html.push_str("</tr>");
    }
    html.push_str("</tbody></table></div></section>");
}

pub fn render(ws: &Workspace, db: &Database, schema: &Schema, csrf: &str) -> String {
    let visible = || {
        schema
            .tables
            .iter()
            .filter(|t| !t.name.starts_with("__oxigin_"))
    };
    let Some(table) = visible()
        .find(|t| t.name == ws.table)
        .or_else(|| visible().next())
    else {
        return format!(
            r#"<div class="profile"><section class="panel p-empty">{TABLE}<h2>No tables to profile</h2>
            <p>Create a table in the SQL editor to see its column statistics here.</p>
            <a class="btn primary" href="/?page=sql">Open SQL editor {ARROW}</a></section></div>"#
        );
    };
    let csrf = esc(csrf);
    let mut html = format!(
        r#"<div class="profile"><form class="p-tools" method="post" action="/">
        <input type="hidden" name="csrf" value="{csrf}"><div>
        <label>{TABLE}<select name="name" aria-label="Table to profile">"#
    );
    for t in visible() {
        let active = if t.name == table.name {
            " selected"
        } else {
            ""
        };
        let _ = write!(
            html,
            r#"<option value="{}"{active}>{}</option>"#,
            esc(&t.name),
            brief(&t.name)
        );
    }
    let _ = write!(
        html,
        r#"</select></label><button class="btn primary" type="submit" name="action" value="profile">{REFRESH} Run profile</button></div>
        <button type="submit" class="btn" name="action" value="table">Open table {ARROW}</button></form>"#
    );
    let fresh: QueryResult;
    let profile = if let Some(cached) = ws.profile.as_ref().filter(|_| ws.table == table.name) {
        cached
    } else {
        match db.profile(&table.name) {
            Ok(data) => {
                fresh = data;
                &fresh
            }
            Err(error) => {
                let _ = write!(
                    html,
                    r#"<section class="panel p-empty" role="alert"><h2>Profile unavailable</h2><p>{}</p></section></div>"#,
                    esc(&error)
                );
                return html;
            }
        }
    };
    let stats: Vec<_> = profile
        .rows
        .iter()
        .filter_map(|row| Stat::read(row))
        .collect();
    metrics(&mut html, &stats);
    html.push_str(r#"<div class="p-charts">"#);
    uniqueness(&mut html, &stats);
    composition(&mut html, &stats);
    html.push_str("</div>");
    grid(&mut html, &stats);
    html.push_str("</div>");
    html
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_table_and_database_have_defined_outputs() {
        let db = Database::memory();
        let ws = Workspace::new();
        let empty = render(&ws, &db, &db.schema().unwrap(), "t");
        assert!(empty.contains("No tables to profile"));
        db.execute("CREATE TABLE t(id INT PRIMARY KEY)").unwrap();
        let html = render(&ws, &db, &db.schema().unwrap(), "t");
        assert!(html.contains("<dt>Rows</dt><dd>0"));
        assert!(html.contains("<dt>Completeness</dt><dd>—"));
        assert!(!html.contains("NaN"));
    }

    #[test]
    fn renders_selected_data_and_escapes_all_values() {
        let db = Database::memory();
        let mut ws = Workspace::new();
        let name = "sales\"<table>&";
        db.import_csv("aaa", "id\n1").unwrap();
        db.import_csv(name, "<name>,qty\n<value>,2\n<value>,")
            .unwrap();
        ws.table = name.into();
        let html = render(&ws, &db, &db.schema().unwrap(), "\"<token>");
        for s in [
            "&quot;&lt;table&gt;&amp;",
            "&lt;name&gt;",
            "&lt;value&gt;",
            "&quot;&lt;token&gt;",
            "75.0%",
            "50.0%",
            "With nulls",
        ] {
            assert!(html.contains(s), "{s}");
        }
        assert!(!html.contains("<token>") && !html.contains("<value>"));
        ws.profile = Some(db.profile(name).unwrap());
        assert_eq!(html, render(&ws, &db, &db.schema().unwrap(), "\"<token>"));
    }
}
