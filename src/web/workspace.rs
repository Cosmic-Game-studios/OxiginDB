use crate::{ROW_LIMIT, ROW_PROBE, web_batch};
use oxigindb::{Database, QueryResult, Schema, Statement, Value};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::time::{Duration, Instant};
#[path = "databases.rs"]
mod databases;
#[path = "demo.rs"]
mod demo;
#[path = "designer.rs"]
mod designer;
#[path = "drafts.rs"]
mod drafts;
#[path = "entry.rs"]
mod entry;
#[path = "integrations.rs"]
mod integrations;
#[path = "profile.rs"]
mod profile;
#[path = "stores.rs"]
mod stores;
#[cfg(test)]
#[path = "workspace_tests.rs"]
mod tests;
#[path = "transfer.rs"]
mod transfer;
#[path = "view.rs"]
mod view;
pub use demo::seed;
pub use view::login;
pub const CSS: &str = concat!(
    include_str!("style.css"),
    "\n",
    include_str!("profile.css"),
    "\n",
    include_str!("stores.css"),
    "\n",
    include_str!("editor.css"),
    "\n",
    include_str!("designer.css"),
    "\n",
    include_str!("integrations.css"),
    "\n",
    include_str!("databases.css"),
    "\n",
    include_str!("entry.css"),
    "\n",
    include_str!("workspace.css")
);
pub const JS: &str = include_str!("ui.js");
pub enum Reply {
    Html(String),
    Csv(String),
    Redirect,
}
type Fields = HashMap<String, String>;
fn field<'a>(f: &'a Fields, k: &str) -> &'a str {
    f.get(k).map_or("", String::as_str)
}
const SQL: &str = "sql";
const PAGES: [&str; 11] = [
    SQL,
    "designer",
    "explorer",
    "analytics",
    "documents",
    "keys",
    "vectors",
    "agents",
    "databases",
    "history",
    "import",
];
fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

struct Grid {
    offset: usize,
    sort: Option<(usize, bool)>,
    filter: String,
    view: String,
    inspect: Option<usize>,
}
impl Grid {
    fn new() -> Self {
        Self {
            offset: 0,
            sort: None,
            filter: String::new(),
            view: "grid".into(),
            inspect: None,
        }
    }
}

