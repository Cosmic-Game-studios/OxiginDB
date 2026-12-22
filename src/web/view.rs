use super::*;
use crate::catalog::{PAGED_CACHE_MIB, storage_label};
use oxigindb::RELEASE;

fn brand() -> String {
    format!(
        r#"<div class="brand">{MARK}<div>OxiginDB<small class="version">{RELEASE}</small></div></div>"#
    )
}

fn database_switcher(ws: &Workspace, db: &Database, admin: bool, token: &str) -> (String, String) {
    let name = h(&ws.db_name);
    let storage = storage_label(db);
    let status = format!(
        r#"{}<span class="db-current"><b title="{name}">{name}</b><small title="Connected · {storage}"><i role="img" aria-label="Connected"></i>{storage}</small></span>"#,
        icon("database")
    );
    if !admin {
        return (
            format!(r#"<div class="connection">{status}</div>"#),
            String::new(),
        );
    }
    let manage = if ws.page == SQL {
        r#"<button class="btn" form="sql" name="action" value="page:databases">Manage databases</button>"#
    } else {
        r#"<a class="btn" href="/?page=databases">Manage databases</a>"#
    };
    let mut list = String::new();
    for db in &ws.db_names {
        if db == &ws.db_name {
            let _ = write!(
                list,
                r#"<div class="db-option selected">{}<strong>{name}</strong>{}</div>"#,
                icon("database"),
                icon("check")
            );
        } else if ws.page == SQL {
            list.push_str(&sql_button(
                &format!("database_open:{db}"),
                "db-option",
                "database",
                &format!("Switch to {db}"),
                db,
            ));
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
    let toggle = format!(
        r#"<button class="connection" title="Switch database" popovertarget="db-switch">{status}{}</button>"#,
        icon("next")
    );
    let dialogs = format!(
        r#"<div popover id="db-switch" class="db-modal">
    <div class="pal-title">Switch database<button class="icon-btn" aria-label="Close" popovertarget="db-switch">{}</button></div>
    <div class="db-options">{list}</div>
    <p>Recent SQL tabs stay in this session. Switching clears results and history.</p>
    <button class="btn primary" popovertarget="db-new">{} New database</button>
    {manage}
</div>
<div popover id="db-new" class="db-modal">
    <div class="pal-title">{} New database<button class="icon-btn" aria-label="Close" popovertarget="db-new">{}</button></div>
    {}<label for="db-name">Database name</label>
    <div class="db-input"><input required autofocus id="db-name" name="database" placeholder="my_project" maxlength="48" autocomplete="off" spellcheck="false"><span>.oxdb</span></div>
    <small>Use letters, numbers, underscores or hyphens. Start with a letter or number.</small>
    <fieldset class="db-storage">
        <legend>Storage</legend>
        <label><input type="radio" name="storage" value="paged" checked required>
            <span>Paged <em>Recommended</em><small>Reads from disk on demand. Queries can use additional memory.</small></span>
        </label>
        <label><input type="radio" name="storage" value="classic">
            <span>Classic v1<small>Loads the database into memory. Choose this format for compatibility with older versions.</small></span>
        </label>
    </fieldset>
    <label class="db-cache">Page cache<select name="cache"><option value="4">4 MiB</option><option value="8">8 MiB</option><option selected value="{PAGED_CACHE_MIB}">{PAGED_CACHE_MIB} MiB · Default</option><option value="32">32 MiB</option><option value="64">64 MiB</option></select></label>
    <p>You can return to recent tabs in <strong>{name}</strong> during this session. <noscript>Save your draft before creating a database.</noscript></p>
    <div class="row"><button type="button" class="btn" popovertarget="db-new">Cancel</button><button type="submit" class="btn primary">Create database</button></div>
    </form>
</div>"#,
        icon("close"),
        icon("plus"),
        icon("database"),
        icon("close"),
        form(token, "database_create")
    );
    (toggle, dialogs)
}
const MARK: &str = r##"<svg class="mark" viewBox="0 0 32 32" aria-hidden="true"><path fill="#8cfadb" d="M16 0 30 8 23 12 16 8 9 12 2 8Z"/><path fill="#25bda1" d="M2 10 9 14 9 20 16 24 16 32 2 24Z"/><path fill="#51e4bd" d="M30 10 30 24 16 32 16 24 23 20 23 14Z"/></svg>"##;
const NAMES: [&str; 11] = [
    "SQL editor",
    "Visual editor",
    "Data explorer",
    "Analytics",
    "Documents",
    "Key-value",
    "Vector search",
    "Agents &amp; API",
    "Databases",
    "Query history",
    "Import CSV",
];
const HEAD: &str = r#"<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><meta name="color-scheme" content="light dark"><link rel="stylesheet" href="/style.css"><link rel="icon" href="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 32 32'%3E%3Cpath fill='%2325bda1' d='M16 0 30 8v16l-14 8-14-8V8zM16 8 9 12v8l7 4 7-4v-8z'/%3E%3C/svg%3E"><title>"#;
pub(super) fn h(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}
pub(super) fn icon(id: &str) -> String {
    let path = match id {
        "sql" => "m7 6-6 6 6 6 M17 6l6 6-6 6 M14 3l-4 18",
        "explorer" | "grid" => {
            "M4 4h16q1 0 1 1v14q0 1-1 1H4q-1 0-1-1V5q0-1 1-1 M3 9h18 M9 9v11 M3 14.5h18"
        }
        "database" => "M3 6c0-5 18-5 18 0s-18 5-18 0v12c0 5 18 5 18 0V6M3 12c0 5 18 5 18 0",
        "designer" => "M3 4h7v7H3zM14 13h7v7h-7zM10 7h7v6M7 11v6h7",
        "vectors" => "M2 5h6v6H2zM16 3h5v5h-5zM10 16h6v5h-6zM8 7l8-1M6 11l5 5M18 8l-4 8",
        "agents" => "M7 6l-6 6 6 6M17 6l6 6-6 6M14 3l-4 18",
        "databases" => "M3 6a9 3 0 1 0 18 0 9 3 0 1 0-18 0v12a9 3 0 0 0 18 0V6M3 12a9 3 0 0 0 18 0",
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
        "help" => {
            "M22 12a10 10 0 1 1-20 0 10 10 0 1 1 20 0M9 9a3 3 0 1 1 5 2c-1 1-2 1-2 3M12 17v.2"
        }
        "sidebar" => "M5 4h14q2 0 2 2v12q0 2-2 2H5q-2 0-2-2V6q0-2 2-2M9 4v16",
        "copy" => "M9 9h12v12H9zM5 15H3V3h12v2",
        "density" => "M3 5h18M3 10h18M3 15h18M3 20h18",
        "up" => "m6 15 6-6 6 6",
        "plus" => "M5 12h14 M12 5v14",
        "transfer" => "M3 7h17m-5-5 5 5-5 5M21 17H4m5 5-5-5 5-5",
        "trash" => "M3 6h18M9 6V3h6v3m-10 0 1 15h12l1-15M10 10v7m4-7v7",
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
pub(super) fn hidden(name: &str, v: &str) -> String {
    format!(r#"<input type="hidden" name="{name}" value="{}">"#, h(v))
}
pub(super) fn form(token: &str, action: &str) -> String {
    format!(
        r#"<form method="post" action="/">{token}{}"#,
        hidden("action", action)
    )
}
pub(super) fn button(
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
pub(super) fn visible(schema: &Schema) -> impl Iterator<Item = &oxigindb::TableInfo> {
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
    let editing = ws.page == SQL;
    let (connection, dialogs) = database_switcher(ws, db, admin, &token);
    // The first submit control in document order is the default for Enter.
    let default_action = if editing {
        r#"<button hidden style="display:none" type="submit" form="sql" name="action" value="auto"></button>"#
    } else {
        ""
    };
    let mut out = format!(
        r#"{HEAD}{title} · OxiginDB {RELEASE}</title><script defer src="/ui.js"></script></head><body class="{}">{default_action}{dialogs}<input id="nav" type="checkbox" aria-label="Toggle workspace menu"><label class="shade" for="nav"></label><aside id="sidebar">{}{connection}<nav aria-label="Workspace"><h4>Workspace</h4>"#,
        if ws.dark { "dark" } else { "light" },
        brand()
    );
    for (p, name) in PAGES.iter().zip(NAMES) {
        if *p == "documents" {
            out.push_str("<h4>Data stores</h4>");
        } else if *p == "agents" {
            out.push_str("<h4>Manage</h4>");
        }
        let current = if ws.page == *p {
            r#" class="current" aria-current="page""#
        } else {
            ""
        };
        if editing {
            let _ = write!(
                out,
                r#"<button form="sql" name="action" value="page:{p}"{current}>{}{name}</button>"#,
                icon(p)
            );
        } else {
            let _ = write!(
                out,
                r#"<a href="/?page={p}"{current}>{}{name}</a>"#,
                icon(p)
            );
        }
    }
    let tables = visible(&schema).count();
    let _ = write!(
        out,
        r#"<div class="rule"></div><h4>Tables <span>{tables}</span></h4>"#
    );
    if tables > 0 {
        let _ = write!(
            out,
            r#"<label class="table-search enhanced">{}<input type="search" placeholder="Find a table" aria-label="Find a table" autocomplete="off"></label>"#,
            icon("search")
        );
    }
    let mut options = String::new();
    for t in visible(&schema) {
        let name = h(&t.name);
        let _ = write!(
            out,
            r#"<div class="object-row"><details><summary aria-label="Show columns of {name}" title="Show columns">{}</summary><div class="tree-cols">"#,
            icon("next")
        );
        for c in &t.columns {
            let _ = write!(
                out,
                r#"<div title="{}"><span>{}</span><small>{}</small></div>"#,
                h(&c.name),
                h(&c.name),
                if c.primary {
                    format!("PK · {}", c.ty)
                } else {
                    c.ty.to_string()
                }
            );
        }
        let _ = write!(out, r#"</div></details><div class="table-link">"#);
        if editing {
            let _ = write!(
                out,
                r#"<button form="sql" name="action" value="open:{name}" class="object" title="Query {name}"><span>{}</span><span>{name}</span><small>{}</small></button>"#,
                icon("grid"),
                t.rows
            );
        } else {
            let _ = write!(
                out,
                r#"{}{}<button class="object" title="Query {name}"><span>{}</span><span>{name}</span><small>{}</small></button></form>"#,
                form(&token, "open"),
                hidden("name", &t.name),
                icon("grid"),
                t.rows
            );
        }
        out.push_str("</div></div>");
        let _ = write!(options, r#"<option value="{name}"></option>"#);
    }
    if tables == 0 {
        out.push_str(r#"<p class="empty-tables">No tables yet</p>"#);
    }
    out.push_str(r#"<p id="no-tables" class="empty-tables" hidden>No matching tables</p>"#);
    let theme = if ws.dark { "sun" } else { "moon" };
    let (cmd_form, cmd_end) = if editing {
        (
            r#"<div class="cmd-line"><input form="sql""#.to_string(),
            r#"<button class="btn primary" form="sql" name="action" value="command">Go</button></div>"#,
        )
    } else {
        (
            format!(r#"{}<input required"#, form(&token, "command")),
            r#"<button class="btn primary">Go</button></form>"#,
        )
    };
    let toggle = if editing {
        sql_button("theme", "icon-btn", theme, "Switch theme", "")
    } else {
        button(&token, "theme", &[], "icon-btn", theme, "Switch theme", "")
    };
    for p in PAGES {
        let _ = write!(options, r#"<option value="{p}"></option>"#);
    }
    let create = if admin {
        format!(
            r#"<button class="btn primary db-new" aria-label="New database" popovertarget="db-new" title="New database">{} <span>New database</span></button>"#,
            icon("plus")
        )
    } else {
        String::new()
    };
    let sidebar = icon("sidebar");
    let db_label = if admin {
        format!(
            r#"<button class="crumb" popovertarget="db-switch" title="Switch database"><span>{}</span>{}</button>"#,
            h(&ws.db_name),
            icon("next")
        )
    } else {
        format!(
            r#"<span class="crumb"><span>{}</span>{}</span>"#,
            h(&ws.db_name),
            icon("next")
        )
    };
    let role = if admin { "Admin" } else { "Viewer" };
    let _ = write!(
        out,
        r#"</nav><footer><div class="avatar">{}</div><div><b>Local {role}</b><small>{}</small></div>{}</footer></aside><div class="shell"><header><label class="mobile icon-btn" title="Workspace menu" for="nav">{}</label><button class="sidebar-button enhanced icon-btn" aria-controls="sidebar" aria-expanded="true" aria-label="Toggle sidebar" title="Toggle sidebar">{sidebar}</button><div class="location">{db_label}<h1>{title}</h1></div><div class="fill"></div><button accesskey="k" popovertarget="palette" class="command" aria-label="Quick command" title="Quick command (Alt+K)">{}<span>Quick command</span><kbd>Alt K</kbd></button>{create}{}</header><div popover id="palette" aria-label="Quick command"><div class="pal-title">{} Quick command<button class="icon-btn" aria-label="Close quick command" popovertarget="palette">{}</button></div>{cmd_form} autofocus aria-label="Search commands" name="command" list="commands" placeholder="Table, page or SELECT query…" autocomplete="off"><datalist id="commands">{options}</datalist>{cmd_end}<div id="matches" role="listbox" aria-label="Commands" class="enhanced"></div><div class="command-help enhanced"><span><kbd>↑</kbd> <kbd>↓</kbd> Navigate</span><span><kbd>Enter</kbd> Open</span><span><kbd>Esc</kbd> Close</span></div><p>Open a table by name, type <code>new</code> for a query tab or run a read-only SQL statement.</p></div><main>"#,
        if admin { "A" } else { "V" },
        if admin { "Read & write" } else { "Read only" },
        button(&token, "logout", &[], "icon-btn", "logout", "Sign out", ""),
        icon("menu"),
        icon("search"),
        toggle,
        icon("spark"),
        icon("close")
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
        "designer" => designer::render(ws, db, &schema, csrf),
        "databases" => databases::render(ws, db, &schema, admin, &token),
        "agents" | "vectors" => integrations::render(ws, db, admin, &token),
        "analytics" => profile::render(ws, db, &schema, csrf),
        "documents" | "keys" => stores::render(ws, db, admin, csrf),
        "explorer" => explorer(ws, &schema, &token, admin),
        "history" => history(ws, &token),
        "import" => import(ws, admin, &token),
        _ => editor(ws, admin, &token),
    });
    let _ = write!(
        out,
        r#"</main><div class="footnote"><i></i> Local engine<span>·</span><span>{} tables</span><span>·</span><span>{:.1} KiB</span><div class="fill"></div>OxiginDB {}</div></div><div id="feedback" role="status" aria-live="polite"></div></body></html>"#,
        visible(&schema).count(),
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
pub(super) fn syntax(sql: &str) -> String {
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
// Editor controls share the SQL form, including controls rendered outside its DOM subtree.
// This preserves a changed draft on navigation and never runs the SQL implicitly.
fn sql_button(action: &str, class: &str, ic: &str, title: &str, label: &str) -> String {
    let graphic = if ic.is_empty() {
        String::new()
    } else {
        icon(ic)
    };
    format!(
        r#"<button form="sql" name="action" value="{}" class="{class}" aria-label="{}" title="{}">{graphic}{}</button>"#,
        h(action),
        h(title),
        h(title),
        h(label)
    )
}
fn editor(ws: &Workspace, admin: bool, token: &str) -> String {
    let sheet = &ws.tabs[ws.current];
    let mut s = format!(
        r#"<form id="sql" class="codebox" action="/" method="post">{token}{}<div class="tab-bar"><div class="tabs" aria-label="Queries">"#,
        hidden("epoch", &ws.epoch.to_string())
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
    let undo = if ws.closed.is_some() {
        sql_button(
            "undo_close",
            "icon-btn",
            "history",
            "Reopen last closed tab",
            "",
        )
    } else {
        String::new()
    };
    let copy = icon("copy");
    let up = icon("up");
    let lines = sheet.sql.lines().count().clamp(1, 1000);
    let numbers = (1..=lines)
        .map(|n| n.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    let _ = write!(
        s,
        r#"<button name="action" value="new" class="icon-btn" accesskey="n" title="New query · Alt+N">{}</button></div><div class="tab-tools">{undo}<button type="button" class="icon-btn enhanced copy-sql" aria-label="Copy SQL" title="Copy SQL">{copy}</button><button type="button" class="icon-btn" popovertarget="editor-help" aria-label="Editor help" title="Editor help">{}</button><button name="action" value="close" class="icon-btn" title="Close current tab">{}</button><button type="button" class="icon-btn enhanced fold-editor" aria-expanded="true" aria-controls="editor" title="Collapse editor" aria-label="Collapse editor">{up}</button></div></div><div class="editor" id="editor"><div class="codearea"><pre class="nums" aria-hidden="true">{numbers}</pre><div class="source"><pre aria-hidden="true">{}</pre><textarea name="sql" wrap="off" aria-label="SQL query" spellcheck="false" autocomplete="off" placeholder="Write a SQL query…" autocapitalize="off">
{}</textarea></div></div></div><div class="actions"><button name="action" value="run" accesskey="r" class="btn play">{} Run query <kbd>Alt R</kbd></button><button name="action" value="explain" class="btn text" title="Show execution plan">{} Explain</button><button name="action" value="draft" class="btn text" title="Keep this tab in the current session">{} Save draft</button><div class="fill"></div><span class="position enhanced"></span>"#,
        icon("plus"),
        icon("help"),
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
            r#"<button type="button" class="btn text" title="Preview or apply changes" aria-label="Write controls" popovertarget="writes">{}<span>Write controls</span></button><div id="writes" popover><h2>Apply a SQL batch</h2><p>Preview validates the whole batch and rolls it back. Apply commits all changes if every statement succeeds.</p><div class="row"><button name="action" value="preview" class="btn">Preview</button><button class="btn primary" name="action" value="commit">Apply changes</button></div></div>"#,
            icon("shield")
        );
    }
    s.push_str(r#"</div></form><div id="editor-help" popover><div class="pal-title">Working with SQL<button class="icon-btn" popovertarget="editor-help" aria-label="Close">×</button></div><p>Run a read-only query with <kbd>Alt R</kbd>. Open a query tab with <kbd>Alt N</kbd> or the command menu with <kbd>Alt K</kbd>. Browser access keys vary by platform.</p><p>With browser shortcuts enabled, use <kbd>Ctrl K</kbd> to search, <kbd>Ctrl Enter</kbd> to run the full read-only batch from the editor, and <kbd>Ctrl S</kbd> to keep a draft. Use ⌘ on Mac.</p><p>Press <kbd>Ctrl G</kbd> to enter the results. Move with the arrows, copy a value with <kbd>Ctrl C</kbd>, or press <kbd>Enter</kbd> to inspect the row. Expand a table to see its columns. Select a row number in Results to read full values. Press Enter in Filter rows to search.</p><p>Editor tabs remember filters and sorting. Reopen the last closed tab with the history icon. Switching databases clears results and history. Save important queries separately before signing out.</p></div>"#);
    if !sheet.executed {
        if admin && sheet.name == "First table" && ws.table.is_empty() {
            s.push_str(r#"<div class="panel blank"><h2>Create your first table</h2><p>Design columns visually or review the example above and use <strong>Write controls → Apply changes</strong>.</p><button form="sql" name="action" value="page:databases" class="btn primary import-link">Design a table</button> <button form="sql" name="action" value="page:import" class="btn import-link">Import CSV</button></div>"#);
        } else {
            s.push_str(r#"<div class="panel blank"><h2>Ready to run</h2><p>Use Run query for a read-only result. Keep an unfinished query with Save draft.</p></div>"#);
        }
        return s;
    }
    let stale = if sheet.edited { "" } else { " hidden" };
    let _ = write!(
        s,
        r#"<div class="draft-info" role="status"{stale}>Draft changed. Results below are from the previous run.</div>"#
    );
    let q = &sheet.data;
    let state = ws.grid();
    let order = ws.order();
    let _ = write!(s, r#"<section class="panel results"><div class="tools">"#);
    for (v, ic, title) in [
        ("grid", "grid", "Results"),
        ("chart", "analytics", "Chart"),
        ("plan", "plan", "Query plan"),
    ] {
        s.push_str(&sql_button(
            &format!("view:{v}"),
            if state.view == v {
                "switch active"
            } else {
                "switch"
            },
            ic,
            title,
            title,
        ));
    }
    let clear = if state.filter.is_empty() {
        String::new()
    } else {
        sql_button("clear", "icon-btn", "close", "Clear filter", "")
    };
    let count = if state.filter.is_empty() {
        format!(
            "{} {}",
            order.len(),
            if order.len() == 1 { "row" } else { "rows" }
        )
    } else {
        format!("{} of {} rows", order.len(), q.rows.len())
    };
    let density = if state.view == "grid" && !q.columns.is_empty() {
        format!(
            r#"<button type="button" class="icon-btn enhanced density" aria-pressed="false" aria-label="Compact rows" title="Compact rows">{}</button>"#,
            icon("density")
        )
    } else {
        String::new()
    };
    let _ = write!(
        s,
        r#"<div class="fill"></div><div class="elapsed">{} {}<b>·</b> {count}</div><div class="filter"><input form="sql" aria-label="Filter results" type="search" name="filter" value="{}" placeholder="Filter rows" autocomplete="off">{}{clear}</div>{density}{}</div>"#,
        icon("clock"),
        duration(sheet.elapsed),
        h(&state.filter),
        sql_button("filter", "icon-btn filter-go", "search", "Apply filter", ""),
        button(
            token,
            "export",
            &[("epoch", &ws.epoch.to_string())],
            "btn",
            "download",
            "Download filtered CSV",
            "CSV"
        )
    );
    if sheet.total > q.rows.len() {
        let _ = write!(
            s,
            r#"<div class="notice">Showing and exporting the first {} of {}{} rows. Use LIMIT and OFFSET to page through larger results.</div>"#,
            q.rows.len(),
            if sheet.total_capped { "at least " } else { "" },
            sheet.total
        );
    }
    match state.view.as_str() {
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
        _ => s.push_str(&grid(ws, q, &order)),
    }
    s.push_str("</section>");
    s
}

fn inspector(q: &QueryResult, order: &[usize], index: usize) -> String {
    let Some(&row) = order.get(index) else {
        return String::new();
    };
    let mut out = format!(
        r#"<section class="inspector" aria-label="Row details"><div class="inspect-top"><strong>Row {} of {}</strong><div class="fill"></div>"#,
        index + 1,
        order.len()
    );
    if index > 0 {
        out.push_str(&sql_button(
            &format!("inspect:{}", index - 1),
            "icon-btn",
            "back",
            "Previous row",
            "",
        ));
    }
    if index + 1 < order.len() {
        out.push_str(&sql_button(
            &format!("inspect:{}", index + 1),
            "icon-btn",
            "next",
            "Next row",
            "",
        ));
    }
    out.push_str(&sql_button(
        "dismiss",
        "icon-btn",
        "close",
        "Close row details",
        "",
    ));
    out.push_str("</div><dl>");
    for (name, value) in q.columns.iter().zip(&q.rows[row]) {
        let ty = match value {
            Value::Null => "NULL",
            Value::Bool(_) => "BOOLEAN",
            Value::Int(_) => "INTEGER",
            Value::Real(_) => "REAL",
            Value::Text(_) => "TEXT",
        };
        let text = match value {
            Value::Text(s) if s.is_empty() => r#"<em>Empty string</em>"#.to_string(),
            Value::Null => "<em>NULL</em>".to_string(),
            _ => h(&value.to_string()),
        };
        let _ = write!(
            out,
            r#"<dt><span>{}</span><small>{ty}</small></dt><dd>{text}</dd>"#,
            h(name)
        );
    }
    out.push_str("</dl></section>");
    out
}
fn grid(ws: &Workspace, q: &QueryResult, order: &[usize]) -> String {
    let grid = ws.grid();
    let mut out = String::from(
        r#"<div class="split-view"><div class="scroll"><table class="data" aria-label="Query results"><thead><tr><th>#</th>"#,
    );
    for (i, c) in q.columns.iter().enumerate() {
        let is_num = q
            .rows
            .first()
            .is_some_and(|r| matches!(r[i], Value::Int(_) | Value::Real(_)));
        let arrow = match grid.sort {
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
            r#"<th scope="col" aria-sort="{}">{}</th>"#,
            match arrow {
                " ↓" => "descending",
                " ↑" => "ascending",
                _ => "none",
            },
            sql_button(
                &format!("sort:{i}"),
                "col",
                if is_num { "hash" } else { "string" },
                &format!("Sort {c}"),
                &format!("{c}{arrow}")
            )
        );
    }
    out.push_str("</tr></thead><tbody>");
    for (n, i) in order.iter().enumerate().skip(grid.offset).take(25) {
        let selected = if grid.inspect == Some(n) {
            "selected-row"
        } else {
            ""
        };
        let _ = write!(
            out,
            r#"<tr class="{selected}"><td>{}</td>"#,
            sql_button(
                &format!("inspect:{n}"),
                "row-id",
                "",
                &format!("Inspect row {}", n + 1),
                &(n + 1).to_string()
            )
        );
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
            // Use the unformatted value for copy, even when the visible cell is abbreviated.
            let raw = if txt.contains(['\0', '\r'])
                || txt.len() > 500 && txt.chars().nth(500).is_some()
            {
                let json = serde_json::to_string(&txt).expect("a string is valid JSON");
                format!(r#" data-raw="{}""#, h(&json))
            } else {
                String::new()
            };
            let _ = write!(out, r#"<td title="{short}"{raw}>{cell}</td>"#);
        }
        out.push_str("</tr>");
    }
    out.push_str("</tbody></table>");
    if order.is_empty() {
        out.push_str(r#"<div class="blank"><h2>No matching rows</h2>"#);
        if !grid.filter.is_empty() {
            out.push_str(&sql_button(
                "clear",
                "btn",
                "close",
                "Clear filter",
                "Clear filter",
            ));
        }
        out.push_str("</div>");
    }
    out.push_str("</div>");
    if let Some(position) = grid.inspect {
        out.push_str(&inspector(q, order, position));
    }
    let _ = write!(
        out,
        r#"</div><div class="pages"><strong>{}–{} of {}</strong><span class="inspect-hint">Select a row number to inspect it</span><div class="copy-tools" hidden><button type="button" class="btn copy-cell">Copy value</button><button type="button" class="btn copy-row">Copy row</button></div><div class="fill"></div>"#,
        (grid.offset + 1).min(order.len()),
        (grid.offset + 25).min(order.len()),
        order.len()
    );
    if grid.offset > 0 {
        out.push_str(&sql_button(
            "back",
            "btn",
            "back",
            "Previous page",
            "Previous",
        ));
    }
    if order.len() > grid.offset + 25 {
        out.push_str(&sql_button("next", "btn", "next", "Next page", "Next"));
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
fn explorer(ws: &Workspace, s: &Schema, t: &str, admin: bool) -> String {
    if let Some(html) = entry::render(ws, admin, t) {
        return html;
    }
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
        let add = if admin {
            button(
                t,
                "row_new",
                &args,
                "btn primary",
                "plus",
                "Add row",
                "Add row",
            )
        } else {
            String::new()
        };
        let _ = write!(
            out,
            r#"<div class="tools"><h2>{}</h2><span class="dim">{} rows</span><div class="fill"></div>{}{}{add}</div><div class="scroll"><table><thead><tr><th>Column</th><th>Type</th><th>Nullable</th><th>Indexes</th></tr></thead><tbody>"#,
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
            button(t, "open", &args, "btn", "sql", "Query table", "Query")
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
        out.push_str(r#"<p class="blank">No tables yet. <a class="btn" href="/?page=databases">Go to Databases</a></p>"#);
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
