//! Session-local Add row workflow. Only the server keeps the schema and the
//! typed row that the user reviewed. The save form never resubmits cell data.
use super::view::{button, form, h, hidden, icon, visible};
use super::{Database, Fields, Workspace, field, quote};
use crate::{matches_secret, secret};
use oxigindb::{Column, DataType, TableInfo, Value};
use std::fmt::Write as _;

// One field per column plus an optional empty-text checkbox. Stay below the
// Web form's 512-field limit and bound the size of a draft in each session.
const MAX_COLUMNS: usize = 240;
const MAX_BYTES: usize = 128 * 1024;
const STALE: &str = "This row form has changed. Check the current values before continuing.";

#[derive(Default)]
pub(super) struct Form(Option<Draft>);

struct Draft {
    database: String,
    table: TableInfo,
    ticket: String,
    cells: Vec<Cell>,
    invalid: Option<usize>,
    reviewed: Option<Vec<Value>>,
}

#[derive(Default, Clone)]
struct Cell {
    input: String,
    empty_text: bool,
}

impl Cell {
    fn parse(&self, col: &Column) -> Result<Value, &'static str> {
        if self.empty_text {
            return if self.input.is_empty() && col.ty == DataType::Text {
                Ok(Value::Text(String::new()))
            } else {
                Err("Clear the text or uncheck “Save empty text”.")
            };
        }
        let raw = self.input.as_str();
        let trimmed = raw.trim();
        if raw.is_empty() || (col.ty != DataType::Text && trimmed.is_empty()) {
            return if col.nullable && !col.primary {
                Ok(Value::Null)
            } else {
                Err("This column needs a value.")
            };
        }
        match col.ty {
            DataType::Text => Ok(Value::Text(raw.into())),
            DataType::Bool => match trimmed {
                "true" => Ok(Value::Bool(true)),
                "false" => Ok(Value::Bool(false)),
                _ => Err("Choose True or False."),
            },
            DataType::Int => trimmed
                .parse()
                .map(Value::Int)
                .map_err(|_| "Enter a whole number in the signed 64-bit range."),
            DataType::Real => trimmed
                .parse::<f64>()
                .ok()
                .filter(|n| n.is_finite())
                .map(|n| Value::Real(n.into()))
                .ok_or("Enter a finite number with a decimal point if needed, such as 12.5."),
        }
    }
}

fn table(db: &Database, name: &str) -> Result<TableInfo, String> {
    let schema = db.schema()?;
    visible(&schema)
        .find(|t| t.name == name)
        .cloned()
        .ok_or_else(|| "This table is unavailable. Cancel and select a user table.".into())
}

impl Form {
    pub(super) fn pending(&self, database: &str) -> Option<String> {
        let d = self.0.as_ref()?;
        (d.database == database
            && (d.reviewed.is_some()
                || d.cells.iter().any(|c| !c.input.is_empty() || c.empty_text)))
        .then(|| d.table.name.clone())
    }
}

pub(super) fn action(
    ws: &mut Workspace,
    db: &Database,
    admin: bool,
    f: &Fields,
) -> Result<(), String> {
    if !admin {
        return Err("Adding a row requires an Admin session.".into());
    }
    ws.page = "explorer".into();
    let action = field(f, "action");
    if action == "row_new" {
        // A second tab may still have the original Add row button. Never
        // replace a submitted draft without an explicit cancellation.
        if let Some(name) = ws.entry.pending(&ws.db_name) {
            ws.select_table(&name);
            return Err(
                "You have a row in progress. Finish or cancel it before starting another.".into(),
            );
        }
        let table = table(db, field(f, "name"))?;
        if table.columns.is_empty()
            || table.columns.len() > MAX_COLUMNS
            || table.name.len()
                + table.columns.iter().map(|c| c.name.len()).sum::<usize>()
                + table
                    .indexes
                    .iter()
                    .map(|(index, col, _)| index.len() + col.len())
                    .sum::<usize>()
                > MAX_BYTES
        {
            return Err(format!(
                "Use the SQL editor for unusually large schemas. Add row supports up to {MAX_COLUMNS} columns."
            ));
        }
        let cells = vec![Cell::default(); table.columns.len()];
        let ticket = secret()?;
        ws.select_table(&table.name);
        ws.entry.0 = Some(Draft {
            database: ws.db_name.clone(),
            table,
            cells,
            ticket,
            invalid: None,
            reviewed: None,
        });
        return Ok(());
    }

    let draft = ws.entry.0.as_mut().ok_or(STALE)?;
    if draft.database != ws.db_name
        || draft.table.name != ws.table
        || !matches_secret(&draft.ticket, field(f, "ticket"))
    {
        return Err(STALE.into());
    }
    draft.ticket = secret()?;
    match action {
        "row_cancel" => ws.entry.0 = None,
        "row_edit" => draft.reviewed = None,
        "row_review" if draft.reviewed.is_none() => draft.review(db, f)?,
        "row_save" if draft.reviewed.is_some() => {
            if field(f, "confirm") != "insert"
                || f.keys()
                    .any(|k| !matches!(k.as_str(), "action" | "csrf" | "ticket" | "confirm"))
            {
                return Err("Use Insert row to confirm the reviewed values.".into());
            }
            draft.save(db)?;
            ws.entry.0 = None;
            ws.profile = None;
            ws.note = Some(format!("Added one row to {}.", ws.table));
        }
        _ => return Err(STALE.into()),
    }
    Ok(())
}

