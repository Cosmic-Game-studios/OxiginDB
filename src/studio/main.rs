#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
#![allow(non_snake_case)]
mod builder;
mod chart;
mod complete;
mod editor;
mod grid;
mod guide;
mod highlight;
mod migrate;
mod palette;
mod results;
mod sidebar;
mod storage;
mod style;
#[cfg(test)]
mod tests;
mod trash;
mod workspace;
use eframe::egui::*;
use oxigindb::{Database, QueryResult, RELEASE, Schema, SqlBatch, Statement, Value};
use rfd::{FileDialog, MessageButtons, MessageDialog, MessageDialogResult, MessageLevel};
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};
use storage::Storage;
use style::*;

const ORDERS: &str = include_str!("../../examples/bestellungen.sql");
const REVENUE: &str = include_str!("../../examples/umsatz.sql");
const SAMPLE: &str = include_str!("../../examples/atelier.sql");
const TEMPLATE_DE: &str = "CREATE TABLE projekte (\n    id INTEGER PRIMARY KEY,\n    name TEXT NOT NULL\n);\nINSERT INTO projekte VALUES (1, 'OxiginDB');\nSELECT * FROM projekte;";

const TEMPLATE: &str = "CREATE TABLE projects (\n    id INTEGER PRIMARY KEY,\n    name TEXT NOT NULL\n);\nINSERT INTO projects VALUES (1, 'OxiginDB');\nSELECT * FROM projects;";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Lang {
    En,
    De,
}
impl Lang {
    fn initial() -> Self {
        match std::env::var("OXIGIN_LANG") {
            Ok(code) if code.eq_ignore_ascii_case("de") => Self::De,
            _ => Self::En,
        }
    }

    fn text<'a>(self, en: &'a str, de: &'a str) -> &'a str {
        match self {
            Self::En => en,
            Self::De => de,
        }
    }

    fn rows(self, n: usize) -> String {
        let noun = if n == 1 {
            self.text("row", "Zeile")
        } else {
            self.text("rows", "Zeilen")
        };
        format!("{n} {noun}")
    }

    fn number(self, value: String) -> String {
        if self == Self::De {
            value.replace('.', ",")
        } else {
            value
        }
    }
}

fn window_title() -> String {
    format!("OxiginDB Studio  {RELEASE}")
}

fn main() {
    #[cfg(all(feature = "updates", windows, target_arch = "x86_64", not(test)))]
    oxigindb::updates::start();
    let size = [1320., 850.];
    #[cfg(feature = "screenshot")]
    let size = if std::env::var("OXIGIN_VIEW")
        .is_ok_and(|view| view == "small" || view.starts_with("small-"))
    {
        [880., 590.]
    } else {
        size
    };
    let options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_title(window_title())
            .with_inner_size(size)
            .with_min_inner_size([880., 590.])
            .with_icon(app_icon()),
        ..Default::default()
    };
    if let Err(e) = eframe::run_native(
        "OxiginDB Studio",
        options,
        Box::new(|cc| {
            configure(&cc.egui_ctx);
            Ok(Box::new(Studio::new()))
        }),
    ) {
        show_err(&e.to_string());
    }
}

fn show_err(e: &str) {
    MessageDialog::new()
        .set_title(window_title())
        .set_description(e)
        .set_level(MessageLevel::Error)
        .show();
}
fn confirm(title: &str, body: &str) -> bool {
    MessageDialog::new()
        .set_title(title)
        .set_description(body)
        .set_level(MessageLevel::Warning)
        .set_buttons(MessageButtons::YesNo)
        .show()
        == MessageDialogResult::Yes
}
fn duration(t: Duration) -> String {
    match t.as_micros() {
        0 => "< 1 µs".into(),
        n @ 1..1000 => format!("{n} µs"),
        1000..1_000_000 => format!("{:.2} ms", t.as_secs_f64() * 1000.),
        _ => format!("{:.2} s", t.as_secs_f64()),
    }
}
fn ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}
fn sample_path() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_owned))
        .unwrap_or_default()
        .join("Daten")
        .join("Atelier.oxdb")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Table,
    Chart,
    Plan,
    History,
}

