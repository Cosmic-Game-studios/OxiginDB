//! A single, server-rendered form. Only the editor can execute the generated query.
use super::view::{h, hidden, icon, syntax, visible};
use super::{Fields, Workspace, field, quote};
use oxigindb::{Column, DataType, Database, Schema, Statement, TableInfo};
use std::fmt::Write as _;

// Two sets of checkboxes plus the controls fit within the 512-field request limit.
const MAX_COLUMNS: usize = 220;
const OPERATORS: &[&str] = &[
    "=",
    "<>",
    ">",
    ">=",
    "<",
    "<=",
    "LIKE",
    "IS NULL",
    "IS NOT NULL",
];
const CHANGED: &str = "The schema changed. Refresh the designer and check the selected fields.";

#[derive(Default)]
pub(super) struct Designer {
    draft: Option<Fields>,
}

struct Sources<'a> {
    a: &'a TableInfo,
    b: Option<&'a TableInfo>,
}

fn table<'a>(schema: &'a Schema, name: &str) -> Option<&'a TableInfo> {
    visible(schema).find(|t| t.name == name)
}

impl<'a> Sources<'a> {
    fn from(schema: &'a Schema, f: &Fields) -> Result<Self, String> {
        let a = table(schema, field(f, "d_from")).ok_or("Choose a visible source table.")?;
        let b = match field(f, "d_join") {
            "" => None,
            name => Some(table(schema, name).ok_or("Choose a visible join table.")?),
        };
        Ok(Self { a, b })
    }

    fn columns(&self) -> impl Iterator<Item = (&'static str, usize, &Column)> {
        std::iter::once(("a", self.a))
            .chain(self.b.map(|b| ("b", b)))
            .flat_map(|(alias, t)| {
                t.columns
                    .iter()
                    .take(MAX_COLUMNS)
                    .enumerate()
                    .map(move |(i, c)| (alias, i, c))
            })
    }

    fn resolve(&self, path: &str) -> Result<(String, DataType), String> {
        let (prefix, name) = path.split_once('.').ok_or(CHANGED)?;
        let (alias, _, c) = self
            .columns()
            .find(|(alias, _, c)| *alias == prefix && c.name == name)
            .ok_or(CHANGED)?;
        Ok((format!("{alias}.{}", quote(&c.name)), c.ty))
    }

    fn start(&self) -> Fields {
        let mut f = Fields::from([
            ("d_from".into(), self.a.name.clone()),
            (
                "d_join".into(),
                self.b.map_or_else(String::new, |t| t.name.clone()),
            ),
            ("d_kind".into(), "INNER".into()),
            ("d_limit".into(), "100".into()),
            ("d_dir".into(), "DESC".into()),
            ("d_op".into(), "=".into()),
            ("d_op2".into(), "=".into()),
        ]);
        if let Some(b) = self.b {
            let key = |t: &TableInfo, other: &TableInfo| {
                let expected = format!("{}_id", other.name.trim_end_matches('s'));
                let cols = &t.columns[..t.columns.len().min(MAX_COLUMNS)];
                cols.iter()
                    .find(|c| c.name == expected)
                    .or_else(|| cols.iter().find(|c| c.primary))
                    .unwrap_or(&cols[0])
                    .name
                    .clone()
            };
            f.insert("d_left".into(), key(self.a, b));
            f.insert("d_right".into(), key(b, self.a));
        }
        let demo = self.a.name == "orders" && self.b.is_some_and(|t| t.name == "customers");
        for (alias, i, c) in self.columns() {
            if alias == "a" && c.primary {
                f.insert("d_sort".into(), format!("a.{}", c.name));
            }
            let selected = if demo {
                matches!(
                    (alias, c.name.as_str()),
                    ("a", "id" | "status" | "amount" | "order_date") | ("b", "name" | "city")
                )
            } else {
                i < 6 && (alias == "a" || !c.primary)
            };
            if selected {
                f.insert(format!("d_{alias}{i}"), c.name.clone());
            }
        }
        f
    }

