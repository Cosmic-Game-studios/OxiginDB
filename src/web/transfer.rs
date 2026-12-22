//! Admin-only migration workflow. The browser never supplies a connection
//! string, file path or serialized plan, including on the approval request.
use super::view::{form, h, hidden, icon};
use super::{
    Fields, Workspace,
    databases::{Section, metric},
    field,
};
use crate::{App, matches_secret, secret};
use oxigindb::migration::{self, Plan, Report, Source};
use std::fmt::Write as _;
use std::sync::{Arc, Mutex};

#[derive(Default)]
pub(super) struct Transfer(Arc<Mutex<Status>>);

#[derive(Default)]
enum Status {
    #[default]
    Start,
    Working {
        name: String,
        copying: bool,
    },
    Review {
        name: String,
        plan: Arc<Plan>,
        ticket: String,
    },
    Done {
        name: String,
        report: Report,
    },
    Failed {
        name: String,
        source: Source,
        error: String,
    },
}

const SOURCES: [(Source, &str, &str, &str); 3] = [
    (
        Source::Bundle,
        "bundle",
        "OxiginDB bundle",
        "OXIGIN_IMPORT_BUNDLE",
    ),
    (Source::MySql, "mysql", "MySQL", "OXIGIN_MIGRATE_MYSQL_URL"),
    (
        Source::Postgres,
        "postgres",
        "PostgreSQL",
        "OXIGIN_MIGRATE_POSTGRES_URL",
    ),
];

impl Workspace {
    pub fn migration_request(&mut self, app: &App, fields: &Fields) {
        self.page = "databases".into();
        self.home.section = Section::Migration;
        self.note = None;
        self.issue = self.transfer.request(app, fields).err();
    }
}

fn review(source: Source, name: String) -> Result<Status, String> {
    let plan = migration::preview(source)?;
    // Reject oversized plans in full. An approval must cover every table,
    // type mapping and warning, with bounded session state and response size.
    let items = plan
        .tables
        .iter()
        .map(|t| 1 + t.columns.len() + t.indexes.len())
        .sum::<usize>();
    if items + plan.warnings.len() > 4096
        || serde_json::to_vec(&plan)
            .map_err(|_| "Cannot render this plan.")?
            .len()
            > 256 * 1024
    {
        return Err(
            "The schema is too large to review in Web. Use OxiginBridge or a smaller source."
                .into(),
        );
    }
    Ok(Status::Review {
        name,
        plan: Arc::new(plan),
        ticket: secret()?,
    })
}

fn fields_only(f: &Fields, allowed: &[&str]) -> Result<(), String> {
    if f.keys()
        .any(|k| !matches!(k.as_str(), "csrf" | "action") && !allowed.contains(&k.as_str()))
    {
        return Err("Unexpected migration fields. Use the migration form in Databases.".into());
    }
    Ok(())
}