impl Draft {
    fn check(&self, db: &Database) -> Result<(), String> {
        let live = table(db, &self.table.name)?;
        if live.columns != self.table.columns || live.indexes != self.table.indexes {
            return Err(
                "The table definition changed. Copy any values you need, cancel and start again."
                    .into(),
            );
        }
        Ok(())
    }

    fn review(&mut self, db: &Database, f: &Fields) -> Result<(), String> {
        let mut bytes = 0;
        let mut cells = Vec::with_capacity(self.cells.len());
        for i in 0..self.cells.len() {
            let input = f
                .get(&format!("v{i}"))
                .ok_or("Missing field. Please fill out the entire row form.")?
                .replace("\r\n", "\n");
            // Count UTF-8 bytes as stored, without the browser's extra CR.
            bytes += input.len();
            if bytes > MAX_BYTES {
                return Err("This row exceeds 128 KiB. Go back to copy the original input or use the SQL editor.".into());
            }
            cells.push(Cell {
                input,
                empty_text: f.contains_key(&format!("empty{i}")),
            });
        }
        self.cells = cells;
        self.invalid = None;
        self.check(db)?;
        let mut values = Vec::with_capacity(self.cells.len());
        for (i, (cell, col)) in self.cells.iter().zip(&self.table.columns).enumerate() {
            match cell.parse(col) {
                Ok(value) => values.push(value),
                Err(message) => {
                    self.invalid = Some(i);
                    return Err(format!("{} · {message}", col.name));
                }
            }
        }
        self.reviewed = Some(values);
        Ok(())
    }

    fn save(&mut self, db: &Database) -> Result<(), String> {
        // Consume approval even if validation or a unique constraint fails.
        // On error the original cells stay editable for a fresh review.
        let values = self.reviewed.take().ok_or(STALE)?;
        self.check(db)?;
        let columns = self
            .table
            .columns
            .iter()
            .map(|c| quote(&c.name))
            .collect::<Vec<_>>()
            .join(", ");
        let params = vec!["?"; values.len()].join(", ");
        let sql = format!(
            "INSERT INTO {} ({columns}) VALUES ({params})",
            quote(&self.table.name)
        );
        db.prepare(&sql)?.execute(db, &values)?;
        Ok(())
    }
}