struct Tab {
    id: usize,
    title: String,
    translated_title: Option<(&'static str, &'static str)>,
    text: String,
    dirty: bool,
    preview: bool,
    selection: Option<String>,
    result: Option<Result<QueryResult, String>>,
    plan: Option<QueryResult>,
    elapsed: Duration,
    view: View,
    order: Vec<usize>,
    grid: grid::Selection,
    sort: Option<(usize, bool)>,
    filter: String,
    searching: bool,
    axes: Option<(usize, usize)>,
    execution: usize,
    last_sql: String,
    completion: complete::Completion,
}
impl Tab {
    fn runnable(&self) -> &str {
        // Even a whitespace-only selection must never run the whole script.
        self.selection.as_deref().unwrap_or(&self.text).trim()
    }

    fn save_to(&mut self, path: &Path, lang: Lang) -> Result<(), String> {
        save_text(path, "sql", &self.text, lang)?;
        self.dirty = false;
        Ok(())
    }

    fn new(id: usize, title: &str, text: &str) -> Self {
        Self {
            id,
            title: title.into(),
            translated_title: None,
            text: text.trim_end().into(),
            dirty: false,
            preview: false,
            selection: None,
            result: None,
            plan: None,
            elapsed: Duration::ZERO,
            view: View::Table,
            order: vec![],
            grid: Default::default(),
            sort: None,
            filter: String::new(),
            searching: false,
            axes: None,
            execution: 0,
            last_sql: String::new(),
            completion: Default::default(),
        }
    }
    fn receive(&mut self, done: Finished) {
        self.preview = done.preview;
        self.last_sql = done.sql;
        self.elapsed = done.elapsed;
        self.order = (0..done.result.as_ref().map_or(0, |r| r.rows.len())).collect();
        self.plan = done.plan;
        self.result = Some(done.result);
        self.view = View::Table;
        self.sort = None;
        self.grid = Default::default();
        self.axes = None;
        self.searching = false;
        self.filter.clear();
        self.execution += 1;
    }
}

struct Log {
    sql: String,
    elapsed: Duration,
    ok: bool,
}
struct Finished {
    preview: bool,
    sql: String,
    elapsed: Duration,
    result: Result<QueryResult, String>,
    plan: Option<QueryResult>,
}
impl Finished {
    fn run(db: &Database, sql: String) -> Self {
        let now = Instant::now();
        let batch = SqlBatch::parse(&sql);
        Self::execute(db, sql, batch, now.elapsed(), false)
    }