impl Transfer {
    fn request(&self, app: &App, f: &Fields) -> Result<(), String> {
        let mut status = self.0.lock().map_err(|_| "Migration status unavailable.")?;
        if matches!(*status, Status::Working { .. }) {
            return Err("An operation is already running. Refresh its status.".into());
        }
        let action = field(f, "action");
        let (name, source, plan) = match action {
            "migration_preview" => {
                fields_only(f, &["database", "source"])?;
                if matches!(*status, Status::Review { .. }) {
                    return Err("Discard the current preview before selecting a new source.".into());
                }
                let name = field(f, "database");
                app.catalog.check_new(name)?;
                let source = match field(f, "source") {
                    "bundle" => Source::Bundle,
                    "mysql" if cfg!(feature = "mysql") => Source::MySql,
                    "postgres" if cfg!(feature = "mysql") => Source::Postgres,
                    _ => return Err("Select an available source.".into()),
                };
                (name.to_owned(), source, None)
            }
            "migration_apply" | "migration_reset" => {
                fields_only(f, &["ticket", "approve"])?;
                let Status::Review { name, plan, ticket } = &*status else {
                    return Err(
                        "This preview is no longer available. Request a new preview.".into(),
                    );
                };
                if !matches_secret(ticket, field(f, "ticket")) {
                    return Err(
                        "The preview changed. Review the current plan before approving.".into(),
                    );
                }
                if action == "migration_reset" {
                    *status = Status::Start;
                    return Ok(());
                }
                if field(f, "approve") != "copy" {
                    return Err("Review the plan and check the approval box to import.".into());
                }
                (name.clone(), plan.source, Some(Arc::clone(plan)))
            }
            _ => return Err("Unknown migration action.".into()),
        };
        let permit = app
            .transfer_slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| "Both migration workers are busy. Try again shortly.")?;
        *status = Status::Working {
            name: name.clone(),
            copying: plan.is_some(),
        };
        let app = Arc::clone(app);
        let state = Arc::clone(&self.0);
        // No session, catalog or status guard is held during source I/O.
        tokio::spawn(async move {
            let target = name.clone();
            let result = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                if let Some(plan) = plan {
                    let report = app
                        .catalog
                        .import(&target, |path| migration::migrate(source, &plan, path))?;
                    Ok(Status::Done {
                        name: target,
                        report,
                    })
                } else {
                    review(source, target)
                }
            })
            .await
            .unwrap_or_else(|_| {
                Err("The migration worker stopped. Check local databases before retrying.".into())
            });
            if let Ok(mut status) = state.lock() {
                *status = result.unwrap_or_else(|error| Status::Failed {
                    name,
                    source,
                    error: error.chars().take(512).collect(),
                });
            }
        });
        Ok(())
    }

    pub(super) fn label(&self) -> &'static str {
        match self.0.lock().as_deref() {
            Ok(Status::Working { .. }) => "Check migration",
            Ok(Status::Review { .. }) => "Review migration",
            Ok(Status::Done { .. }) => "Migration report",
            Ok(Status::Failed { .. }) => "Retry migration",
            _ => "Migrate database",
        }
    }

    pub(super) fn render(&self, token: &str) -> String {
        let Ok(state) = self.0.lock() else {
            return "<p>Migration unavailable.</p>".into();
        };
        let (step, body) = match &*state {
            Status::Start => (1, setup(token, "", None)),
            Status::Failed {
                name,
                source,
                error,
            } => (
                1,
                format!(
                    r#"<p class="error" role="alert">{}</p>{}"#,
                    h(error),
                    setup(token, name, Some(*source))
                ),
            ),
            Status::Working { name, copying } => (
                if *copying { 3 } else { 1 },
                format!(
                    r#"<section class="panel dh-card"><div class="dh-heading">{}<h2 role="status">{} {}</h2></div>
                <p>Keep OxiginWeb running. You can continue working and return to Databases to check progress.</p>
                <div class="dh-actions"><a class="btn primary" href="/?page=databases&amp;flow=migrate">Refresh status</a></div></section>"#,
                    icon("clock"),
                    if *copying {
                        "Copying and verifying"
                    } else {
                        "Reading the source schema for"
                    },
                    h(name)
                ),
            ),
            Status::Review { name, plan, ticket } => (2, summary(plan, name, ticket, token)),
            Status::Done { name, report } => (
                3,
                format!(
                    r#"<section class="panel dh-card">
                <div class="dh-heading">{}<h2 role="status">Verified and saved {}</h2></div>
                <p>{} · {} · {}</p>
                <p>Your current database is still open. Switching clears results and history. Recent SQL tabs stay in this session.</p>
                {}{}<button class="btn primary">Open {}</button></form></section>{}"#,
                    icon("check"),
                    h(name),
                    metric(report.tables as u64, "table"),
                    metric(report.rows, "row"),
                    metric(report.indexes as u64, "secondary index"),
                    form(token, "database_open"),
                    hidden("database", name),
                    h(name),
                    setup(token, "", None)
                ),
            ),
        };
        let mut steps = String::new();
        for (i, title) in ["Source", "Review", "Import"].iter().enumerate() {
            let current = if step == i + 1 {
                r#" aria-current="step""#
            } else {
                ""
            };
            let _ = write!(steps, r#"<li{current}><span>{}</span>{title}</li>"#, i + 1);
        }
        format!(
            r#"<div class="dh dh-migration">
            <a href="/?page=databases">{} All databases</a>
            <div class="dh-heading"><h2>Migrate a database</h2><ol class="dh-steps">{steps}</ol></div>{body}</div>"#,
            icon("back")
        )
    }
}