fn editor(i: usize, col: &Column, cell: &Cell, invalid: bool) -> String {
    let bad = if invalid {
        r#" aria-invalid="true""#
    } else {
        ""
    };
    let attrs = format!(r#"id="row-v{i}" name="v{i}" autocomplete="off"{bad}"#);
    let value = h(&cell.input);
    match col.ty {
        DataType::Text => {
            let checked = if cell.empty_text { " checked" } else { "" };
            // HTML discards the first line feed immediately after <textarea>.
            format!(
                r#"<textarea {attrs} rows="2" placeholder="Enter text" spellcheck="false">
{value}</textarea><label class="entry-empty"><input type="checkbox" name="empty{i}"{checked}>Save empty text</label>"#
            )
        }
        DataType::Bool => {
            let yes = if cell.input == "true" {
                " selected"
            } else {
                ""
            };
            let no = if cell.input == "false" {
                " selected"
            } else {
                ""
            };
            let blank = if col.nullable {
                "No value (NULL)"
            } else {
                "Choose a value"
            };
            format!(
                r#"<select {attrs}><option value="">{blank}</option><option value="true"{yes}>True</option><option value="false"{no}>False</option></select>"#
            )
        }
        DataType::Int | DataType::Real => {
            let hint = if col.ty == DataType::Int {
                "Whole number"
            } else {
                "Number, e.g. 12.5"
            };
            format!(
                r#"<input {attrs} type="text" inputmode="decimal" placeholder="{hint}" value="{value}">"#
            )
        }
    }
}

fn display(value: &Value) -> String {
    match value {
        Value::Null => r#"<span class="entry-blank">NULL</span>"#.into(),
        Value::Text(s) if s.is_empty() => r#"<span class="entry-blank">Empty text</span>"#.into(),
        Value::Text(s) => format!(r#"<span class="entry-text">“{}”</span>"#, h(s)),
        _ => h(&value.to_string()),
    }
}

pub(super) fn render(ws: &Workspace, admin: bool, token: &str) -> Option<String> {
    let draft = ws.entry.0.as_ref()?;
    if !admin || draft.database != ws.db_name || draft.table.name != ws.table {
        return None;
    }
    let table = &draft.table;
    let reviewing = draft.reviewed.is_some();
    let (title, first, second, help) = if reviewing {
        (
            "Review row",
            "",
            r#" aria-current="step""#,
            "Check each value. Insert row will add this record to the selected table.",
        )
    } else {
        (
            "Add a row",
            r#" aria-current="step""#,
            "",
            "Fill in the required columns. Leave optional fields blank for NULL. You can review before saving.",
        )
    };
    let mut html = format!(
        r#"<section class="entry panel" aria-labelledby="entry-title">
        <div class="entry-head">
          <div class="entry-path">{}<span>{}</span>{}<strong>{}</strong></div>
          <div class="entry-title"><h2 id="entry-title">{title}</h2>
          <ol aria-label="Add row steps"><li{first}><span>1</span>Values</li><li{second}><span>2</span>Review</li></ol></div>
          <p>{help}</p>
        </div>"#,
        icon("grid"),
        h(&ws.db_name),
        icon("next"),
        h(&table.name)
    );
    let ticket = hidden("ticket", &draft.ticket);
    if !reviewing {
        let _ = write!(
            html,
            r#"<form id="row-values" method="post" action="/">{token}{ticket}{}"#,
            hidden("action", "row_review")
        );
    }
    for (i, col) in table.columns.iter().enumerate() {
        let name = h(&col.name);
        let kind = if col.primary {
            "Primary key · Required"
        } else if col.nullable {
            "Optional"
        } else {
            "Required"
        };
        let (label, control) = if let Some(values) = &draft.reviewed {
            (
                format!("<strong>{name}</strong>"),
                format!(r#"<div class="entry-value">{}</div>"#, display(&values[i])),
            )
        } else {
            (
                format!(r#"<label for="row-v{i}">{name}</label>"#),
                editor(i, col, &draft.cells[i], draft.invalid == Some(i)),
            )
        };
        let key = if col.primary {
            icon("keys")
        } else {
            String::new()
        };
        let _ = write!(
            html,
            r#"<div class="entry-field"><div class="entry-label">{label}
            <small><code>{}</code>{key}{kind}</small></div><div class="entry-control">{control}</div></div>"#,
            col.ty
        );
    }
    let ticket_arg = [("ticket", draft.ticket.as_str())];
    let cancel = button(
        token,
        "row_cancel",
        &ticket_arg,
        "btn",
        "",
        "Cancel adding row",
        "Cancel",
    );
    if reviewing {
        let edit = button(
            token,
            "row_edit",
            &ticket_arg,
            "btn",
            "back",
            "Edit row values",
            "Edit",
        );
        let _ = write!(
            html,
            r#"<div class="entry-actions">{cancel}<div class="fill"></div>{edit}
            {}{ticket}<button class="btn primary" name="confirm" value="insert">{} Insert row</button></form></div>"#,
            form(token, "row_save"),
            icon("check")
        );
    } else {
        // Keep Cancel in a separate form from the editable values.
        let _ = write!(
            html,
            r#"</form><div class="entry-actions">{cancel}<div class="fill"></div>
           <button class="btn primary" form="row-values">Review row {}</button></div>"#,
            icon("next")
        );
    }
    html.push_str("</section>");
    Some(html)
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxigindb::Value::*;

    fn fields(ws: &Workspace, verb: &str, args: &[(&str, &str)]) -> Fields {
        let mut f = Fields::from([("action".into(), verb.into())]);
        if let Some(d) = &ws.entry.0 {
            f.insert("ticket".into(), d.ticket.clone());
        }
        f.extend(args.iter().map(|(k, v)| (k.to_string(), v.to_string())));
        f
    }
    fn post(
        ws: &mut Workspace,
        db: &Database,
        verb: &str,
        args: &[(&str, &str)],
    ) -> Result<(), String> {
        let f = fields(ws, verb, args);
        ws.action(db, true, &f)
    }

    #[test]
    fn switch_offers_to_finish_a_pending_row_before_discarding_it() {
        let db = Database::memory();
        db.execute("CREATE TABLE notes(body TEXT)").unwrap();
        let mut ws = Workspace::new();
        post(&mut ws, &db, "row_new", &[("name", "notes")]).unwrap();
        post(&mut ws, &db, "row_review", &[("v0", "remember me")]).unwrap();
        ws.select_table("elsewhere");
        ws.page = "databases".into();
        assert!(ws.before_switch(&Fields::new()).is_err());
        assert_eq!(ws.table, "notes");
        assert_eq!(ws.page, "explorer");
        assert!(render(&ws, true, "").unwrap().contains("remember me"));
        post(&mut ws, &db, "row_cancel", &[]).unwrap();
        assert!(ws.before_switch(&Fields::new()).is_ok());
        assert!(db.execute("SELECT * FROM notes").unwrap().rows.is_empty());
    }

    #[test]
    fn row_limit_counts_normalized_utf8_across_columns() {
        let db = Database::memory();
        db.execute("CREATE TABLE notes(body TEXT, tag TEXT)")
            .unwrap();
        let mut ws = Workspace::new();
        post(&mut ws, &db, "row_new", &[("name", "notes")]).unwrap();
        // Each group is five UTF-8 bytes after form decoding and four when stored.
        let body = "界\r\n".repeat(MAX_BYTES / 4);
        let over = [("v0", body.as_str()), ("v1", "x")];
        let error = post(&mut ws, &db, "row_review", &over).unwrap_err();
        assert!(error.contains("128 KiB"));
        let exact = [("v0", body.as_str()), ("v1", "")];
        post(&mut ws, &db, "row_review", &exact).unwrap();
        post(&mut ws, &db, "row_save", &[("confirm", "insert")]).unwrap();
        let row = db.execute("SELECT * FROM notes").unwrap();
        assert_eq!(
            row.rows,
            vec![vec![Text("界\n".repeat(MAX_BYTES / 4)), Null]]
        );
    }

    #[test]
    fn typed_review_is_server_side_and_can_only_be_saved_once() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::create_paged(dir.path().join("entry.oxdb"), 4 * 1024 * 1024).unwrap();
        let mut ws = Workspace::new();
        db.execute(r#"CREATE TABLE "A""<x>"(id INT PRIMARY KEY, "select" TEXT NOT NULL, n REAL, ok BOOL, other TEXT, note TEXT)"#).unwrap();
        post(&mut ws, &db, "row_new", &[("name", "A\"<x>")]).unwrap();
        let html = render(&ws, true, "").unwrap();
        assert!(html.contains("A&quot;&lt;x&gt;") && html.contains("row_review"));
        assert!(render(&ws, false, "").is_none());
        let text = "\n</textarea><script>alert()</script>'; DELETE FROM t;--";
        post(
            &mut ws,
            &db,
            "row_review",
            &[
                ("v0", "-22"),
                ("v1", text),
                ("v2", "1.75"),
                ("v3", "false"),
                ("v4", ""),
                ("v5", ""),
                ("empty5", "on"),
            ],
        )
        .unwrap();
        let html = render(&ws, true, "").unwrap();
        assert!(!html.contains("<script>") && html.contains("&lt;script&gt;"));
        assert!(html.contains("Insert row") && !html.contains("name=\"v0\""));
        let confirm = [("confirm", "insert")];
        assert!(post(&mut ws, &db, "row_save", &[]).is_err());
        assert!(
            post(
                &mut ws,
                &db,
                "row_save",
                &[("confirm", "insert"), ("v0", "7")]
            )
            .is_err()
        );
        let save = fields(&ws, "row_save", &confirm);
        assert!(ws.action(&db, false, &save).is_err());
        assert_eq!(db.schema().unwrap().tables[0].rows, 0);
        ws.action(&db, true, &save).unwrap();
        assert!(ws.action(&db, true, &save).is_err());
        assert!(ws.entry.0.is_none());
        assert_eq!(
            db.execute(r#"SELECT * FROM "A""<x>""#).unwrap().rows,
            vec![vec![
                Int(-22),
                Text(text.into()),
                Real(1.75.into()),
                Bool(false),
                Null,
                Text(String::new())
            ]]
        );
    }

    #[test]
    fn input_errors_and_conflicts_keep_the_draft_and_allow_cancel() {
        let db = Database::memory();
        db.execute("CREATE TABLE t(id INT PRIMARY KEY, n REAL, ok BOOL, note TEXT); INSERT INTO t(id) VALUES(3)").unwrap();
        let mut ws = Workspace::new();
        post(&mut ws, &db, "row_new", &[("name", "t")]).unwrap();
        for (id, n, ok) in [
            ("", "1", "true"),
            ("9223372036854775808", "1", "true"),
            ("3", "NaN", "true"),
            ("3", "1e999", "true"),
            ("3", "1", "maybe"),
        ] {
            assert!(
                post(
                    &mut ws,
                    &db,
                    "row_review",
                    &[("v0", id), ("v1", n), ("v2", ok), ("v3", "<keep>")]
                )
                .is_err()
            );
            let html = render(&ws, true, "").unwrap();
            assert!(html.contains("aria-invalid") && html.contains("&lt;keep&gt;"));
        }
        let args = [("v0", "3"), ("v1", "0"), ("v2", "true"), ("v3", "<keep>")];
        post(&mut ws, &db, "row_review", &args).unwrap();
        assert!(post(&mut ws, &db, "row_new", &[("name", "t")]).is_err());
        assert!(render(&ws, true, "").unwrap().contains("&lt;keep&gt;"));
        let stale = fields(&ws, "row_save", &[("confirm", "insert")]);
        post(&mut ws, &db, "row_edit", &[]).unwrap();
        post(&mut ws, &db, "row_review", &args).unwrap();
        assert!(ws.action(&db, true, &stale).is_err());
        assert!(post(&mut ws, &db, "row_save", &[("confirm", "insert")]).is_err());
        let html = render(&ws, true, "").unwrap();
        assert!(html.contains("row_review") && html.contains("&lt;keep&gt;"));
        post(&mut ws, &db, "row_cancel", &[]).unwrap();
        assert!(render(&ws, true, "").is_none());
        assert_eq!(db.schema().unwrap().tables[0].rows, 1);
    }

    #[test]
    fn refuses_hidden_targets_and_changed_definitions() {
        let db = Database::memory();
        db.execute("CREATE TABLE t(a INT); CREATE TABLE __oxigin_test(a INT)")
            .unwrap();
        let mut ws = Workspace::new();
        for name in ["__oxigin_test", "t; DROP TABLE t"] {
            assert!(post(&mut ws, &db, "row_new", &[("name", name)]).is_err());
        }
        let start = fields(&ws, "row_new", &[("name", "t")]);
        assert!(ws.action(&db, false, &start).is_err());
        ws.action(&db, true, &start).unwrap();
        post(&mut ws, &db, "row_review", &[("v0", "17")]).unwrap();
        db.execute("DROP TABLE t; CREATE TABLE t(a REAL)").unwrap();
        assert!(post(&mut ws, &db, "row_save", &[("confirm", "insert")]).is_err());
        assert!(db.execute("SELECT * FROM t").unwrap().rows.is_empty());
        assert!(render(&ws, true, "").unwrap().contains(r#"value="17""#));
        post(&mut ws, &db, "row_cancel", &[]).unwrap();
        post(&mut ws, &db, "row_new", &[("name", "t")]).unwrap();
        db.execute("CREATE UNIQUE INDEX ux ON t(a)").unwrap();
        assert!(post(&mut ws, &db, "row_review", &[("v0", "1")]).is_err());
        post(&mut ws, &db, "row_cancel", &[]).unwrap();
        post(&mut ws, &db, "row_new", &[("name", "t")]).unwrap();
        db.execute("DROP TABLE t").unwrap();
        assert!(post(&mut ws, &db, "row_review", &[("v0", "1")]).is_err());
        post(&mut ws, &db, "row_cancel", &[]).unwrap();
    }
}