    fn execute(
        db: &Database,
        sql: String,
        batch: Result<SqlBatch, String>,
        parse_time: Duration,
        preview: bool,
    ) -> Self {
        let now = Instant::now();
        let result = batch.as_ref().map_err(Clone::clone).and_then(|b| {
            if preview {
                b.preview(db)
            } else {
                b.execute(db)
            }
        });
        let elapsed = parse_time + now.elapsed();
        let plan = match &batch {
            Ok(b) if result.is_ok() && matches!(b.statements(), [Statement::Select(_)]) => {
                b.explain(db).ok()
            }
            _ => None,
        };
        Self {
            preview,
            sql,
            elapsed,
            result,
            plan,
        }
    }
}
struct Studio {
    lang: Lang,
    db: Arc<Database>,
    path: Option<PathBuf>,
    schema: Schema,
    tabs: Vec<Tab>,
    closed: Vec<palette::Draft>,
    palette: Option<palette::Palette>,
    return_focus: Option<Id>,
    active: usize,
    next: usize,
    log: Vec<Log>,
    pending: Option<(usize, mpsc::Receiver<Finished>)>,
    sidebar: bool,
    search: String,
    expanded: Option<String>,
    sample: bool,
    fraction: Option<f32>,
    full: bool,
    help: bool,
    builder: Option<builder::Builder>,
    new_storage: Option<Storage>,
    guide: Option<guide::Guide>,
    migration: Option<migrate::Wizard>,
    opening: Option<workspace::Job<workspace::Opened>>,
    focus: bool,
    notice: Option<(String, Instant)>,
}
impl Studio {
    fn new() -> Self {
        let path = std::env::args_os().nth(1).map(PathBuf::from);
        let sample = path.is_none();
        let p = path.unwrap_or_else(sample_path);
        let (db, path) = match Self::open(&p, sample) {
            Ok(db) => (db, Some(p)),
            Err(e) => {
                show_err(&format!(
                    "{e}\n\n{}", Lang::initial().text("Opening a temporary database. Create a new file to keep your data.", "Eine temporäre Datenbank wird geöffnet. Zum dauerhaften Speichern bitte eine neue Datei anlegen.")
                ));
                let db = Database::memory();
                if sample {
                    let _ = db.execute(SAMPLE);
                }
                (db, None)
            }
        };
        Self::with_database(db, path, sample)
    }
    fn with_database(db: Database, path: Option<PathBuf>, sample: bool) -> Self {
        let schema = db.schema().unwrap();
        let mut s = Self {
            lang: Lang::initial(),
            db: Arc::new(db),
            path,
            schema,
            tabs: vec![],
            closed: vec![],
            palette: None,
            return_focus: None,
            active: 0,
            next: 0,
            log: vec![],
            pending: None,
            sidebar: true,
            search: String::new(),
            expanded: None,
            sample,
            fraction: None,
            full: false,
            help: false,
            builder: None,
            new_storage: None,
            guide: None,
            migration: None,
            opening: None,
            focus: false,
            notice: None,
        };
        s.start_tabs();
        #[cfg(feature = "screenshot")]
        match std::env::var("OXIGIN_VIEW").as_deref() {
            Ok("chart") if s.tabs.len() > 1 => s.active = 1,
            Ok("plan") => s.tabs[0].view = View::Plan,
            Ok("help" | "small-help") => s.help = true,
            Ok("palette" | "small-palette") => s.palette = Some(Default::default()),
            Ok("grid" | "small-grid" | "row" | "small-row") if s.sample => {
                let grid = &mut s.tabs[0].grid;
                grid.cell = Some((2, 1));
                grid.reveal = true;
                grid.inspect = std::env::var("OXIGIN_VIEW").is_ok_and(|v| v.ends_with("row"));
            }
            Ok("builder") => s.builder_example(),
            Ok("storage") => s.new_storage = Some(Storage::default()),
            Ok("first" | "small-first") => s.open_guide(),
            Ok("migrate" | "small-migrate") => s.open_migration(),
            _ => {}
        }
        s
    }
    fn open(path: &Path, sample: bool) -> Result<Database, String> {
        if !sample {
            return Database::open(path);
        }
        // Only seed a newly created sample. An existing empty file can be a
        // database the user explicitly created and expects to remain empty.
        if path.try_exists().map_err(|e| e.to_string())? {
            return Database::open_existing(path);
        }
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let db = Database::create(path)?;
        db.execute(SAMPLE)?;
        Ok(db)
    }
    fn start_tabs(&mut self) {
        self.tabs.clear();
        self.closed.clear();
        self.palette = None;
        self.return_focus = None;
        self.active = 0;
        self.log.clear();
        self.search.clear();
        self.expanded = self.schema.tables.first().map(|t| t.name.clone());
        self.sample &= self.schema.tables.iter().any(|t| t.name == "bestellungen");
        if self.sample {
            self.add_named("Revenue by city", "Umsatz je Stadt", REVENUE);
            self.accept(Finished::run(&self.db, REVENUE.trim().to_owned()));
            self.tabs[0].view = View::Chart;
            self.add_named("Orders", "Bestellungen", ORDERS);
            self.tabs.swap(0, 1);
            self.active = 0;
        } else if self.schema.tables.is_empty() {
            self.add_named(
                "First table",
                "Erste Tabelle",
                self.lang.text(TEMPLATE, TEMPLATE_DE),
            );
        } else {
            self.add_named("Tables", "Tabellen", "SHOW TABLES;");
        }
        if !self.schema.tables.is_empty() {
            let done = Finished::run(&self.db, self.tabs[0].text.clone());
            self.accept(done);
        }
        self.focus = false;
    }
    fn set_language(&mut self, lang: Lang) {
        self.lang = lang;
        self.notice = None;
        for tab in &mut self.tabs {
            // Never translate SQL, file names or identifiers belonging to the user.
            if let Some((en, de)) = tab.translated_title {
                tab.title = lang.text(en, de).to_owned();
            }
        }
    }
    fn add_named(&mut self, en: &'static str, de: &'static str, sql: &str) {
        self.add(self.lang.text(en, de), sql);
        self.tabs[self.active].translated_title = Some((en, de));
    }
    fn add(&mut self, title: &str, text: &str) {
        self.next += 1;
        self.tabs.push(Tab::new(self.next, title, text));
        self.active = self.tabs.len() - 1;
        self.full = false;
        self.focus = text.is_empty();
    }
    fn select_table(&mut self, name: &str) {
        if self.pending.is_some() {
            self.notify(
                self.lang
                    .text("A query is already running.", "Eine Abfrage läuft bereits."),
            );
            return;
        }
        let sql = format!("SELECT * FROM {}\nLIMIT 250;", ident(name));
        if let Some(idx) = self.tabs.iter().position(|t| t.text == sql) {
            self.active = idx;
        } else {
            self.add(name, &sql);
        }
        self.full = false;
        self.run_sql(sql, false);
    }
    fn run(&mut self) {
        let sql = self.tabs[self.active].runnable();
        if sql.is_empty() {
            self.notify(
                self.lang
                    .text("Type or select SQL to run.", "SQL eingeben oder auswählen."),
            );
            return;
        }
        self.run_sql(sql.to_owned(), false);
    }
    fn run_sql(&mut self, sql: String, preview: bool) {
        if self.pending.is_some() {
            self.notify(
                self.lang
                    .text("A query is already running.", "Eine Abfrage läuft bereits."),
            );
            return;
        }
        let tab = &self.tabs[self.active];
        let start = Instant::now();
        let batch = SqlBatch::parse(&sql);
        let parse_time = start.elapsed();
        if !preview && let Ok(parsed) = &batch
            && let stmts=parsed.statements()
            && stmts.iter().any(|s| {
                matches!(
                    s,
                    Statement::DropTable { .. }
                        | Statement::DropIndex { .. }
                        | Statement::Delete { filter: None, .. }
                        | Statement::Update { filter: None, .. }
                )
            })
            && !matches!(stmts.last(), Some(Statement::Rollback))
            && !confirm(
                self.lang.text("Run this SQL?", "SQL ausführen?"),
                self.lang.text("This query drops a table or index, or changes every row. Continue?", "Diese Abfrage löscht eine Tabelle oder einen Index oder ändert alle Zeilen. Wirklich ausführen?"),
            )
        {
            return;
        }
        let db = self.db.clone();
        let (send, recv) = mpsc::channel();
        self.pending = Some((tab.id, recv));
        std::thread::spawn(move || {
            let _ = send.send(Finished::execute(&db, sql, batch, parse_time, preview));
        });
    }
    fn accept(&mut self, done: Finished) {
        // A preview must not be replayable as a write from query history.
        if !done.preview {
            self.log.insert(
                0,
                Log {
                    sql: done.sql.clone(),
                    elapsed: done.elapsed,
                    ok: done.result.is_ok(),
                },
            );
            self.log.truncate(80);
        }
        self.tabs[self.active].receive(done);
        if let Ok(schema) = self.db.schema() {
            self.schema = schema;
        }
    }
    fn poll(&mut self, ctx: &Context) {
        let Some((id, recv)) = &self.pending else {
            return;
        };
        let id = *id;
        match recv.try_recv() {
            Ok(done) => {
                self.pending = None;
                if let Some(index) = self.tabs.iter().position(|t| t.id == id) {
                    let active = self.active;
                    self.active = index;
                    self.accept(done);
                    self.active = active;
                }
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.pending = None;
                show_err(self.lang.text(
                    "Query interrupted. Reopen the database.",
                    "Abfrage abgebrochen. Datenbank bitte erneut öffnen.",
                ));
            }
            Err(mpsc::TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(16)),
        }
    }
    fn notify(&mut self, msg: &str) {
        self.notice = Some((msg.to_string(), Instant::now()));
    }
    fn close_tab(&mut self, idx: usize) {
        if self
            .pending
            .as_ref()
            .is_some_and(|(id, _)| *id == self.tabs[idx].id)
        {
            self.notify(
                self.lang
                    .text("This query is still running.", "Diese Abfrage läuft noch."),
            );
            return;
        }
        if !self.resolve_unsaved(idx, true) {
            return;
        }
        let tab = self.tabs.remove(idx);
        self.remember_tab(tab);
        if self.tabs.is_empty() {
            self.add_named("Query", "Abfrage", "");
        } else if self.active > idx || self.active >= self.tabs.len() {
            self.active = self.active.saturating_sub(1);
        }
        self.full = false;
        self.focus = true;
    }
    fn resolve_unsaved(&mut self, idx: usize, closing_tab: bool) -> bool {
        let tab = &self.tabs[idx];
        if !tab.dirty {
            return true;
        }
        let prompt = if closing_tab && palette::Draft::fits(tab) {
            self.lang.text(
                "Save this SQL? No keeps a temporary copy in this workspace. Press Ctrl+Shift+R to reopen it. Cancel keeps the tab open.",
                "SQL speichern? Nein behält vorübergehend eine Kopie in diesem Arbeitsbereich. Strg+Shift+R öffnet sie wieder. Abbrechen lässt den Tab offen.",
            )
        } else {
            self.lang.text(
            "Save the SQL in this tab? Choose No to discard the edits or Cancel to keep working. Changes already applied to the database will remain.",
            "SQL in diesem Tab speichern? Nein verwirft die Bearbeitung, Abbrechen lässt den Tab offen. Bereits ausgeführte Änderungen bleiben erhalten.",
        )
        };
        let answer = MessageDialog::new()
            .set_title(self.lang.text("Unsaved SQL", "Ungespeichertes SQL"))
            .set_description(format!("{}  ·  Tab {}\n\n{prompt}", tab.title, idx + 1))
            .set_buttons(MessageButtons::YesNoCancel)
            .set_level(MessageLevel::Warning)
            .show();
        match answer {
            MessageDialogResult::Yes => self.save_tab(idx),
            MessageDialogResult::No => true,
            _ => false,
        }
    }
    fn resolve_all(&mut self) -> bool {
        (0..self.tabs.len()).all(|i| self.resolve_unsaved(i, false))
    }
    fn switch(&mut self, create: bool) {
        if self.pending.is_some() {
            self.notify(self.lang.text(
                "Wait for the query to finish.",
                "Bitte das Ende der Abfrage abwarten.",
            ));
            return;
        }
        if create {
            self.new_storage = Some(Storage::default());
        } else {
            self.pick_database(None);
        }
    }
    fn pick_database(&mut self, create: Option<Storage>) -> bool {
        let dlg = FileDialog::new().add_filter("OxiginDB", &["oxdb"]);
        let choice = match create {
            Some(format) => dlg
                .set_title(format!(
                    "{}  ·  {}",
                    self.lang.text("New database", "Neue Datenbank"),
                    format.name()
                ))
                .set_file_name(self.lang.text("Project.oxdb", "Projekt.oxdb"))
                .save_file(),
            None => dlg.pick_file(),
        };
        let Some(path) = choice else { return false };
        self.begin_open(path, create)
    }
    fn load_sql(&mut self) {
        if let Some(p) = FileDialog::new().add_filter("SQL", &["sql"]).pick_file() {
            match std::fs::read_to_string(&p) {
                Ok(sql) => self.add(
                    p.file_stem().and_then(|s| s.to_str()).unwrap_or("SQL"),
                    sql.trim_start_matches('\u{feff}'),
                ),
                Err(e) => show_err(&e.to_string()),
            }
        }
    }
    fn save_copy(&mut self) {
        if self.pending.is_some() {
            self.notify(self.lang.text(
                "Wait for the query to finish.",
                "Bitte das Ende der Abfrage abwarten.",
            ));
            return;
        }
        if let Some(p) = FileDialog::new()
            .add_filter("OxiginDB", &["oxdb"])
            .set_file_name(self.lang.text("Backup.oxdb", "Kopie.oxdb"))
            .save_file()
        {
            match self.db.snapshot(p) {
                Ok(()) => self.notify(
                    self.lang
                        .text("Database backup saved", "Datenbankkopie gespeichert"),
                ),
                Err(e) => show_err(&e),
            }
        }
    }
    fn save_sql(&mut self) {
        self.save_tab(self.active);
    }
    fn save_tab(&mut self, idx: usize) -> bool {
        let tab = &mut self.tabs[idx];
        if let Some(p) = FileDialog::new()
            .add_filter("SQL", &["sql"])
            .set_file_name(format!("{}.sql", tab.title))
            .save_file()
        {
            match tab.save_to(&p, self.lang) {
                Ok(()) => {
                    self.notify(self.lang.text("SQL file saved", "SQL-Datei gespeichert"));
                    return true;
                }
                Err(e) => show_err(&e),
            }
        }
        false
    }
    fn focus_filter(&mut self, ctx: &Context) {
        let t = &mut self.tabs[self.active];
        if t.result
            .as_ref()
            .is_some_and(|r| r.as_ref().is_ok_and(|q| !q.columns.is_empty()))
        {
            if t.view != View::Chart {
                t.view = View::Table;
            }
            t.searching = true;
            self.focus = false;
            ctx.memory_mut(|m| m.request_focus(sidebar::search_id("filterbox")));
        } else {
            self.notify(self.lang.text(
                "Run a query with rows first.",
                "Zuerst eine Abfrage mit Zeilen ausführen.",
            ));
        }
    }