fn setup(token: &str, name: &str, retry: Option<Source>) -> String {
    let mut sources = String::new();
    let mut selected = false;
    for (source, key, title, variable) in SOURCES {
        let live = source != Source::Bundle;
        let supported = !live || cfg!(feature = "mysql");
        let configured = supported && std::env::var_os(variable).is_some_and(|s| !s.is_empty());
        let mark = if configured && !selected && retry.is_none_or(|s| s == source) {
            selected = true;
            "checked"
        } else if configured {
            ""
        } else {
            "disabled"
        };
        let status = if configured {
            "Configured"
        } else if !supported {
            "Unavailable in this build"
        } else {
            "Setup needed"
        };
        let _ = write!(
            sources,
            r#"<label class="dh-source"><input type="radio" name="source" value="{key}" {mark} required>
            <span>{title}<small>{variable}</small></span><small>{status}</small></label>"#
        );
    }
    format!(
        r#"<section class="panel dh-card">
        <div class="dh-heading">{}<h2>Copy into a new Paged database</h2></div>
        <p>Choose a read-only source configured on this server. Your current database stays open.</p>
        {}<fieldset><legend>Source</legend>{sources}</fieldset>
        <label>New database name<input name="database" value="{}" required maxlength="48" autocomplete="off" placeholder="imported_shop"></label>
        <p>Choose an unused name without a file extension. Preview reads the schema without creating a database.</p>
        <div class="dh-actions"><button class="btn primary" {}>Preview migration {}</button></div></form>
        <details {}><summary>Configure a source</summary>
        <p>Before starting OxiginWeb, set the environment variable listed for your source in a private terminal. Use a bundle file path or a database URL with read-only credentials. Restart Web after changing the setting.</p>
        <p>Live connections require the build with MySQL and PostgreSQL migration support. Keep secrets out of the browser and agent prompts.</p></details>
        </section>"#,
        icon("transfer"),
        form(token, "migration_preview"),
        h(name),
        if selected { "" } else { "disabled" },
        icon("next"),
        if selected { "" } else { "open" }
    )
}

fn summary(plan: &Plan, name: &str, ticket: &str, token: &str) -> String {
    let source = SOURCES
        .iter()
        .find(|s| s.0 == plan.source)
        .map_or("Source", |s| s.2);
    let columns: usize = plan.tables.iter().map(|t| t.columns.len()).sum();
    let indexes: usize = plan.tables.iter().map(|t| t.indexes.len()).sum();
    let mut out = format!(
        r#"<section class="panel dh-card"><div class="dh-heading">{}<h2>{source} → {}.oxdb</h2></div>
        <p>Create {} with {} and {} in a new Paged file. Row counts are verified during import.</p>"#,
        icon("transfer"),
        h(name),
        metric(plan.tables.len() as u64, "table"),
        metric(columns as u64, "column"),
        metric(indexes as u64, "secondary index")
    );
    if !plan.warnings.is_empty() {
        let _ = write!(
            out,
            r#"<div class="dh-warn"><strong>Review {}</strong><ul>"#,
            metric(plan.warnings.len() as u64, "warning")
        );
        for w in &plan.warnings {
            let _ = write!(out, "<li>{}</li>", h(w));
        }
        out.push_str("</ul></div>");
    } else {
        out.push_str("<p>No schema warnings.</p>");
    }
    for (i, t) in plan.tables.iter().enumerate() {
        let _ = write!(
            out,
            r#"<details {}><summary>Create {} · {} · {}</summary><ul class="dh-structure">"#,
            if i == 0 { "open" } else { "" },
            h(&t.name),
            metric(t.columns.len() as u64, "column"),
            metric(t.indexes.len() as u64, "index")
        );
        for c in &t.columns {
            let _ = write!(
                out,
                "<li><strong>{}</strong><code>{}</code><span>{}</span></li>",
                h(&c.name),
                c.ty,
                if c.primary {
                    "Primary key"
                } else if c.nullable {
                    "Nullable"
                } else {
                    "Required"
                }
            );
        }
        for (index, column, unique) in &t.indexes {
            let _ = write!(
                out,
                "<li><strong>{}</strong><code>{}</code><span>{}</span></li>",
                h(index),
                h(column),
                if *unique { "Unique index" } else { "Index" }
            );
        }
        out.push_str("</ul></details>");
    }
    let id = hidden("ticket", ticket);
    let _ = write!(
        out,
        r#"<p>Import reads a fresh snapshot. Rows may change after preview. A changed schema or warning requires a new review.</p>
        {}{id}<label class="dh-check"><input type="checkbox" name="approve" value="copy" required>I approve copying all listed tables into {}.oxdb.</label>
        <div class="dh-actions"><button class="btn primary">{} Approve and import</button></div></form>
        {}{id}<button class="btn">Discard preview</button></form></section>"#,
        form(token, "migration_apply"),
        h(name),
        icon("shield"),
        form(token, "migration_reset")
    );
    out
}