struct Sheet {
    grid: Grid,
    edited: bool,
    name: String,
    sql: String,
    data: QueryResult,
    plan: Option<QueryResult>,
    elapsed: Duration,
    total: usize,
    total_capped: bool,
    executed: bool,
}
impl Sheet {
    fn new(name: &str, sql: &str) -> Self {
        Self {
            name: name.into(),
            grid: Grid::new(),
            edited: false,
            sql: sql.into(),
            data: QueryResult::default(),
            plan: None,
            elapsed: Duration::ZERO,
            total: 0,
            total_capped: false,
            executed: false,
        }
    }
    fn run(&mut self, db: &Database, admin: bool, mode: &str) -> Result<(), String> {
        self.executed = false;
        self.data = QueryResult::default();
        self.plan = None;
        self.edited = false;
        self.grid = Grid::new();
        self.total = 0;
        self.total_capped = false;
        let (batch, tightened) = web_batch(&self.sql)?;
        if !batch.is_read_only() && !admin {
            return Err("Your Viewer role can only run read-only queries.".into());
        }
        let start = Instant::now();
        let mut data = match mode {
            "explain" => batch.explain(db)?,
            "preview" => batch.preview(db)?,
            "commit" => batch.execute(db)?,
            "run" if batch.is_read_only() => batch.execute(db)?,
            _ => return Err("This batch can modify data. Use Preview to validate with rollback, then Apply changes to commit.".into()),
        };
        self.elapsed = start.elapsed();
        self.total = data.rows.len();
        self.total_capped = tightened && self.total == ROW_PROBE;
        // Keep only a bounded view per tab. Export is always this same result.
        let mut bytes = 0usize;
        data.rows.truncate(ROW_LIMIT);
        data.rows.retain(|row| {
            for v in row {
                bytes = bytes.saturating_add(match v {
                    Value::Text(s) => s.len() + 32,
                    _ => 32,
                });
            }
            bytes <= 2 * 1024 * 1024
        });
        // Avoid keeping a large allocation behind a short, truncated preview.
        if self.total > data.rows.len() {
            data.rows.shrink_to_fit();
        }
        if mode == "run" || mode == "commit" {
            self.plan = batch.explain(db).ok();
        }
        self.data = data;
        self.executed = true;
        Ok(())
    }
}
#[derive(Clone)]
struct Entry {
    sql: String,
    elapsed: Duration,
    ok: bool,
}
pub struct Workspace {
    drafts: drafts::Drafts,
    entry: entry::Form,
    transfer: transfer::Transfer,
    home: databases::Home,
    tools: integrations::Tools,
    designer: designer::Designer,
    db_name: String,
    db_names: Vec<String>,
    initialized: bool,
    page: String,
    tabs: Vec<Sheet>,
    current: usize,
    history: Vec<Entry>,
    issue: Option<String>,
    note: Option<String>,
    table: String,
    collection: String,
    doc_filter: Option<(String, serde_json::Value)>,
    prefix: String,
    dark: bool,
    epoch: u64,
    closed: Option<(String, String)>,
    profile: Option<QueryResult>,
    editor_doc: Option<(String, String)>,
    draft_csv: Option<(String, String)>,
}
impl Workspace {
    pub fn new() -> Self {
        Self {
            drafts: Default::default(),
            entry: Default::default(),
            transfer: Default::default(),
            home: Default::default(),
            designer: Default::default(),
            tools: Default::default(),
            db_name: "Main".into(),
            db_names: vec![],
            initialized: false,
            page: SQL.into(),
            tabs: vec![Sheet::new("Query 1", "SHOW TABLES;")],
            current: 0,
            history: vec![],
            issue: None,
            note: None,
            table: String::new(),
            collection: "profiles".into(),
            doc_filter: None,
            prefix: String::new(),
            dark: false,
            epoch: 0,
            closed: None,
            profile: None,
            editor_doc: None,
            draft_csv: None,
        }
    }
    pub fn catalog(&mut self, active: String, names: Vec<String>) {
        self.db_name = active;
        self.db_names = names;
    }
    pub fn report_error(&mut self, e: String) {
        self.note = None;
        self.issue = Some(e);
    }
    fn select_table(&mut self, name: &str) {
        self.table = name.to_string();
        self.profile = None;
    }
    fn init(&mut self, db: &Database, admin: bool) {
        self.initialized = true;
        let schema = db.schema();
        if let Ok(schema) = &schema
            && !schema.tables.iter().any(|t| t.name == self.table)
        {
            self.select_table(
                schema
                    .tables
                    .iter()
                    .find(|t| !t.name.starts_with("__oxigin_"))
                    .map_or("", |t| t.name.as_str()),
            );
        }
        // Even a failed schema lookup must not trigger execution of restored SQL.
        if self.drafts.restored {
            return;
        }
        if let Ok(schema) = schema {
            let has_columns = |name: &str, required: &[&str]| {
                schema.tables.iter().any(|t| {
                    t.name == name
                        && required
                            .iter()
                            .all(|n| t.columns.iter().any(|c| &c.name == n))
                })
            };
            // Opening a disk-backed database should not run sample joins
            // and aggregates just because two table names match the demo.
            if !db.is_paged()
                && has_columns(
                    "orders",
                    &["id", "status", "amount", "order_date", "customer_id"],
                )
                && has_columns("customers", &["id", "city", "name"])
            {
                self.select_table("orders");
                self.tabs = vec![
                    Sheet::new("Recent orders", demo::DEMO_QUERY),
                    Sheet::new("Daily revenue", demo::REVENUE_QUERY),
                ];
                let _ = self.tabs[1].run(db, false, "run");
            } else if schema.tables.is_empty() {
                if admin && self.page == SQL {
                    self.page = "databases".into();
                }
                self.tabs[0] = Sheet::new(
                    "First table",
                    "CREATE TABLE projects (id INT PRIMARY KEY, name TEXT NOT NULL);\nINSERT INTO projects VALUES (1, 'OxiginDB');\nSELECT * FROM projects;",
                );
                return;
            }
        }
        let requested_page = self.page.clone();
        if let Err(e) = self.run(db, false, "run") {
            self.issue = Some(e);
        }
        self.page = requested_page;
    }
    fn grid(&self) -> &Grid {
        &self.tabs[self.current].grid
    }
    fn grid_mut(&mut self) -> &mut Grid {
        &mut self.tabs[self.current].grid
    }
    fn new_sheet(&mut self, name: &str, sql: &str) -> Result<(), String> {
        if self.tabs.len() >= 12 {
            return Err("Close a tab before adding another one (12 tabs per database).".into());
        }
        drafts::check_size(sql)?;
        if name.len() > drafts::NAME_LIMIT {
            return Err("This table name is too long for a tab. Open it with a SQL query.".into());
        }
        self.tabs.push(Sheet::new(name, sql));
        self.current = self.tabs.len() - 1;
        self.page = SQL.into();
        Ok(())
    }
    fn run(&mut self, db: &Database, admin: bool, mode: &str) -> Result<(), String> {
        self.page = SQL.into();
        let t = &mut self.tabs[self.current];
        let now = Instant::now();
        let result = t.run(db, admin, mode);
        let elapsed = if result.is_ok() {
            t.elapsed
        } else {
            now.elapsed()
        };
        self.history.insert(
            0,
            Entry {
                sql: t.sql.clone(),
                elapsed,
                ok: result.is_ok(),
            },
        );
        self.history.truncate(50);
        if result.is_ok() {
            self.profile = None;
        }
        result
    }
    fn action(&mut self, db: &Database, admin: bool, f: &Fields) -> Result<(), String> {
        let raw_action = field(f, "action");
        let (action, arg) = raw_action.split_once(':').unwrap_or((raw_action, ""));
        let action = match action {
            "auto" if !field(f, "command").trim().is_empty() => "command",
            "auto" => "filter",
            _ => action,
        };
        if matches!(action, "edit_doc" | "put_doc" | "delete_doc")
            && f.get("scope").is_some_and(|s| s != &self.collection)
        {
            return Err("The active collection changed. Reopen the document and try again.".into());
        }
        self.save_editor_input(f)?;
        let param = |name| if arg.is_empty() { field(f, name) } else { arg };
        let num = |name| param(name).parse::<usize>().unwrap_or(0);
        if matches!(
            action,
            "put_doc"
                | "delete_doc"
                | "set_key"
                | "delete_key"
                | "purge"
                | "import"
                | "create_table"
        ) && !admin
        {
            return Err("This action requires an Admin session.".into());
        }
        match action {
            "page" if PAGES.contains(&arg) => {
                self.page = arg.into();
                self.home.section = databases::Section::Overview;
            }
            "create_table" => self.create_table(db, f)?,
            a if a.starts_with("row_") => entry::action(self, db, admin, f)?,
            a if a.starts_with("design_") => designer::action(self, db, f)?,
            a if a.starts_with("vector_") => integrations::action(self, db, admin, f)?,
            "theme" => self.dark = !self.dark,
            "draft" => self.note = Some("Draft kept in this browser session.".into()),
            "command" => {
                let cmd = field(f, "command").trim();
                drafts::check_size(cmd)?;
                let lower = cmd.to_lowercase();
                if PAGES.contains(&lower.as_str()) {
                    self.page = lower;
                } else if lower == "new" {
                    self.new_sheet("Untitled", "")?;
                } else if let Some(table) = db
                    .schema()?
                    .tables
                    .iter()
                    .find(|t| t.name.eq_ignore_ascii_case(cmd))
                {
                    self.new_sheet(
                        &table.name,
                        &format!("SELECT * FROM {} LIMIT 100;", quote(&table.name)),
                    )?;
                    self.select_table(&table.name);
                    self.run(db, false, "run")?;
                } else if matches!(
                    oxigindb::parser::parse(cmd).as_deref(),
                    Ok([Statement::Select(_)
                        | Statement::ShowTables
                        | Statement::Describe(_)
                        | Statement::Explain(_)])
                ) {
                    self.new_sheet("Quick query", cmd)?;
                    self.run(db, false, "run")?;
                } else {
                    return Err(
                        "Type a table name, a workspace page, or a read-only SQL query.".into(),
                    );
                }
            }
            "run" | "preview" | "commit" | "explain" => {
                if !f.contains_key("sql") {
                    return Err("Missing SQL.".into());
                }
                self.run(db, admin, action)?;
            }
            "tab" => {
                let n = num("id");
                if n < self.tabs.len() {
                    self.current = n;
                    self.page = SQL.into();
                }
            }
            "new" => self.new_sheet(&format!("Query {}", self.tabs.len() + 1), "")?,
            "undo_close" => {
                let (name, sql) = self.closed.take().ok_or("No tab to reopen.")?;
                if let Err(e) = self.new_sheet(&name, &sql) {
                    self.closed = Some((name, sql));
                    return Err(e);
                }
                self.note = Some("Tab restored. Run the query to refresh its results.".into());
            }
            "close" => {
                let sheet = &self.tabs[self.current];
                self.closed = Some((sheet.name.clone(), sheet.sql.clone()));
                if self.tabs.len() == 1 {
                    self.tabs[0] = Sheet::new("Query 1", "");
                } else {
                    self.tabs.remove(self.current);
                    self.current = self.current.min(self.tabs.len() - 1);
                }
            }
            "history" => {
                let item = self
                    .history
                    .get(num("id"))
                    .ok_or("Query no longer available.")?
                    .clone();
                self.new_sheet("From history", &item.sql)?;
            }
            "open" => {
                let name = param("name");
                if !db.schema()?.tables.iter().any(|t| t.name == name) {
                    return Err("Unknown table.".into());
                }
                let sql = format!("SELECT * FROM {}\nLIMIT 250;", quote(name));
                if let Some(id) = self.tabs.iter().position(|t| t.sql == sql) {
                    self.current = id;
                } else {
                    self.new_sheet(name, &sql)?;
                }
                self.select_table(name);
                self.run(db, admin, "run")?;
            }
            "table" => {
                self.select_table(field(f, "name"));
                self.page = "explorer".into();
            }
            "profile" => {
                self.page = "analytics".into();
                self.select_table(field(f, "name"));
                self.profile = Some(db.profile(&self.table)?);
            }
            "view" if matches!(param("view"), "grid" | "plan" | "chart") => {
                self.grid_mut().view = param("view").to_owned();
            }
            "sort" => {
                let i = num("i");
                if i < self.tabs[self.current].data.columns.len() {
                    let grid = self.grid_mut();
                    grid.sort = match grid.sort {
                        Some((j, false)) if j == i => Some((i, true)),
                        Some((j, true)) if j == i => None,
                        _ => Some((i, false)),
                    };
                    grid.offset = 0;
                    grid.inspect = None;
                }
            }
            "filter" | "clear" => {
                let grid = self.grid_mut();
                grid.offset = 0;
                grid.inspect = None;
                grid.filter = if action == "clear" {
                    String::new()
                } else {
                    field(f, "filter").to_owned()
                };
            }
            "inspect" => {
                let row = arg.parse::<usize>().map_err(|_| "Invalid row number.")?;
                if row >= self.order().len() {
                    return Err("Row no longer available.".into());
                }
                let grid = self.grid_mut();
                grid.inspect = Some(row);
                grid.offset = row / 25 * 25;
            }
            "dismiss" => self.grid_mut().inspect = None,
            "next" | "back" => {
                let last = self.order().len().saturating_sub(1) / 25 * 25;
                let grid = self.grid_mut();
                grid.offset = if action == "next" {
                    (grid.offset + 25).min(last)
                } else {
                    grid.offset.saturating_sub(25)
                };
                grid.inspect = None;
            }
            "list_keys" => self.prefix = field(f, "prefix").to_owned(),
            "set_key" => {
                let key = field(f, "key");
                let ttl = field(f, "ttl").trim();
                db.kv_set(
                    key,
                    field(f, "value"),
                    if ttl.is_empty() {
                        None
                    } else {
                        Some(
                            ttl.parse()
                                .map_err(|_| "TTL must be a positive number of seconds.")?,
                        )
                    },
                )?;
                self.prefix.clear();
                self.note = Some("Key saved.".into());
            }
            "delete_key" => {
                db.kv_delete(field(f, "key"))?;
                self.note = Some("Key removed.".into());
            }
            "purge" => {
                self.note = Some(format!("{} expired keys removed.", db.kv_purge_expired()?))
            }
            "collection" => {
                let collection = field(f, "collection");
                if collection.is_empty() {
                    return Err("Enter a collection name.".into());
                }
                self.collection = collection.to_owned();
                self.doc_filter = None;
                self.editor_doc = None;
            }
            "doc_filter" => {
                let p = field(f, "path").trim();
                let v = field(f, "value").trim();
                self.doc_filter = (!p.is_empty()).then(|| {
                    (
                        p.into(),
                        serde_json::from_str(v).unwrap_or_else(|_| v.into()),
                    )
                });
            }
            "edit_doc" => {
                let id = field(f, "id");
                let d = db
                    .doc_get(&self.collection, id)?
                    .ok_or("Document not found.")?;
                self.editor_doc = Some((
                    id.into(),
                    serde_json::to_string_pretty(&d.document).unwrap_or_default(),
                ));
            }
            "new_doc" => self.editor_doc = Some((String::new(), "{}".into())),
            "put_doc" => {
                let id = field(f, "id");
                let body = field(f, "body");
                self.editor_doc = Some((id.into(), body.into()));
                let doc = serde_json::from_str(body).map_err(|e| format!("Invalid JSON · {e}"))?;
                db.doc_put(&self.collection, id, &doc)?;
                self.doc_filter = None;
                self.editor_doc = None;
                self.note = Some("Document saved.".into());
            }
            "delete_doc" => {
                db.doc_delete(&self.collection, field(f, "id"))?;
                self.editor_doc = None;
                self.note = Some("Document removed.".into());
            }
            "import" => {
                let name = field(f, "name");
                let csv = field(f, "csv");
                self.draft_csv = Some((name.into(), csv.into()));
                let result = db.import_csv(name, csv)?;
                self.draft_csv = None;
                self.select_table(&name.trim().to_lowercase());
                self.page = "explorer".into();
                self.note = Some(format!("Imported {} rows.", result.affected));
            }
            _ => return Err("Unknown action.".into()),
        }
        Ok(())
    }
    fn order(&self) -> Vec<usize> {
        let q = &self.tabs[self.current].data;
        let needle = self.grid().filter.to_lowercase();
        let mut list: Vec<_> = (0..q.rows.len())
            .filter(|i| {
                needle.is_empty()
                    || q.rows[*i]
                        .iter()
                        .any(|v| v.to_string().to_lowercase().contains(&needle))
            })
            .collect();
        if let Some((col, desc)) = self.grid().sort {
            list.sort_by(|&a, &b| {
                let c = q.rows[a][col].cmp(&q.rows[b][col]);
                if desc { c.reverse() } else { c }
            });
        }
        list
    }
    pub fn handle(
        &mut self,
        db: &Database,
        admin: bool,
        csrf: &str,
        fields: &Fields,
        post: bool,
    ) -> Reply {
        if !self.initialized {
            self.init(db, admin);
        }
        if post {
            self.issue = None;
            self.note = None;
            if let Some(epoch) = fields.get("epoch")
                && epoch.parse::<u64>() != Ok(self.epoch)
            {
                self.issue = Some("This editor changed in another tab. The action was skipped. Check the current SQL before retrying.".into());
                return Reply::Redirect;
            }
            if field(fields, "action") == "export" {
                return Reply::Csv(csv(&self.tabs[self.current].data, &self.order()));
            }
            self.epoch = self.epoch.wrapping_add(1);
            if let Err(e) = self.action(db, admin, fields) {
                self.issue = Some(e);
            }
            return Reply::Redirect;
        }
        if PAGES.contains(&field(fields, "page")) {
            self.page = field(fields, "page").into();
            self.home.section = match (admin, field(fields, "flow")) {
                (true, "table") => databases::Section::Builder,
                (true, "migrate") => databases::Section::Migration,
                _ => databases::Section::Overview,
            };
            self.issue = None;
            self.note = None;
        }
        let html = view::render(self, db, admin, csrf);
        self.tools.reveal = None;
        Reply::Html(html)
    }
}
fn csv(q: &QueryResult, indices: &[usize]) -> String {
    let mut out = String::new();
    let mut line = |cells: Vec<String>| {
        for (i, s) in cells.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            let _ = write!(out, "\"{}\"", s.replace('"', "\"\""));
        }
        out.push_str("\r\n");
    };
    line(q.columns.clone());
    for &i in indices {
        line(
            q.rows[i]
                .iter()
                .map(|v| {
                    if *v == Value::Null {
                        String::new()
                    } else {
                        v.to_string()
                    }
                })
                .collect(),
        );
    }
    out
}