    fn sql(&self, f: &Fields) -> Result<String, String> {
        let mut fields = Vec::new();
        for (alias, i, c) in self.columns() {
            if let Some(name) = f.get(&format!("d_{alias}{i}")) {
                if *name != c.name {
                    return Err(CHANGED.into());
                }
                fields.push(format!("{alias}.{}", quote(&c.name)));
            }
        }
        if fields.is_empty() {
            return Err("Select at least one output column.".into());
        }
        let mut sql = format!(
            "SELECT {}\nFROM {} AS a",
            fields.join(", "),
            quote(&self.a.name)
        );
        if let Some(b) = self.b {
            let kind = match field(f, "d_kind") {
                "INNER" => "INNER",
                "LEFT" => "LEFT",
                _ => return Err("Choose INNER or LEFT join.".into()),
            };
            let (left, lt) = self.resolve(&format!("a.{}", field(f, "d_left")))?;
            let (right, rt) = self.resolve(&format!("b.{}", field(f, "d_right")))?;
            if lt != rt
                && !matches!(
                    (lt, rt),
                    (DataType::Real, DataType::Int) | (DataType::Int, DataType::Real)
                )
            {
                return Err(format!(
                    "Join keys have incompatible types ({lt} and {rt}). Choose matching columns."
                ));
            }
            write!(
                sql,
                "\n{kind} JOIN {} AS b ON {left} = {right}",
                quote(&b.name)
            )
            .unwrap();
        }
        let mut conjunction = "WHERE";
        for suffix in ["", "2"] {
            let column = field(f, &format!("d_filter{suffix}"));
            if column.is_empty() {
                continue;
            }
            let (path, ty) = self.resolve(column)?;
            let op = field(f, &format!("d_op{suffix}"));
            if !OPERATORS.contains(&op) || (op == "LIKE" && ty != DataType::Text) {
                return Err(format!(
                    "Choose a valid comparison for {ty}. LIKE requires a text column."
                ));
            }
            write!(sql, "\n{conjunction} {path} {op}").unwrap();
            if !matches!(op, "IS NULL" | "IS NOT NULL") {
                let raw = field(f, &format!("d_value{suffix}"));
                let literal = match ty {
                    DataType::Text => format!("'{}'", raw.replace('\'', "''")),
                    DataType::Int => raw
                        .trim()
                        .parse::<i64>()
                        .map_err(|_| "Enter a whole number for the filter.")?
                        .to_string(),
                    DataType::Real => {
                        let number = raw
                            .trim()
                            .parse::<f64>()
                            .ok()
                            .filter(|v| v.is_finite())
                            .ok_or("Enter a finite number, such as 49.95.")?;
                        format!("{number:?}")
                    }
                    DataType::Bool => match raw.trim().to_ascii_lowercase().as_str() {
                        "true" => "TRUE".into(),
                        "false" => "FALSE".into(),
                        _ => return Err("Enter true or false for the filter.".into()),
                    },
                };
                write!(sql, " {literal}").unwrap();
            }
            conjunction = "  AND";
        }
        if !field(f, "d_sort").is_empty() {
            let (col, _) = self.resolve(field(f, "d_sort"))?;
            let dir = match field(f, "d_dir") {
                "ASC" => "ASC",
                "DESC" => "DESC",
                _ => return Err("Choose a sort direction.".into()),
            };
            write!(sql, "\nORDER BY {col} {dir}").unwrap();
        }
        let limit = field(f, "d_limit")
            .parse::<usize>()
            .ok()
            .filter(|n| (1..=1000).contains(n))
            .ok_or("Choose a row limit between 1 and 1,000.")?;
        write!(sql, "\nLIMIT {limit};").unwrap();
        if sql.len() > 128 * 1024 {
            return Err("Select fewer columns to fit the SQL editor.".into());
        }
        if !matches!(
            oxigindb::parser::parse(&sql)?.as_slice(),
            [Statement::Select(_)]
        ) {
            return Err("The designer supports one SELECT statement.".into());
        }
        Ok(sql)
    }
}

fn current(ws: &Workspace, schema: &Schema) -> Option<Fields> {
    if let Some(f) = &ws.designer.draft
        && Sources::from(schema, f).is_ok()
    {
        return Some(f.clone());
    }
    let a = table(schema, &ws.table)
        .or_else(|| table(schema, "orders"))
        .or_else(|| visible(schema).next())?;
    let b = if a.name == "orders" && a.columns.iter().any(|c| c.name == "customer_id") {
        table(schema, "customers").filter(|t| t.columns.iter().any(|c| c.name == "id"))
    } else {
        None
    };
    Some(Sources { a, b }.start())
}

