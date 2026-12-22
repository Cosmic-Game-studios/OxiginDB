//! Database home and bounded no-SQL table builder.
use super::view::{button, form, h, hidden, icon, visible};
use super::{Database, Fields, Schema, Workspace, field, quote};
use std::fmt::Write as _;

#[derive(Default, PartialEq)]
pub(super) enum Section {
    #[default]
    Overview,
    Builder,
    Created,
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
        if value.trim().is_empty() {
            return Err(format!(
                "Name column {i} or uncheck Required to leave it out."
            ));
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
        self.home.section = Section::Created;
        self.select_table(&name);
        self.note = Some(format!("Created {name}. You can now add your first row."));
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
                r#"<details{open}><summary>Add more columns</summary>
                <p>Leave unused names blank. Use the SQL editor for more than five columns.</p>"#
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
        <input aria-label="Column {i} name" name="{key}" value="{}" maxlength="48" placeholder="Column {i}" autocomplete="off" spellcheck="false">
        <select aria-label="Column {i} data type" name="type{i}">{}</select>
        <label class="dh-check"><input type="checkbox" aria-label="Required for column {i}" name="required{i}"{checked}>Required</label></div>"#,
            value(&key, if i == 1 { "name" } else { "" }),
            types(&format!("type{i}"), false)
        );
    }
    format!(
        r#"<section class="panel dh-card dh-build">
        <div class="dh-heading">{}<h2>{}</h2></div>
        <p class="dh-intro">Use the starter columns or customize them.</p>
        {}{}
        <label>Table name<input required maxlength="48" name="table_name" value="{}" placeholder="projects" aria-describedby="dh-naming" autocomplete="off" spellcheck="false"></label>
        <small id="dh-naming">Start with a letter. Use A–Z, digits and underscores. Names are saved in lowercase.</small>
        <fieldset><legend>Columns</legend>
        <div aria-hidden="true" class="dh-col dh-labels"><span>Column name</span><span>Data type</span><span>Rule</span></div>
        <div class="dh-col dh-key">
        <input aria-label="Primary key name" required maxlength="48" name="pk_name" value="{}" autocomplete="off" spellcheck="false">
        <select aria-label="Primary key data type" name="pk_type">{}</select>
        <span>{} Primary key</span></div>
        {rows}</details></fieldset>
        <div class="dh-tip">{}<p>Give each row a unique key, such as <code>1</code> or <code>2</code>. Check <strong>Required</strong> to prevent missing values.</p></div>
        <div class="dh-actions">{}<button class="btn primary">{} Create table</button></div></form></section>"#,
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
        icon("keys"),
        if empty {
            ""
        } else {
            r#"<a class="btn" href="/?page=databases">Cancel</a>"#
        },
        icon("plus")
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
        <div class="dh-list">{items}</div>
        <p class="dh-switch-note">Switch back in this session to restore recent SQL tabs. Switching clears results and query history.</p>
        <button class="btn dh-wide" popovertarget="db-new">{} New database</button>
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

fn schema_list(schema: &Schema, token: &str, admin: bool, created: Option<&str>) -> String {
    let mut html = String::from(
        r#"<section class="panel dh-card"><div class="dh-heading"><h2>Tables</h2><a href="/?page=explorer">Data explorer →</a></div>"#,
    );
    // Keep a newly created table in reach even beyond the eight-table preview.
    let first = created.and_then(|name| visible(schema).find(|t| t.name == name));
    let rest = visible(schema).filter(|t| Some(t.name.as_str()) != created);
    for table in first.into_iter().chain(rest).take(8) {
        let next = if admin && table.rows == 0 {
            button(
                token,
                "row_new",
                &[("name", &table.name)],
                if Some(table.name.as_str()) == created {
                    "btn primary"
                } else {
                    "btn"
                },
                "plus",
                &format!("Add first row to {}", table.name),
                "Add first row",
            )
        } else {
            button(
                token,
                "open",
                &[("name", &table.name)],
                "btn",
                "",
                &format!("Query {}", table.name),
                "Query",
            )
        };
        let _ = write!(
            html,
            r#"<div class="dh-db dh-table">{}<div><strong>{}</strong><small>{} · {}</small></div><div class="dh-actions">{}{next}</div></div>"#,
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
    let compact = if admin && count == 0 { " dh-empty" } else { "" };
    let stats = format!(
        r#"<section class="panel dh-active{compact}">
        <div class="dh-heading"><span class="dh-mark">{}</span><div><small class="dh-status"><i></i> Connected</small>
        <h2>{name}</h2><small>{}</small></div></div>
        <dl><div><dt>Tables</dt><dd>{count}</dd></div><div><dt>Rows</dt><dd>{rows}</dd></div><div><dt>File size</dt><dd>{}</dd></div></dl></section>"#,
        icon("database"),
        crate::catalog::storage_label(db),
        size(schema.bytes)
    );
    let mut main = stats;
    let mut rail = String::new();
    let building = admin && (count == 0 || ws.home.section == Section::Builder);
    let created = (admin && ws.home.section == Section::Created).then_some(ws.table.as_str());
    if building {
        main.push_str(&builder(ws, count == 0, token));
    }
    if created.is_some() && count > 0 {
        main.push_str(&schema_list(schema, token, admin, created));
    }
    if admin {
        let flow = ws.transfer.label();
        if !building || count == 0 {
            main.push_str(r#"<div class="dh-actions dh-start">"#);
            if count == 0 {
                main.push_str("<strong>Already have data?</strong>");
            } else {
                let class = if created.is_some() {
                    "btn"
                } else {
                    "btn primary"
                };
                let _ = write!(
                    main,
                    r#"<a class="{class}" href="/?page=databases&amp;flow=table">{} Create table</a>"#,
                    icon("plus")
                );
            }
            let _ = write!(
                main,
                r#"<a class="btn" href="/?page=import">{} Import CSV</a>
                <a class="btn" href="/?page=databases&amp;flow=migrate">{} {flow}</a></div>"#,
                icon("import"),
                icon("transfer")
            );
        }
        rail.push_str(&databases(ws, token));
    } else {
        main.push_str("<p>Only administrators can manage databases.</p>");
    }
    if count > 0 && !building && created.is_none() {
        main.push_str(&schema_list(schema, token, admin, None))
    }
    if count > 0 && !building {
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
    }
    format!(
        r#"<div class="dh dh-home"><div class="dh-stack">{main}</div><div class="dh-stack">{rail}</div></div>"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn starter() -> Fields {
        Fields::from([
            ("table_name".into(), "Projects".into()),
            ("pk_name".into(), "id".into()),
            ("pk_type".into(), "INTEGER".into()),
            ("column1".into(), "name".into()),
            ("type1".into(), "TEXT".into()),
        ])
    }

    #[test]
    fn empty_database_has_one_import_and_keeps_an_invalid_extra_column_open() {
        let db = Database::memory();
        let mut ws = Workspace::new();
        let schema = db.schema().unwrap();
        let page = render(&ws, &db, &schema, true, "");
        assert_eq!(page.matches("Import CSV").count(), 1);
        assert!(page.contains("Create your first table") && page.contains("Migrate database"));
        let mut fields = starter();
        fields.insert("required3".into(), "on".into());
        let error = ws.create_table(&db, &fields).unwrap_err();
        assert!(error.contains("uncheck Required"));
        let page = render(&ws, &db, &schema, true, "");
        assert!(page.contains("<details open>") && page.contains(r#"name="required3" checked"#));
        assert!(page.contains(r#"value="Projects""#));
        assert!(db.schema().unwrap().tables.is_empty());
    }

    #[test]
    fn new_table_is_first_even_beyond_preview_and_only_admin_gets_row_form() {
        let db = Database::memory();
        let mut ws = Workspace::new();
        for i in 0..10 {
            db.execute(&format!("CREATE TABLE a{i} (id INT)")).unwrap();
        }
        ws.create_table(&db, &starter()).unwrap();
        let schema = db.schema().unwrap();
        let html = render(&ws, &db, &schema, true, "csrf-marker");
        let first = html
            .split_once("dh-table")
            .unwrap()
            .1
            .split("dh-table")
            .next()
            .unwrap();
        let row_form = format!(
            "{}{}",
            form("csrf-marker", "row_new"),
            hidden("name", "projects")
        );
        assert!(first.contains(&row_form));
        assert!(first.contains("Add first row to projects"));
        assert_eq!(html.matches("dh-table").count(), 8);
        assert!(!render(&ws, &db, &schema, false, "").contains("row_new"));
        let open = Fields::from([
            ("action".into(), "row_new".into()),
            ("name".into(), "projects".into()),
        ]);
        ws.action(&db, true, &open).unwrap();
        assert_eq!(ws.page, "explorer");
        let editor = super::super::entry::render(&ws, true, "").unwrap();
        assert!(editor.contains("projects") && editor.contains(r#"name="v1""#));
        db.execute("INSERT INTO projects VALUES (1,'Site')")
            .unwrap();
        let html = render(&ws, &db, &db.schema().unwrap(), true, "");
        assert!(html.contains("Query projects") && !html.contains("Add first row to projects"));
    }
}
