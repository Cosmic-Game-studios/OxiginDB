//! Database home and bounded no-SQL table builder.
use super::view::{button, form, h, hidden, icon, visible};
use super::{Database, Fields, Schema, Workspace, field, quote};
use std::fmt::Write as _;

#[derive(Default, PartialEq)]
pub(super) enum Section {
    #[default]
    Overview,
    Builder,
    Migration,
}

#[derive(Default)]
pub(super) struct Home {
    pub(super) section: Section,
    draft: Fields,
}

const EXTRA_COLUMNS: usize = 4;
const TYPES: [(&str, &str); 4] = [
    ("INTEGER", "Integer"),
    ("TEXT", "Text"),
    ("REAL", "Real number"),
    ("BOOLEAN", "True / false"),
];

fn identifier(s: &str, label: &str) -> Result<String, String> {
    let name = s.trim();
    if name.len() > 48
        || !name.starts_with(|c: char| c.is_ascii_alphabetic())
        || !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
    {
        return Err(format!(
            "{label} must begin with a letter. Use 1–48 letters A–Z, digits or underscores."
        ));
    }
    Ok(name.to_ascii_lowercase())
}

fn table_sql(f: &Fields) -> Result<(String, String), String> {
    let name = identifier(field(f, "table_name"), "Table name")?;
    let key = identifier(field(f, "pk_name"), "Primary key")?;
    let ty = match field(f, "pk_type") {
        "TEXT" => "TEXT",
        "INTEGER" => "INTEGER",
        _ => return Err("Use Integer or Text for the primary key.".into()),
    };
    let mut names = vec![key.clone()];
    let mut definitions = vec![format!("{} {ty} PRIMARY KEY", quote(&key))];
    for i in 1..=EXTRA_COLUMNS {
        let value = field(f, &format!("column{i}"));
        let required = f.contains_key(&format!("required{i}"));
        if value.trim().is_empty() && !required {
            continue;
        }
        let column = identifier(value, &format!("Column {i}"))?;
        if names.contains(&column) {
            return Err(format!("The column name “{column}” is already in use."));
        }
        let ty = TYPES
            .iter()
            .find(|(ty, _)| *ty == field(f, &format!("type{i}")))
            .map(|(ty, _)| *ty)
            .ok_or_else(|| format!("Choose a data type for column {i}."))?;
        let constraint = if required { " NOT NULL" } else { "" };
        definitions.push(format!("{} {ty}{constraint}", quote(&column)));
        names.push(column);
    }
    let sql = format!("CREATE TABLE {} ({})", quote(&name), definitions.join(", "));
    Ok((name, sql))
}

impl Workspace {
    pub(super) fn create_table(&mut self, db: &Database, f: &Fields) -> Result<(), String> {
        self.page = "databases".into();
        self.home.section = Section::Builder;
        if f.values().map(String::len).sum::<usize>() > 4096 {
            return Err("Use short table and column names (48 characters each).".into());
        }
        self.home.draft = f
            .iter()
            .filter(|(k, _)| {
                k.starts_with("column")
                    || k.starts_with("type")
                    || k.starts_with("required")
                    || matches!(k.as_str(), "table_name" | "pk_name" | "pk_type")
            })
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let (name, sql) = table_sql(f)?;
        db.execute(&sql)?;
        self.home = Home::default();
        self.select_table(&name);
        self.note = Some(format!(
            "Created {name}. View its columns in Data explorer or build a query in Visual editor."
        ));
        Ok(())
    }
}