pub(super) fn action(ws: &mut Workspace, db: &Database, f: &Fields) -> Result<(), String> {
    ws.page = "designer".into();
    let mode = field(f, "action");
    match mode {
        "design_reset" => {
            ws.designer = Designer::default();
            return Ok(());
        }
        "design_preview" | "design_open" => {}
        _ => return Err("Unknown designer action.".into()),
    }
    let schema = db.schema()?;
    let sources = Sources::from(&schema, f)?;
    let old = current(ws, &schema).ok_or(CHANGED)?;
    if ["d_from", "d_join"]
        .iter()
        .any(|k| field(&old, k) != field(f, k))
    {
        ws.designer.draft = Some(sources.start());
        ws.note = Some(
            "Tables loaded. Review the selected columns and join keys before opening the editor."
                .into(),
        );
        return Ok(());
    }
    let draft: Fields = f
        .iter()
        .filter(|(k, _)| k.starts_with("d_"))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    if draft.values().map(String::len).sum::<usize>() > 128 * 1024 {
        return Err("The designer form exceeds 128 KiB.".into());
    }
    let sql = sources.sql(&draft);
    ws.designer.draft = Some(draft);
    let sql = sql?;
    if mode == "design_open" {
        ws.new_sheet("Visual query", &sql)?;
    }
    Ok(())
}

fn option(out: &mut String, value: &str, label: &str, selected: &str) {
    let active = if value == selected { " selected" } else { "" };
    write!(
        out,
        r#"<option value="{}"{active}>{}</option>"#,
        h(value),
        h(label)
    )
    .unwrap();
}