    fn shortcuts(&mut self, ctx: &Context) {
        let shift = |k| ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, k));
        if shift(Key::F) {
            self.focus_tables(ctx);
            return;
        }
        if shift(Key::R) {
            self.reopen_tab();
            return;
        }
        if shift(Key::T) {
            self.open_guide();
            return;
        }
        if shift(Key::M) {
            self.open_migration();
            return;
        }
        if shift(Key::O) {
            self.switch(false);
            return;
        }
        let ctrl = |k| ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, k));
        if ctrl(Key::K) {
            self.open_palette(ctx);
            return;
        }
        if ctrl(Key::G) {
            self.focus_grid(ctx);
            return;
        }
        if ctrl(Key::PageDown) {
            self.switch_tab((self.active + 1) % self.tabs.len());
            return;
        }
        if ctrl(Key::PageUp) {
            self.switch_tab((self.active + self.tabs.len() - 1) % self.tabs.len());
            return;
        }
        if self.grid_keys(ctx) {
            return;
        }
        if ctrl(Key::N) {
            self.switch(true);
            return;
        }
        if ctrl(Key::J) {
            self.open_builder();
            return;
        }
        if ctrl(Key::W) {
            self.close_tab(self.active);
            return;
        }
        if ctrl(Key::E) {
            self.full = false;
            self.focus = true;
        }
        if ctrl(Key::F) {
            self.focus_filter(ctx);
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F6)) {
            self.full = !self.full;
        }
        // Escape releases egui focus at the beginning of the pass.
        let search_active = |name| {
            ctx.memory(|m| {
                let id = sidebar::search_id(name);
                m.has_focus(id) || (m.focused().is_none() && m.had_focus_last_frame(id))
            })
        };
        let tables = search_active("tables");
        let results = search_active("filterbox");
        if tables && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
            let query = self.search.trim().to_lowercase();
            if let Some(name) = self
                .schema
                .tables
                .iter()
                .find(|t| t.name.to_lowercase().contains(&query))
                .map(|t| t.name.clone())
            {
                self.expanded = Some(name.clone());
                self.select_table(&name);
                self.focus = true;
            }
            return;
        }
        if (tables || results) && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            if tables {
                self.search.clear();
            }
            if results {
                self.tabs[self.active].clear_filter();
            }
            self.full = false;
            self.focus = true;
        }
        if ctrl(Key::Enter) || ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F5)) {
            self.run();
        }
        if ctrl(Key::T) {
            self.add_named("Query", "Abfrage", "");
        }
        if ctrl(Key::O) {
            self.load_sql();
        }
        if ctrl(Key::S) {
            self.save_sql();
        }
        if ctrl(Key::B) {
            self.sidebar = !self.sidebar;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F1)) {
            self.help = true;
        }
    }
}
fn save_text(path: &Path, extension: &str, text: &str, lang: Lang) -> Result<(), String> {
    if !path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case(extension))
    {
        return Err(match lang {
            Lang::En => format!("Save this file with the .{extension} extension."),
            Lang::De => format!("Bitte als .{extension}-Datei speichern."),
        });
    }
    std::fs::write(path, text).map_err(|e| e.to_string())
}