fn builder(ws: &Workspace, empty: bool, token: &str) -> String {
    let f = &ws.home.draft;
    let value = |k: &str, default: &str| h(f.get(k).map_or(default, String::as_str));
    let types = |key: &str, primary: bool| {
        let current = f
            .get(key)
            .map_or(if primary { "INTEGER" } else { "TEXT" }, String::as_str);
        TYPES
            .iter()
            .take(if primary { 2 } else { 4 })
            .map(|(ty, label)| {
                let selected = if current == *ty { " selected" } else { "" };
                format!(r#"<option value="{ty}"{selected}>{label}</option>"#)
            })
            .collect::<String>()
    };
    let mut rows = String::new();
    for i in 1..=EXTRA_COLUMNS {
        if i == 2 {
            let open = if (2..=EXTRA_COLUMNS).any(|n| {
                !field(f, &format!("column{n}")).is_empty()
                    || f.contains_key(&format!("required{n}"))
            }) {
                " open"
            } else {
                ""
            };
            let _ = write!(
                rows,
                r#"<details{open}><summary>Add more columns</summary>"#
            );
        }
        let key = format!("column{i}");
        let checked = if f.contains_key(&format!("required{i}")) {
            " checked"
        } else {
            ""
        };
        let _ = write!(
            rows,
            r#"<div class="dh-col">
        <label>Column {i}<input name="{key}" value="{}" maxlength="48" placeholder="{}" autocomplete="off"></label>
        <label>Data type<select name="type{i}">{}</select></label>
        <label class="dh-check"><input type="checkbox" name="required{i}"{checked}>Required</label></div>"#,
            value(&key, if i == 1 { "name" } else { "" }),
            if i == 1 { "name" } else { "Optional" },
            types(&format!("type{i}"), false)
        );
    }
    format!(
        r#"<section class="panel dh-card dh-build">
        <div class="dh-heading">{}<h2>{}</h2></div>
        <p>Use letters, digits and underscores. Start with a letter. Names are saved in lowercase.</p>
        {}{}
        <label>Table name<input required maxlength="48" name="table_name" value="{}" placeholder="projects" autocomplete="off"></label>
        <div class="dh-col dh-key">
        <label>Primary key<input required maxlength="48" name="pk_name" value="{}" autocomplete="off"></label>
        <label>Data type<select name="pk_type">{}</select></label>
        <span>{} Unique</span>
        <p>Supply a different key for every row, such as a project number.</p></div>
        <p>Leave unused columns blank. Required columns must have a value in every row.</p>
        {rows}</details>
        <div class="dh-actions"><button class="btn primary">{} Create table</button>
        <a href="/?page=import" class="btn">Import CSV instead</a>{}</div></form></section>"#,
        icon("grid"),
        if empty {
            "Create your first table"
        } else {
            "Create a table"
        },
        form(token, "create_table"),
        hidden("epoch", &ws.epoch.to_string()),
        value("table_name", ""),
        value("pk_name", "id"),
        types("pk_type", true),
        icon("keys"),
        icon("plus"),
        if empty {
            ""
        } else {
            r#"<a href="/?page=databases">Cancel</a>"#
        }
    )
}

fn databases(ws: &Workspace, token: &str) -> String {
    let mut items = String::new();
    for (i, name) in ws.db_names.iter().enumerate() {
        let escaped = h(name);
        let active = *name == ws.db_name;
        let _ = write!(
            items,
            r#"<div class="dh-db{}">{}<div><strong>{escaped}</strong><small>{}</small></div>"#,
            if active { " dh-connected" } else { "" },
            icon("database"),
            if i == 0 {
                "Startup database"
            } else {
                "Managed database"
            }
        );
        if active {
            let _ = write!(
                items,
                r#"<span class="dh-good" aria-label="Connected">{}</span>"#,
                icon("check")
            );
        } else {
            items.push_str(&button(
                token,
                "database_open",
                &[("database", name)],
                "btn",
                "",
                &format!("Open {name}"),
                "Open",
            ));
            if i > 0 {
                let _ = write!(
                    items,
                    r#"<button class="icon-btn dh-danger" popovertarget="trash-{i}" aria-label="Delete {escaped}" title="Move to Trash">{}</button>
                <div popover class="db-modal" id="trash-{i}"><h2>Move {escaped} to Trash?</h2>
                <p>The file stays on disk. Restore it from Databases when you need it again.</p>
                {}{}<label>Type <strong>{escaped}</strong> to confirm<input name="confirm" required autocomplete="off"></label>
                <div class="dh-actions"><button type="button" class="btn" popovertarget="trash-{i}">Cancel</button><button class="btn dh-danger">Move to Trash</button></div></form></div>"#,
                    icon("trash"),
                    form(token, "database_trash"),
                    hidden("database", name)
                );
            }
        }
        items.push_str("</div>");
    }
    let mut trash = String::new();
    for name in &ws.tools.trash {
        let _ = write!(
            trash,
            r#"<div class="dh-db"><div><strong>{}</strong></div>{}</div>"#,
            h(name),
            button(
                token,
                "database_restore",
                &[("database", name)],
                "btn",
                "",
                &format!("Restore {name}"),
                "Restore"
            )
        );
    }
    if trash.is_empty() {
        trash.push_str("<p>Trash is empty.</p>")
    }
    format!(
        r#"<section class="panel dh-card"><div class="dh-heading"><h2>Local databases</h2><span class="dh-number">{}</span></div>
        <p>Copy unsaved SQL before switching. Opening another database closes your tabs and clears session history.</p>
        <div class="dh-list">{items}</div><button class="btn dh-wide" popovertarget="db-new">{} New database</button>
        <details class="dh-trash"><summary>{} Trash ({})</summary>
        <p>Switch all sessions away and revoke active API keys before moving a database. The startup file is protected.</p>
        {trash}</details></section>"#,
        ws.db_names.len(),
        icon("plus"),
        icon("trash"),
        ws.tools.trash.len()
    )
}

pub(super) fn metric(count: u64, noun: &str) -> String {
    let suffix = if count == 1 {
        ""
    } else if noun.ends_with("index") {
        "es"
    } else {
        "s"
    };
    format!("{count} {noun}{suffix}")
}

fn schema_list(schema: &Schema, token: &str) -> String {
    let mut html = String::from(
        r#"<section class="panel dh-card"><div class="dh-heading"><h2>Tables</h2><a href="/?page=explorer">Data explorer →</a></div>"#,
    );
    for table in visible(schema).take(8) {
        let _ = write!(
            html,
            r#"<div class="dh-db">{}<div><strong>{}</strong><small>{} · {}</small></div>{}{}</div>"#,
            icon("grid"),
            h(&table.name),
            metric(table.columns.len() as u64, "column"),
            metric(table.rows as u64, "row"),
            button(
                token,
                "table",
                &[("name", &table.name)],
                "btn",
                "",
                &format!("Inspect schema of {}", table.name),
                "Schema"
            ),
            button(
                token,
                "open",
                &[("name", &table.name)],
                "btn",
                "",
                &format!("Query {}", table.name),
                "Query"
            )
        );
    }
    if visible(schema).count() > 8 {
        html.push_str(r#"<a class="btn dh-wide" href="/?page=explorer">Browse all tables</a>"#)
    }
    html.push_str("</section>");
    html
}

fn size(bytes: u64) -> String {
    for (scale, unit) in [(1 << 30, "GiB"), (1 << 20, "MiB"), (1 << 10, "KiB")] {
        if bytes >= scale {
            return format!("{:.1} {unit}", bytes as f64 / scale as f64);
        }
    }
    format!("{bytes} B")
}

fn link(path: &str, ic: &str, name: &str, note: &str) -> String {
    format!(
        r#"<a class="dh-path" href="/?page={path}">{}<span><strong>{name}</strong><small>{note}</small></span>{}</a>"#,
        icon(ic),
        icon("next")
    )
}

pub(super) fn render(
    ws: &Workspace,
    db: &Database,
    schema: &Schema,
    admin: bool,
    token: &str,
) -> String {
    if admin && ws.home.section == Section::Migration {
        return ws.transfer.render(token);
    }
    let name = h(&ws.db_name);
    let count = visible(schema).count();
    let rows = visible(schema).map(|t| t.rows as u128).sum::<u128>();
    let stats = format!(
        r#"<section class="panel dh-active">
        <div class="dh-heading"><span class="dh-mark">{}</span><div><small class="dh-status"><i></i> Connected</small>
        <h2>{name}</h2><small>{}</small></div></div>
        <dl><div><dt>Tables</dt><dd>{count}</dd></div><div><dt>Rows</dt><dd>{rows}</dd></div><div><dt>File size</dt><dd>{}</dd></div></dl></section>"#,
        icon("database"),
        crate::catalog::storage_label(db),
        size(schema.bytes)
    );
    let mut main = stats;
    let mut rail = String::new();
    if admin {
        let flow = ws.transfer.label();
        let _ = write!(
            main,
            r#"<div class="dh-actions">{}<a class="btn" href="/?page=import">{} Import CSV</a>
        <a class="btn" href="/?page=databases&amp;flow=migrate">{} {flow}</a></div>"#,
            if count > 0 && ws.home.section != Section::Builder {
                format!(
                    r#"<a class="btn primary" href="/?page=databases&amp;flow=table">{} Create table</a>"#,
                    icon("plus")
                )
            } else {
                String::new()
            },
            icon("import"),
            icon("transfer")
        );
        if count == 0 || ws.home.section == Section::Builder {
            main.push_str(&builder(ws, count == 0, token));
        }
        rail.push_str(&databases(ws, token));
    } else {
        main.push_str("<p>Only administrators can manage databases.</p>");
    }
    if count > 0 {
        main.push_str(&schema_list(schema, token))
    }
    let _ = write!(
        rail,
        r#"<section class="panel dh-card"><h2>Next steps</h2>{}{}{}</section>"#,
        link(
            "designer",
            "designer",
            "Visual editor",
            "Build a query by choosing columns."
        ),
        link(
            "explorer",
            "grid",
            "Data explorer",
            "Inspect column types and indexes."
        ),
        if admin {
            link(
                "agents",
                "agents",
                "Connect a coding agent",
                "Start with a read-only API key.",
            )
        } else {
            link(
                "analytics",
                "analytics",
                "Analytics",
                "Profile columns and missing values.",
            )
        }
    );
    format!(
        r#"<div class="dh dh-home"><div class="dh-stack">{main}</div><div class="dh-stack">{rail}</div></div>"#
    )
}