fn relation(
    schema: &Schema,
    t: Option<&TableInfo>,
    left: bool,
    joined: bool,
    f: &Fields,
) -> String {
    let (alias, title, source, key) = if left {
        ("a", "Source table", "d_from", "d_left")
    } else {
        ("b", "Join table", "d_join", "d_right")
    };
    let mut out = format!(
        r#"<section class="qd-table" aria-label="{title}"><div class="qd-head"><strong>{alias}</strong><select name="{source}" aria-label="{title}">"#
    );
    if !left {
        option(&mut out, "", "No join", field(f, source));
    }
    for t in visible(schema) {
        option(&mut out, &t.name, &t.name, field(f, source));
    }
    out.push_str("</select>");
    let Some(t) = t else {
        write!(out,r#"</div><div class="qd-add">{}<b>Connect another table</b><p>Choose a table above, then select Update preview.</p></div></section>"#,icon("plan")).unwrap();
        return out;
    };
    write!(
        out,
        r#"<small>{} rows</small></div><div class="qd-fields">"#,
        t.rows
    )
    .unwrap();
    for (i, c) in t.columns.iter().take(MAX_COLUMNS).enumerate() {
        let tag = format!("d_{alias}{i}");
        let checked = if field(f, &tag) == c.name {
            " checked"
        } else {
            ""
        };
        let name = h(&c.name);
        let mark = if c.primary {
            format!(
                r#"<span class="qd-pk" role="img" aria-label="Primary key" title="Primary key">{}</span>"#,
                icon("keys")
            )
        } else {
            String::new()
        };
        write!(out,r#"<label><input type="checkbox" name="{tag}" value="{name}"{checked}><span title="{name}">{name}</span>{mark}<code>{}</code></label>"#,c.ty).unwrap();
    }
    if t.columns.len() > MAX_COLUMNS {
        write!(
            out,
            r#"<p>Showing the first {MAX_COLUMNS} columns. Use the editor for the full schema.</p>"#
        )
        .unwrap();
    }
    out.push_str("</div>");
    if joined {
        write!(out,r#"<label class="qd-key">{}Join key<select name="{key}" aria-label="{alias} join key">"#,icon("keys")).unwrap();
        for c in t.columns.iter().take(MAX_COLUMNS) {
            option(&mut out, &c.name, &c.name, field(f, key));
        }
        out.push_str("</select></label>");
    }
    out.push_str("</section>");
    out
}

fn column_select(s: &Sources<'_>, f: &Fields, name: &str, caption: &str, empty: &str) -> String {
    let mut out = format!(r#"<label>{caption}<select name="{name}">"#);
    option(&mut out, "", empty, field(f, name));
    for (alias, _, c) in s.columns() {
        let path = format!("{alias}.{}", c.name);
        option(&mut out, &path, &path, field(f, name));
    }
    out.push_str("</select></label>");
    out
}

fn filter(s: &Sources<'_>, f: &Fields, suffix: &str) -> String {
    let selector = column_select(
        s,
        f,
        &format!("d_filter{suffix}"),
        if suffix.is_empty() { "Filter" } else { "And" },
        "No filter",
    );
    let mut out =
        format!(r#"<div class="qd-filter">{selector}<label>Condition<select name="d_op{suffix}">"#);
    for op in OPERATORS {
        option(&mut out, op, op, field(f, &format!("d_op{suffix}")));
    }
    write!(out,r#"</select></label><label>Value<input name="d_value{suffix}" maxlength="1024" placeholder="Enter a value" value="{}" autocomplete="off"></label></div>"#,h(field(f,&format!("d_value{suffix}")))).unwrap();
    out
}

pub(super) fn render(ws: &Workspace, _db: &Database, schema: &Schema, csrf: &str) -> String {
    let Some(f) = current(ws, schema) else {
        return format!(
            r#"<section class="panel blank"><h2>Start with a table</h2><p>Create a table in the SQL editor or import a CSV file to design your first query.</p><a class="btn primary import-link" href="/?page=sql">{} SQL editor</a></section>"#,
            icon("sql")
        );
    };
    let Ok(s) = Sources::from(schema, &f) else {
        return h(CHANGED);
    };
    let mut out = format!(
        r#"<form method="post" action="/" class="qd">
        {}{}
        <section class="panel qd-board"><div class="qd-toolbar"><h2>{} Query canvas</h2>
        <button class="btn" name="action" value="design_preview">{} Update preview</button>
        <button class="btn primary" name="action" value="design_open">Open in editor {}</button>
        <button class="icon-btn" name="action" value="design_reset" title="Reset designer" aria-label="Reset designer" formnovalidate>
        <svg class="ic" aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M4 10a8 8 0 1 1 1 7 M4 4v6h6"/></svg></button></div>
        <div class="qd-canvas">{}"#,
        hidden("csrf", csrf),
        hidden("epoch", &ws.epoch.to_string()),
        icon("plan"),
        icon("sql"),
        icon("next"),
        relation(schema, Some(s.a), true, s.b.is_some(), &f)
    );
    if s.b.is_some() {
        out.push_str(r#"<div class="qd-bridge"><div class="qd-kind"><svg viewBox="0 0 64 42" aria-hidden="true"><circle cx="22" cy="21" r="17"/><circle cx="42" cy="21" r="17"/><path d="M32 7.25a17 17 0 0 1 0 27.5 17 17 0 0 1 0-27.5Z"/></svg><select name="d_kind" aria-label="Join type">"#);
        option(&mut out, "INNER", "Inner join", field(&f, "d_kind"));
        option(&mut out, "LEFT", "Left join", field(&f, "d_kind"));
        out.push_str(r#"</select><small>Match equal keys</small></div><div class="qd-wire" aria-hidden="true"><span>=</span></div></div>"#);
    } else {
        out.push_str(r#"<div class="qd-empty" aria-hidden="true"></div>"#);
    }
    out.push_str(&relation(schema, s.b, false, s.b.is_some(), &f));
    let mut sort = column_select(&s, &f, "d_sort", "Order by", "Unsorted");
    sort.push_str(r#"<label>Direction<select name="d_dir">"#);
    option(&mut sort, "ASC", "Ascending", field(&f, "d_dir"));
    option(&mut sort, "DESC", "Descending", field(&f, "d_dir"));
    let expanded = if field(&f, "d_filter2").is_empty() {
        ""
    } else {
        " open"
    };
    write!(out,r#"</div><div class="qd-controls"><div class="qd-strip">{}<div class="qd-sort">{sort}</select></label><label>Limit<input name="d_limit" type="number" min="1" max="1000" required value="{}"></label></div></div>
    <details{expanded}><summary>Second filter</summary>{}</details></div></section>"#,filter(&s,&f,""),h(field(&f,"d_limit")),filter(&s,&f,"2")).unwrap();
    let preview = match s.sql(&f) {
        Ok(sql) => format!(
            r#"<pre tabindex="0" aria-label="Generated SQL"><code>{}</code></pre>"#,
            syntax(&sql)
        ),
        Err(e) => format!("<p>{}</p>", h(&e)),
    };
    write!(out,r#"<section class="codebox qd-preview"><div>{}<h2>SQL preview</h2><span>Update preview to apply changes</span></div>{preview}</section></form>"#, icon("sql")).unwrap();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxigindb::Value;

    #[test]
    fn preview_and_open_are_read_only_and_keep_existing_tabs() -> Result<(), String> {
        let db = Database::memory();
        super::super::seed(&db)?;
        let schema = db.schema()?;
        let mut ws = Workspace::new();
        let mut form = current(&ws, &schema).unwrap();
        let page = render(&ws, &db, &schema, "token");
        assert!(page.contains(r#"name="csrf" value="token""#));
        assert!(page.contains(r#"name="epoch" value="0""#));
        assert!(!page.contains("__oxigin_"));
        assert!(page.contains("customer_id") && page.contains("customers"));
        assert_eq!(field(&form, "d_left"), "customer_id");
        assert_eq!(field(&form, "d_right"), "id");
        for (k, v) in [
            ("action", "design_preview"),
            ("d_filter", "a.status"),
            ("d_value", "Paid"),
            ("d_filter2", "a.amount"),
            ("d_op2", ">="),
            ("d_value2", "50"),
            ("d_limit", "10"),
            ("d_kind", "LEFT"),
        ] {
            form.insert(k.into(), v.into());
        }
        action(&mut ws, &db, &form)?;
        assert_eq!(ws.tabs.len(), 1);
        assert!(ws.history.is_empty());
        let sql = Sources::from(&schema, &form)?.sql(&form)?;
        assert!(sql.contains(r#"LEFT JOIN "customers" AS b ON a."customer_id" = b."id""#));
        assert!(sql.contains(r#"ORDER BY a."id" DESC"#));
        form.insert("action".into(), "design_open".into());
        action(&mut ws, &db, &form)?;
        assert_eq!(ws.tabs[0].sql, "SHOW TABLES;");
        assert_eq!(ws.tabs[1].sql, sql);
        assert!(!ws.tabs[1].executed && ws.history.is_empty());
        let rows = db.execute(&sql)?.rows;
        assert_eq!(rows.len(), 10);
        assert!(
            rows.iter()
                .all(|r| r[1] == Value::Text("Paid".into()) && number_at_least_50(&r[2]))
        );
        Ok(())
    }

    fn number_at_least_50(v: &Value) -> bool {
        matches!(v,Value::Real(n) if n.0>=50.)
    }

    #[test]
    fn identifiers_and_literals_round_trip_as_data() -> Result<(), String> {
        let db = Database::memory();
        db.execute(
            r#"CREATE TABLE "two words" ("a""b" TEXT, n INT, active BOOL);
            INSERT INTO "two words" VALUES ('O''Neil <b>',NULL,TRUE);"#,
        )?;
        let schema = db.schema()?;
        let mut ws = Workspace::new();
        let mut f = current(&ws, &schema).unwrap();
        for (k, v) in [
            ("action", "design_preview"),
            ("d_filter", "a.a\"b"),
            ("d_value", "O'Neil <b>"),
            ("d_filter2", "a.n"),
            ("d_op2", "IS NULL"),
        ] {
            f.insert(k.into(), v.into());
        }
        action(&mut ws, &db, &f)?;
        let html = render(&ws, &db, &schema, "test");
        assert!(html.contains("O&#39;Neil &lt;b&gt;"));
        let s = Sources::from(&schema, &f)?;
        assert_eq!(db.execute(&s.sql(&f)?)?.rows.len(), 1);
        f.insert("d_value".into(), "'; DELETE FROM t; --".into());
        assert!(db.execute(&s.sql(&f)?)?.rows.is_empty());
        f.insert("d_filter".into(), "a.active".into());
        assert!(s.sql(&f).is_err());
        f.insert("d_value".into(), "true".into());
        assert_eq!(db.execute(&s.sql(&f)?)?.rows.len(), 1);
        Ok(())
    }

    #[test]
    fn switching_tables_requires_review_and_hidden_sources_are_rejected() -> Result<(), String> {
        let db = Database::memory();
        db.kv_set("status", "ok", None)?;
        let mut ws = Workspace::new();
        assert!(render(&ws, &db, &db.schema()?, "").contains("Start with a table"));
        db.execute("CREATE TABLE a (id INT PRIMARY KEY, message TEXT); CREATE TABLE b (id INT PRIMARY KEY);")?;
        let schema = db.schema()?;
        let mut f = current(&ws, &schema).unwrap();
        f.insert("action".into(), "design_open".into());
        f.insert("d_join".into(), "__oxigin_kv_v1".into());
        assert!(action(&mut ws, &db, &f).is_err());
        f.insert("d_join".into(), "b".into());
        action(&mut ws, &db, &f)?;
        assert_eq!(ws.tabs.len(), 1);
        let draft = current(&ws, &schema).unwrap();
        let s = Sources::from(&schema, &draft)?;
        for (key, bad) in [
            ("d_limit", "1001"),
            ("d_limit", "0"),
            ("d_dir", "DESC; DROP TABLE a"),
            ("d_kind", "FULL"),
            ("d_right", "other"),
            ("d_left", "message"),
            ("d_a0", "message"),
            ("d_sort", "a.gone"),
        ] {
            let mut changed = draft.clone();
            changed.insert(key.into(), bad.into());
            assert!(s.sql(&changed).is_err(), "{key}");
        }
        Ok(())
    }
}
