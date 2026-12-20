use super::*;
use oxigindb::RELEASE;

fn brand() -> String {
    format!(
        r#"<div class="brand">{MARK}<div>OxiginDB<small class="version">{RELEASE}</small></div></div>"#
    )
}

fn database_switcher(ws: &Workspace, admin: bool, token: &str) -> String {
    let name = h(&ws.db_name);
    let status = format!(
        r#"{}<span class="db-current"><b title="{name}">{name}</b><small><i></i> Connected</small></span>"#,
        icon("database")
    );
    if !admin {
        return format!(r#"<div class="connection">{status}</div>"#);
    }
    let mut list = String::new();
    for db in &ws.db_names {
        if db == &ws.db_name {
            let _ = write!(
                list,
                r#"<div class="db-option selected">{}<strong>{name}</strong>{}</div>"#,
                icon("database"),
                icon("check")
            );
        } else {
            list.push_str(&button(
                token,
                "database_open",
                &[("database", db)],
                "db-option",
                "database",
                &format!("Switch to {db}"),
                db,
            ));
        }
    }
    format!(
        r#"<button class="connection" title="Switch database" popovertarget="db-switch">{status}{}</button>
<div popover id="db-switch" class="db-modal">
    <div class="pal-title">Switch database<button class="icon-btn" aria-label="Close" popovertarget="db-switch">{}</button></div>
    <div class="db-options">{list}</div>
    <p>Switching closes your current query tabs and resets session history. Copy any SQL you want to keep first.</p>
    <button class="btn primary" popovertarget="db-new">{} New database</button>
</div>
<div popover id="db-new" class="db-modal">
    <div class="pal-title">{} New database<button class="icon-btn" aria-label="Close" popovertarget="db-new">{}</button></div>
    {}<label for="db-name">Database name</label>
    <div class="db-input"><input required autofocus id="db-name" name="database" placeholder="my_project" maxlength="48" autocomplete="off" spellcheck="false"><span>.oxdb</span></div>
    <small>Use letters, numbers, underscores or hyphens. Start with a letter or number.</small>
    <p>This creates an empty database and switches your session to it. Copy any SQL you want to keep before leaving <strong>{name}</strong>.</p>
    <div class="row"><button type="button" class="btn" popovertarget="db-new">Cancel</button><button type="submit" class="btn primary">Create database</button></div>
    </form>
</div>"#,
        icon("next"),
        icon("close"),
        icon("plus"),
        icon("database"),
        icon("close"),
        form(token, "database_create")
    )
}
const MARK: &str = r##"<svg class="mark" viewBox="0 0 32 32" aria-hidden="true"><path fill="#8cfadb" d="M16 0 30 8 23 12 16 8 9 12 2 8Z"/><path fill="#25bda1" d="M2 10 9 14 9 20 16 24 16 32 2 24Z"/><path fill="#51e4bd" d="M30 10 30 24 16 32 16 24 23 20 23 14Z"/></svg>"##;
const NAMES: [&str; 7] = [
    "SQL editor",
    "Data explorer",
    "Analytics",
    "Documents",
    "Key-value",
    "Query history",
    "Import CSV",
];
const HEAD: &str = r#"<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><meta name="color-scheme" content="light dark"><link rel="stylesheet" href="/style.css"><link rel="icon" href="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 32 32'%3E%3Cpath fill='%2325bda1' d='M16 0 30 8v16l-14 8-14-8V8zM16 8 9 12v8l7 4 7-4v-8z'/%3E%3C/svg%3E"><title>"#;
fn h(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}
fn icon(id: &str) -> String {
    let path = match id {
        "sql" => "m7 6-6 6 6 6 M17 6l6 6-6 6 M14 3l-4 18",
        "explorer" | "grid" => {
            "M4 4h16q1 0 1 1v14q0 1-1 1H4q-1 0-1-1V5q0-1 1-1 M3 9h18 M9 9v11 M3 14.5h18"
        }
        "database" => "M3 6c0-5 18-5 18 0s-18 5-18 0v12c0 5 18 5 18 0V6M3 12c0 5 18 5 18 0",
        "analytics" => "M4 20V10h3v10zM11 20V4h3v16zM18 20v-7h3v7z",
        "documents" => {
            "M5 3h10l4 4v14H5z M14 3v5h5 M10 11q-2 0-2 2l-1 1 1 1q0 2 2 2 M14 11q2 0 2 2l1 1-1 1q0 2-2 2"
        }
        "keys" => "M20 5a5 5 0 1 1-7 7L5 20H2v-3L11 9a5 5 0 0 1 9-4 M16 7h1",
        "history" => "M4 5v5h5 M4 10A9 9 0 1 1 5 18 M12 7v5l3 2",
        "import" => "M4 14v6h16v-6 M12 16V3 M7 8l5-5 5 5",
        "download" => "M4 14v6h16v-6 M12 3v12 M7 10l5 5 5-5",
        "logout" => "M10 4H4v16h6 M9 12h12 M16 7l5 5-5 5",
        "search" => "M16 9a7 7 0 1 1-14 0 7 7 0 0 1 14 0 M14 14l7 7",
        "moon" => "M20 16A9 9 0 0 1 8 4 9 9 0 1 0 20 16",
        "sun" => {
            "M17 12a5 5 0 1 1-10 0 5 5 0 0 1 10 0 M12 1v2m0 18v2M1 12h2m18 0h2M4 4l1.5 1.5m13 13L20 20M4 20l1.5-1.5m13-13L20 4"
        }
        "plus" => "M5 12h14 M12 5v14",
        "close" => "M6 6l12 12M6 18 18 6",
        "plan" => "M3 3h7v7H3z M14 14h7v7h-7z M6 10v7h8",
        "back" => "m14 6-6 6 6 6",
        "next" => "m10 6 6 6-6 6",
        "save" => "M3 3h14l4 4v14H3zM8 3v6h8V3M7 21v-8h10v8",
        "clock" => "M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0M12 7v5l3 2",
        "hash" => "M5 9h15 M4 15h15 M10 4 7 20 M17 4l-3 16",
        "string" => "M5 7V5h14v2M12 5v14 M9 19h6",
        "menu" => "M3 6h18 M3 12h18 M3 18h18",
        "spark" => "M12 4c0 5 3 8 8 8-5 0-8 3-8 8 0-5-3-8-8-8 5 0 8-3 8-8M19 1v6M16 4h6",
        "shield" => "M12 2l8 3v7q0 6-8 10-8-4-8-10V5zM8 12l3 3 5-6",
        "check" => "M4 12l5 5 11-11",
        "run" => "M6 4v16l13-8z",
        _ => "M6 12h12",
    };
    format!(
        r#"<svg class="ic" aria-hidden="true" viewBox="0 0 24 24" fill="{}" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><path d="{path}"/></svg>"#,
        if id == "run" { "currentColor" } else { "none" }
    )
}
fn hidden(name: &str, v: &str) -> String {
    format!(r#"<input type="hidden" name="{name}" value="{}">"#, h(v))
}
fn form(token: &str, action: &str) -> String {
    format!(
        r#"<form method="post" action="/">{token}{}"#,
        hidden("action", action)
    )
}
fn button(
    token: &str,
    action: &str,
    args: &[(&str, &str)],
    class: &str,
    ic: &str,
    title: &str,
    text: &str,
) -> String {
    let mut out = form(token, action);
    for &(a, b) in args {
        out.push_str(&hidden(a, b));
    }
    let _ = write!(
        out,
        r#"<button class="{class}" title="{}" aria-label="{}">{}{}</button></form>"#,
        h(title),
        h(title),
        if ic.is_empty() {
            String::new()
        } else {
            icon(ic)
        },
        h(text)
    );
    out
}
pub fn login(error: &str) -> String {
    let alert = if error.is_empty() {
        String::new()
    } else {
        format!(r#"<p class="error">{}</p>"#, h(error))
    };
    format!(
        r#"{HEAD}Sign in · OxiginDB {RELEASE}</title></head><body class="login"><main>{}<div class="panel"><div class="symbol">{}</div><h1>Connect to your workspace</h1><p>Enter the Admin or Viewer token shown in the OxiginWeb console on this computer.</p>{alert}<form action="/login" method="post"><label for="token">Session token</label><input id="token" type="password" placeholder="Paste your token" name="token" required autocomplete="off" autofocus><button class="btn primary">Connect {}</button></form></div><div class="local"><i></i> Local server &nbsp;·&nbsp; 127.0.0.1</div></main></body></html>"#,
        brand(),
        icon("shield"),
        icon("next")
    )
}
fn visible(schema: &Schema) -> impl Iterator<Item = &oxigindb::TableInfo> {
    schema
        .tables
        .iter()
        .filter(|t| !t.name.starts_with("__oxigin_"))
}
pub fn render(ws: &Workspace, db: &Database, admin: bool, csrf: &str) -> String {
    let schema = match db.schema() {
        Ok(s) => s,
        Err(e) => return login(&e),
    };
    let title = NAMES[PAGES.iter().position(|p| *p == ws.page).unwrap_or(0)];
    let token = hidden("csrf", csrf);
    let mut out = format!(
        r#"{HEAD}{title} · OxiginDB {RELEASE}</title></head><body class="{}"><input id="nav" type="checkbox" hidden><label class="shade" for="nav"></label><aside>{}{}<nav><h4>Workspace</h4>"#,
        if ws.dark { "dark" } else { "light" },
        brand(),
        database_switcher(ws, admin, &token)
    );
    for (p, name) in PAGES.iter().zip(NAMES) {
        let _ = write!(
            out,
            r#"<a class="{}" href="/?page={p}">{}{name}</a>"#,
            if ws.page == *p { "current" } else { "" },
            icon(p)
        );
    }
    let _ = write!(
        out,
        r#"<div class="rule"></div><h4>Tables <span>{}</span></h4>"#,
        visible(&schema).count()
    );
    let mut options = String::new();
    for t in visible(&schema) {
        let _ = write!(
            out,
            r#"{}{}<button class="object"><span class="ic-wrap">{}</span><span>{}</span><small>{}</small></button></form>"#,
            form(&token, "open"),
            hidden("name", &t.name),
            icon("grid"),
            h(&t.name),
            t.rows
        );
        let _ = write!(options, r#"<option value="{}"></option>"#, h(&t.name));
    }
    for p in PAGES {
        let _ = write!(options, r#"<option value="{p}"></option>"#);
    }
    let create = if admin {
        format!(
            r#"<button class="btn primary db-new" popovertarget="db-new" title="New database">{} <span>New database</span></button>"#,
            icon("plus")
        )
    } else {
        String::new()
    };
    let role = if admin { "Admin" } else { "Viewer" };
    let _ = write!(
        out,
        r#"</nav><footer><div class="avatar">{}</div><div><b>Local {role}</b><small>{}</small></div>{}</footer></aside><div class="shell"><header><label class="mobile icon-btn" for="nav">{}</label><span class="crumb">{} {}</span><h1>{title}</h1><div class="fill"></div>{create}<button accesskey="k" popovertarget="palette" class="command" title="Command menu (Alt+K)">{}<span>Quick command</span><kbd>Alt K</kbd></button>{}</header><div popover id="palette"><div class="pal-title">{} Quick command<button class="icon-btn" popovertarget="palette">{}</button></div>{}<input autofocus name="command" list="commands" placeholder="Table, page or SELECT query…" required autocomplete="off"><datalist id="commands">{options}</datalist><button class="btn primary">Go</button></form><p>Open a table by name, type <code>new</code> for a query tab or run a read-only SQL statement.</p></div><main>"#,
        if admin { "A" } else { "V" },
        if admin { "Read & write" } else { "Read only" },
        button(&token, "logout", &[], "icon-btn", "logout", "Sign out", ""),
        icon("menu"),
        h(&ws.db_name),
        icon("next"),
        icon("search"),
        button(
            &token,
            "theme",
            &[],
            "icon-btn",
            if ws.dark { "sun" } else { "moon" },
            "Switch theme",
            ""
        ),
        icon("spark"),
        icon("close"),
        form(&token, "command")
    );
    if let Some(e) = &ws.issue {
        let _ = write!(out, r#"<div role="alert" class="error">{}</div>"#, h(e));
    }
    if let Some(note) = &ws.note {
        let _ = write!(
            out,
            r#"<div role="status" class="notice">{} {}</div>"#,
            icon("check"),
            h(note)
        );
    }
    out.push_str(&match ws.page.as_str() {
        "analytics" => profile::render(ws, db, &schema, csrf),
        "documents" | "keys" => stores::render(ws, db, admin, csrf),
        "explorer" => explorer(ws, &schema, &token),
        "history" => history(ws, &token),
        "import" => import(ws, admin, &token),
        _ => editor(ws, admin, &token),
    });
    let _ = write!(
        out,
        r#"</main><div class="footnote"><i></i> Local engine<span>·</span>{} tables<span>·</span>{:.1} KiB <div class="fill"></div>OxiginDB {}</div></div></body></html>"#,
        schema.tables.len(),
        schema.bytes as f64 / 1024.,
        RELEASE
    );
    out
}
fn duration(t: Duration) -> String {
    if t.as_micros() < 1000 {
        format!("{} µs", t.as_micros())
    } else {
        format!("{:.2} ms", t.as_secs_f64() * 1000.)
    }
}
fn syntax(sql: &str) -> String {
    let mut s = sql;
    let mut result = String::new();
    while !s.is_empty() {
        let c = s.chars().next().unwrap();
        let (n, kind) = if s.starts_with("--") {
            (s.find('\n').unwrap_or(s.len()), "comment")
        } else if c == '\'' {
            (s[1..].find('\'').map_or(s.len(), |i| i + 2), "num")
        } else if c.is_alphanumeric() || c == '_' {
            let n = s
                .find(|ch: char| !ch.is_alphanumeric() && ch != '_')
                .unwrap_or(s.len());
            let kind = match s[..n].to_ascii_uppercase().as_str() {
                "SELECT" | "FROM" | "AS" | "WHERE" | "GROUP" | "BY" | "COUNT" | "ORDER"
                | "DESC" | "ASC" | "JOIN" | "ON" | "LIMIT" | "AND" | "OR" | "CREATE" | "INSERT"
                | "INTO" | "VALUES" | "TABLE" | "LEFT" | "DELETE" | "UPDATE" | "DROP" | "SET"
                | "INDEX" | "EXPLAIN" | "NOT" | "NULL" | "PRIMARY" | "KEY" | "OFFSET" | "IS"
                | "LIKE" | "SHOW" | "TABLES" => "kw",
                "SUM" | "AVG" | "MIN" | "MAX" => "fn",
                _ if c.is_numeric() => "num",
                _ => "",
            };
            (n, kind)
        } else {
            (c.len_utf8(), "")
        };
        let t = h(&s[..n]);
        if kind.is_empty() {
            result.push_str(&t);
        } else {
            let _ = write!(result, r#"<span class="{kind}">{t}</span>"#);
        }
        s = &s[n..];
    }
    result
}
fn editor(ws: &Workspace, admin: bool, token: &str) -> String {
    let sheet = &ws.tabs[ws.current];
    let mut s = format!(
        r#"<form id="sql" class="codebox" action="/" method="post">{token}<div class="tabs">"#
    );
    for (i, t) in ws.tabs.iter().enumerate() {
        let _ = write!(
            s,
            r#"<button name="action" value="tab:{i}" class="tab {}">{}<span>{}</span></button>"#,
            if i == ws.current { "on" } else { "" },
            icon("sql"),
            h(&t.name)
        );
    }
    let lines = sheet.sql.lines().count().clamp(10, 1000);
    let numbers = (1..=lines)
        .map(|n| n.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    let _ = write!(
        s,
        r#"<button name="action" value="new" class="icon-btn" accesskey="n" title="New query · Alt+N">{}</button><div class="fill"></div><button name="action" value="close" class="icon-btn" title="Close current tab">{}</button></div><div class="editor"><div class="codearea"><pre class="nums" aria-hidden="true">{numbers}</pre><div class="source"><pre aria-hidden="true">{}</pre><textarea name="sql" wrap="off" aria-label="SQL query" spellcheck="false" placeholder="Write a SQL query…" autocapitalize="off">{}</textarea></div></div></div><div class="actions"><button name="action" value="run" accesskey="r" class="btn play">{} Run query <kbd>Alt R</kbd></button><button name="action" value="explain" class="btn text">{} Explain</button><button name="action" value="draft" class="btn text" title="Keep this tab in the current session">{} Save draft</button><div class="fill"></div>"#,
        icon("plus"),
        icon("close"),
        syntax(&sheet.sql),
        h(&sheet.sql),
        icon("run"),
        icon("plan"),
        icon("save")
    );
    if admin {
        let _ = write!(
            s,
            r#"<button type="button" class="btn text" popovertarget="writes">{}<span>Write controls</span></button><div id="writes" popover><h2>Apply a SQL batch</h2><p>Preview validates the whole batch and rolls it back. Apply commits all changes if every statement succeeds.</p><div class="row"><button name="action" value="preview" class="btn">Preview</button><button class="btn primary" name="action" value="commit">Apply changes</button></div></div>"#,
            icon("shield")
        );
    }
    s.push_str("</div></form>");
    if !sheet.executed {
        if admin && sheet.name == "First table" {
            s.push_str(r#"<div class="panel blank"><h2>Create your first table</h2><p>Review the sample SQL above. Choose <strong>Write controls → Apply changes</strong> to run it, or import your own data.</p><a class="btn import-link" href="/?page=import">Import CSV</a></div>"#);
        } else {
            s.push_str(r#"<div class="panel blank"><h2>Ready to run</h2><p>Use Run query for a read-only result. Keep an unfinished query with Save draft.</p></div>"#);
        }
        return s;
    }
    let q = &sheet.data;
    let order = ws.order();
    let _ = write!(s, r#"<section class="panel results"><div class="tools">"#);
    for (v, ic, title) in [
        ("grid", "grid", "Results"),
        ("chart", "analytics", "Chart"),
        ("plan", "plan", "Query plan"),
    ] {
        s.push_str(&button(
            token,
            "view",
            &[("view", v)],
            if ws.view == v {
                "switch active"
            } else {
                "switch"
            },
            ic,
            title,
            title,
        ));
    }
    let _ = write!(
        s,
        r#"<div class="fill"></div><div class="elapsed">{} {}<b>·</b> {} rows</div>{}<div class="filter">{}<input aria-label="Filter results" type="search" name="filter" value="{}" placeholder="Filter rows"></div></form>{}</div>"#,
        icon("clock"),
        duration(sheet.elapsed),
        order.len(),
        form(token, "filter"),
        icon("search"),
        h(&ws.filter),
        button(
            token,
            "export",
            &[],
            "btn",
            "download",
            "Download filtered CSV",
            "CSV"
        )
    );
    if sheet.total > q.rows.len() {
        let _ = write!(
            s,
            r#"<div class="notice">Showing and exporting the first {} of {} rows. Use LIMIT and OFFSET to page through larger results.</div>"#,
            q.rows.len(),
            sheet.total
        );
    }
    match ws.view.as_str() {
        "chart" => s.push_str(&chart(q, &order)),
        "plan" => {
            if let Some(plan) = &sheet.plan {
                s.push_str(&simple(plan));
            } else {
                let _ = write!(s, r#"<div class="blank">{}</div>"#, h(&q.plan));
            }
        }
        _ if q.columns.is_empty() => {
            let _ = write!(
                s,
                r#"<div class="blank"><h2>{}</h2><p>{} rows affected</p></div>"#,
                h(&q.plan),
                q.affected
            );
        }
        _ => s.push_str(&grid(ws, q, token, &order)),
    }
    s.push_str("</section>");
    s
}

fn grid(ws: &Workspace, q: &QueryResult, t: &str, order: &[usize]) -> String {
    let mut out = String::from(r#"<div class="scroll"><table class="data"><thead><tr><th>#</th>"#);
    for (i, c) in q.columns.iter().enumerate() {
        let is_num = q
            .rows
            .first()
            .is_some_and(|r| matches!(r[i], Value::Int(_) | Value::Real(_)));
        let arrow = match ws.sort {
            Some((j, dir)) if i == j => {
                if dir {
                    " ↓"
                } else {
                    " ↑"
                }
            }
            _ => "",
        };
        let _ = write!(
            out,
            "<th>{}</th>",
            button(
                t,
                "sort",
                &[("i", &i.to_string())],
                "col",
                if is_num { "hash" } else { "string" },
                &format!("Sort {c}"),
                &format!("{c}{arrow}")
            )
        );
    }
    out.push_str("</tr></thead><tbody>");
    for (n, i) in order.iter().enumerate().skip(ws.offset).take(25) {
        let _ = write!(out, "<tr><td>{}</td>", n + 1);
        for (c, v) in q.columns.iter().zip(&q.rows[*i]) {
            let txt = v.to_string();
            let short = h(&txt.chars().take(500).collect::<String>());
            let cell = match (c.as_str(), v) {
                ("status", Value::Text(a))
                    if matches!(a.as_str(), "Paid" | "Pending" | "Shipped" | "Refunded") =>
                {
                    format!(r#"<span class="badge {a}"><i></i>{a}</span>"#)
                }
                ("amount" | "price" | "revenue", Value::Real(v)) => {
                    format!("<strong>${v:.2}</strong>")
                }
                (_, Value::Null) => "<code>NULL</code>".into(),
                (_, Value::Int(_) | Value::Real(_)) => format!("<code>{short}</code>"),
                ("customer", _) => format!("<strong>{short}</strong>"),
                _ => short.clone(),
            };
            let _ = write!(out, r#"<td title="{short}">{cell}</td>"#);
        }
        out.push_str("</tr>");
    }
    out.push_str("</tbody></table></div>");
    if order.is_empty() {
        out.push_str(r#"<p class="blank">No matching rows</p>"#);
    }
    let _ = write!(
        out,
        r#"<div class="pages">{}–{} of {}<div class="fill"></div>"#,
        (ws.offset + 1).min(order.len()),
        (ws.offset + 25).min(order.len()),
        order.len()
    );
    if ws.offset > 0 {
        out.push_str(&button(
            t,
            "back",
            &[],
            "btn",
            "back",
            "Previous page",
            "Previous",
        ));
    }
    if order.len() > ws.offset + 25 {
        out.push_str(&button(t, "next", &[], "btn", "next", "Next page", "Next"));
    }
    out.push_str("</div>");
    out
}
fn chart(q: &QueryResult, order: &[usize]) -> String {
    let empty =
        r#"<p class="blank">Run a query with a numeric column to see a chart.</p>"#.to_string();
    let Some(row) = order.first().map(|n| &q.rows[*n]) else {
        return empty;
    };
    let Some(x) = row
        .iter()
        .rposition(|v| matches!(v, Value::Int(_) | Value::Real(_)))
    else {
        return empty;
    };
    let y = row
        .iter()
        .position(|v| matches!(v, Value::Text(_)))
        .unwrap_or(0);
    let data: Vec<_> = order
        .iter()
        .take(30)
        .map(|i| {
            let row = &q.rows[*i];
            let n = match row[x] {
                Value::Int(n) => n as f64,
                Value::Real(n) => n.0,
                _ => 0.,
            };
            (h(&row[y].to_string()), n)
        })
        .collect();
    let max = data
        .iter()
        .map(|(_, n)| n.abs())
        .fold(0.0_f64, f64::max)
        .max(f64::MIN_POSITIVE);
    let mut out = format!(
        r#"<div class="bars"><h2>{} by {}</h2><p>Absolute bar length · first {} rows</p>"#,
        h(&q.columns[x]),
        h(&q.columns[y]),
        data.len()
    );
    for (name, n) in data {
        let _ = write!(
            out,
            r#"<div><span>{name}</span><b><em style="width:{:.2}%;background:{}"></em></b><code>{n:.2}</code></div>"#,
            100. * (n.abs() / max),
            if n < 0. { "#d46467" } else { "var(--accent)" }
        );
    }
    out.push_str("</div>");
    out
}
fn simple(q: &QueryResult) -> String {
    let mut out = String::from(r#"<div class="scroll"><table><thead><tr>"#);
    for c in &q.columns {
        let _ = write!(out, "<th>{}</th>", h(c));
    }
    out.push_str("</tr></thead><tbody>");
    for row in &q.rows {
        out.push_str("<tr>");
        for cell in row {
            let _ = write!(out, "<td>{}</td>", h(&cell.to_string()));
        }
        out.push_str("</tr>");
    }
    out.push_str("</tbody></table></div>");
    out
}
fn explorer(ws: &Workspace, s: &Schema, t: &str) -> String {
    let mut out = String::from(r#"<section class="layout"><div class="panel pad"><h2>Tables</h2>"#);
    for table in visible(s) {
        out.push_str(&button(
            t,
            "table",
            &[("name", &table.name)],
            if table.name == ws.table {
                "item sel"
            } else {
                "item"
            },
            "grid",
            &table.name,
            &table.name,
        ));
    }
    out.push_str(r#"<a class="btn" href="/?page=import">Import CSV</a></div><div class="panel">"#);
    if let Some(table) = visible(s)
        .find(|a| a.name == ws.table)
        .or_else(|| visible(s).next())
    {
        let args = [("name", table.name.as_str())];
        let _ = write!(
            out,
            r#"<div class="tools"><h2>{}</h2><span class="dim">{} rows</span><div class="fill"></div>{}{}</div><div class="scroll"><table><thead><tr><th>Column</th><th>Type</th><th>Nullable</th><th>Indexes</th></tr></thead><tbody>"#,
            h(&table.name),
            table.rows,
            button(
                t,
                "profile",
                &args,
                "btn",
                "analytics",
                "Profile table",
                "Profile"
            ),
            button(
                t,
                "open",
                &args,
                "btn primary",
                "sql",
                "Query table",
                "Query"
            )
        );
        for c in &table.columns {
            let mut keys: Vec<_> = table
                .indexes
                .iter()
                .filter(|(_, name, _)| name == &c.name)
                .map(|(i, _, u)| format!("{}{}", h(i), if *u { " · UNIQUE" } else { "" }))
                .collect();
            if c.primary {
                keys.push("PRIMARY KEY".to_string());
            }
            let _ = write!(
                out,
                "<tr><td><strong>{}</strong></td><td><code>{}</code></td><td>{}</td><td>{}</td></tr>",
                h(&c.name),
                c.ty,
                if c.nullable { "Yes" } else { "No" },
                keys.join(" · ")
            );
        }
        out.push_str("</tbody></table></div>");
    } else {
        out.push_str(r#"<p class="blank">Import your first table or use CREATE TABLE in the SQL editor.</p>"#);
    }
    out.push_str("</div></section>");
    out
}
fn import(ws: &Workspace, admin: bool, t: &str) -> String {
    if !admin {
        return r#"<div class="panel blank">Only Admins can import tables.</div>"#.into();
    }
    let (name, data) = ws
        .draft_csv
        .as_ref()
        .map_or(("", ""), |(n, c)| (n.as_str(), c.as_str()));
    format!(
        r#"<section class="panel pad upload"><h2>Import a table</h2><p>Paste UTF-8 CSV with a header row. OxiginDB infers types and commits the new table in one transaction. Existing tables stay unchanged.</p>{}<label>New table name<input name="name" required value="{}" placeholder="inventory_2026"></label><label>CSV data<textarea name="csv" required placeholder="sku,product,stock&#10;101,Headphones,42&#10;102,Keyboard,18">{}</textarea></label><button class="btn primary">{} Import CSV</button></form></section>"#,
        form(t, "import"),
        h(name),
        h(data),
        icon("import")
    )
}
fn history(ws: &Workspace, t: &str) -> String {
    let mut out = String::from(
        r#"<section class="panel pad"><h2>Session history</h2><p>Up to 50 recent queries. Reopen a statement in a new tab to edit it.</p>"#,
    );
    for (id, log) in ws.history.iter().enumerate() {
        let _ = write!(
            out,
            r#"<div class="log">{}<code>{}</code><span>{}</span>{}</div>"#,
            if log.ok { icon("check") } else { icon("close") },
            h(&log.sql),
            duration(log.elapsed),
            button(
                t,
                "history",
                &[("id", &id.to_string())],
                "btn",
                "plus",
                "Load query",
                "Open"
            )
        );
    }
    out.push_str("</section>");
    out
}