impl eframe::App for Studio {
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        self.show(ctx);
    }
}
impl Studio {
    fn show(&mut self, ctx: &Context) {
        self.poll(ctx);
        if ctx.input(|i| i.viewport().close_requested()) {
            if self.pending.is_some() || self.busy() {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                self.notify(self.lang.text(
                    "Wait for the current operation to finish.",
                    "Bitte das Ende des Vorgangs abwarten.",
                ));
            } else if self
                .guide
                .as_ref()
                .is_some_and(|g| !g.can_discard(self.lang))
                || !self.resolve_all()
            {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            }
        }
        if !self.help
            && self.palette.is_none()
            && !self.tabs[self.active].grid.inspect
            && self.builder.is_none()
            && self.new_storage.is_none()
            && self.guide.is_none()
            && self.migration.is_none()
            && self.opening.is_none()
        {
            self.shortcuts(ctx);
        }
        CentralPanel::default()
            .frame(Frame::NONE.fill(BG))
            .show(ctx, |ui| {
                let r = ui.max_rect();
                let w = r.width();
                let h = r.height();
                let left = if self.sidebar {
                    if w > 1130. { 258. } else { 222. }
                } else {
                    0.
                };
                self.header(ui, w);
                if self.sidebar {
                    self.explorer(ui, rect(0., 60., left, h - 89.));
                }
                let main = rect(left, 60., w - left, h - 89.);
                let mut split = self
                    .fraction
                    .map_or_else(|| (main.height() * 0.385).max(268.), |f| main.height() * f)
                    .round()
                    .clamp(180., (main.height() - 165.).max(180.));
                if self.full {
                    split = 0.;
                }
                if split > 0. {
                    self.editor(ui, rect(left, 60., main.width(), split));
                    let drag = ui
                        .interact(
                            rect(left, main.top() + split - 3., main.width(), 6.),
                            ui.id().with("divider"),
                            Sense::drag(),
                        )
                        .on_hover_cursor(CursorIcon::ResizeVertical);
                    if drag.dragged()
                        && let Some(pos) = drag.interact_pointer_pos()
                    {
                        self.fraction =
                            Some(((pos.y - main.top()) / main.height()).clamp(0.20, 0.78));
                    }
                    fill(
                        ui,
                        rect(left, main.top() + split - 1., main.width(), 1.),
                        if drag.hovered() || drag.dragged() {
                            ACC
                        } else {
                            BORDER
                        },
                    );
                }
                self.results(
                    ui,
                    rect(left, 60. + split, main.width(), main.height() - split),
                );
                self.status(ui, w, h);
            });
        // A dismissed modal still owns its layer during the following
        // layout pass. Restore focus after the target widget is registered.
        if let Some(id) = self.return_focus.take() {
            ctx.memory_mut(|m| m.request_focus(id));
        }
        if self.opening.is_some() {
            self.opening_modal(ctx);
        } else if self.palette.is_some() {
            self.palette_modal(ctx);
        } else if self.tabs[self.active].grid.inspect {
            self.row_modal(ctx);
        } else if self.guide.is_some() {
            self.guide_modal(ctx);
        } else if self.migration.is_some() {
            self.migration_modal(ctx);
        } else if self.help {
            self.help_modal(ctx);
        } else if self.builder.is_some() {
            self.builder_modal(ctx);
        } else if self.new_storage.is_some() {
            self.storage_modal(ctx);
        }
        #[cfg(feature = "screenshot")]
        if let Ok(path) = std::env::var("OXIGIN_SCREENSHOT") {
            if let Some(img) = ctx.input(|i| {
                i.events.iter().find_map(|e| {
                    if let Event::Screenshot { image, .. } = e {
                        Some(image.clone())
                    } else {
                        None
                    }
                })
            }) {
                image::save_buffer(
                    path,
                    img.as_raw(),
                    img.width() as u32,
                    img.height() as u32,
                    image::ColorType::Rgba8,
                )
                .unwrap();
                ctx.send_viewport_cmd(ViewportCommand::Close);
            } else {
                if ctx.cumulative_pass_nr() >= 16 {
                    ctx.send_viewport_cmd(ViewportCommand::Screenshot(Default::default()));
                }
                ctx.request_repaint();
            }
        }
    }
}
