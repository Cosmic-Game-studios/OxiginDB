//! Read-only source snapshots and verified, no-clobber imports into new Paged files.
//! Both entry points perform blocking I/O. Run them on a worker thread.
use crate::{Column, DataType, Database, Row, Statement, Value};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs::File;
use std::io::{BufWriter, Seek, Write};
use std::path::Path;

mod bundle;
#[cfg(feature = "mysql")]
mod connectors;
mod proof;

const CACHE: usize = 8 * 1024 * 1024;
const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_BATCH: usize = 1024;
const MAX_ITEMS: usize = 4096;

/// Source locations are configured by the host, never by a remote request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    MySql,
    Postgres,
    Bundle,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub source: Source,
    #[serde(deserialize_with = "bundle::objects")]
    pub tables: Vec<TablePlan>,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TablePlan {
    pub name: String,
    #[serde(deserialize_with = "bundle::columns")]
    pub columns: Vec<Column>,
    /// Secondary indexes as (index name, column name, unique).
    #[serde(deserialize_with = "bundle::bounded")]
    pub indexes: Vec<(String, String, bool)>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub tables: usize,
    pub rows: u64,
    /// Number of secondary indexes. Primary keys are part of the table schema.
    pub indexes: usize,
}

trait Sink: Send {
    fn plan(&mut self, plan: Plan) -> Result<bool, String>;
    fn rows(&mut self, table: &str, rows: Vec<Row>) -> Result<(), String>;
}

fn identifier(s: &str) -> Result<(), String> {
    if s.trim().is_empty()
        || s.len() > 255
        || s.contains(['.', '*'])
        || s.contains(char::is_control)
    {
        return Err(
            "Unsupported identifier. Use 1 to 255 UTF-8 bytes with no controls, dots or asterisks."
                .into(),
        );
    }
    Ok(())
}

fn validate_plan(plan: &Plan) -> Result<(), String> {
    if !(1..=MAX_ITEMS).contains(&plan.tables.len()) {
        return Err("A migration requires 1 to 4096 tables.".into());
    }
    let mut names = HashSet::new();
    let mut indexes = HashSet::new();
    for t in &plan.tables {
        identifier(&t.name)?;
        if t.name.to_ascii_lowercase().starts_with("__oxigin_") {
            return Err("The __oxigin_ table prefix is reserved.".into());
        }
        if !names.insert(&t.name) {
            return Err("Duplicate table name.".into());
        }
        if !(1..=MAX_ITEMS).contains(&t.columns.len()) || t.indexes.len() > MAX_ITEMS {
            return Err("A table requires 1 to 4096 columns and at most 4096 indexes.".into());
        }
        let mut columns = HashSet::new();
        let mut primary = false;
        for col in &t.columns {
            identifier(&col.name)?;
            if !columns.insert(&col.name) {
                return Err("Duplicate column name.".into());
            }
            if col.primary {
                if primary || col.nullable {
                    return Err("Only one non-null, single-column primary key is supported.".into());
                }
                primary = true;
            }
        }
        for (index, column, _) in &t.indexes {
            identifier(index)?;
            if !indexes.insert(index) {
                return Err("Index names must be unique across the destination database.".into());
            }
            if !columns.contains(column) {
                return Err("Index refers to an unknown column.".into());
            }
        }
    }
    if serde_json::to_vec(plan)
        .map_err(|_| "Cannot encode migration plan.")?
        .len()
        > MAX_BYTES
    {
        return Err("Migration plan exceeds 16 MiB.".into());
    }
    Ok(())
}

fn row_size(row: &Row) -> usize {
    row.iter().fold(0usize, |n, cell| {
        n.saturating_add(32)
            .saturating_add(if let Value::Text(s) = cell {
                s.len()
            } else {
                0
            })
    })
}

fn validate_row(table: &TablePlan, row: &Row) -> Result<(), String> {
    if row.len() != table.columns.len() {
        return Err("Row width differs from the reviewed table.".into());
    }
    for (col, value) in table.columns.iter().zip(row) {
        let valid = match value {
            Value::Null => col.nullable,
            Value::Bool(_) => col.ty == DataType::Bool,
            Value::Int(_) => col.ty == DataType::Int,
            Value::Real(x) => col.ty == DataType::Real && x.is_finite(),
            Value::Text(_) => col.ty == DataType::Text,
        };
        if !valid {
            return Err("Row violates the reviewed column type or nullability.".into());
        }
    }
    Ok(())
}

struct Target<'a> {
    expected: &'a Plan,
    db: &'a Database,
    spool: BufWriter<File>,
}

struct Transfer<'a> {
    source: Source,
    target: Option<Target<'a>>,
    plan: Option<Plan>,
    counts: Vec<u64>,
    current: usize,
}

impl Sink for Transfer<'_> {
    fn plan(&mut self, plan: Plan) -> Result<bool, String> {
        if self.plan.is_some() || plan.source != self.source {
            return Err("Unexpected migration plan or source.".into());
        }
        validate_plan(&plan)?;
        if let Some(target) = &self.target {
            if target.expected != &plan {
                return Err(
                    "Source schema or warnings changed. Review a new preview before importing."
                        .into(),
                );
            }
            let tables = plan
                .tables
                .iter()
                .map(|t| Statement::CreateTable {
                    table: t.name.clone(),
                    columns: t.columns.clone(),
                    if_not_exists: false,
                })
                .collect::<Vec<_>>();
            target
                .db
                .execute_parsed(&tables)
                .map_err(|_| "Cannot create the planned tables.")?;
        }
        self.counts = vec![0; plan.tables.len()];
        self.plan = Some(plan);
        Ok(self.target.is_some() || self.source == Source::Bundle)
    }

    fn rows(&mut self, table: &str, rows: Vec<Row>) -> Result<(), String> {
        let plan = self.plan.as_ref().ok_or("Missing source plan.")?;
        if !(1..=MAX_BATCH).contains(&rows.len()) {
            return Err("A row batch must contain 1 to 1024 rows.".into());
        }
        while self.current < plan.tables.len() && plan.tables[self.current].name != table {
            self.current += 1;
        }
        let schema = plan
            .tables
            .get(self.current)
            .ok_or("Unknown or out-of-order table in source.")?;
        let count = &mut self.counts[self.current];
        let mut bytes = 0usize;
        for row in &rows {
            bytes = bytes.saturating_add(row_size(row));
            if bytes > MAX_BYTES {
                return Err("Row batch exceeds 16 MiB.".into());
            }
            validate_row(schema, row)?;
            if let Some(target) = &mut self.target {
                proof::record(&mut target.spool, self.current, *count, row)
                    .map_err(|_| "Cannot write migration verification data.")?;
            }
            *count = count.checked_add(1).ok_or("Too many rows in source.")?;
        }
        if let Some(target) = &self.target {
            let n = rows.len();
            let result = target
                .db
                .execute_parsed(&[Statement::Insert {
                    table: table.into(),
                    columns: vec![],
                    rows,
                }])
                .map_err(|_| "Insert failed. Check primary keys and available storage.")?;
            if result.affected != n {
                return Err("The number of inserted rows differs from the source.".into());
            }
        }
        Ok(())
    }
}

fn snapshot<'a>(source: Source, target: Option<Target<'a>>) -> Result<Transfer<'a>, String> {
    let mut transfer = Transfer {
        source,
        target,
        plan: None,
        counts: vec![],
        current: 0,
    };
    match source {
        Source::Bundle => bundle::snapshot(&mut transfer)?,
        #[cfg(feature = "mysql")]
        Source::MySql | Source::Postgres => connectors::snapshot(source, &mut transfer)?,
        #[cfg(not(feature = "mysql"))]
        Source::MySql | Source::Postgres => {
            return Err("Live imports require the mysql feature.".into());
        }
    }
    if transfer.plan.is_none() {
        return Err("Missing source plan.".into());
    }
    Ok(transfer)
}

/// Inspect a fresh read-only snapshot. This does not create a target.
pub fn preview(source: Source) -> Result<Plan, String> {
    snapshot(source, None)?
        .plan
        .ok_or("Missing source plan.".into())
}

fn populate(
    source: Source,
    expected: &Plan,
    db: &Database,
    file: File,
) -> Result<(File, Vec<u64>), String> {
    let target = Target {
        expected,
        db,
        spool: BufWriter::new(file),
    };
    let mut transfer = snapshot(source, Some(target))?;
    let mut spool = transfer.target.take().unwrap().spool;
    spool
        .flush()
        .and_then(|_| spool.rewind())
        .map_err(|_| "Cannot rewind migration verification data.")?;
    for table in &expected.tables {
        for (name, column, unique) in &table.indexes {
            db.execute_parsed(&[Statement::CreateIndex {
                table: table.name.clone(),
                name: name.clone(),
                column: column.clone(),
                unique: *unique,
                if_not_exists: false,
            }])
            .map_err(|_| "Index creation failed. Check unique values and available storage.")?;
        }
    }
    Ok((
        spool
            .into_inner()
            .map_err(|_| "Cannot read verification data.")?,
        transfer.counts,
    ))
}

/// Import a new snapshot matching the reviewed plan. Publication is the final
/// step after verifying the closed and reopened file. Never replace a file.
pub fn migrate(source: Source, expected: &Plan, path: impl AsRef<Path>) -> Result<Report, String> {
    if expected.source != source {
        return Err("Selected source differs from the reviewed plan.".into());
    }
    validate_plan(expected)?;
    let path = path.as_ref();
    match path.symlink_metadata() {
        Ok(_) => return Err("Destination already exists.".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err("Cannot inspect destination.".into()),
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut builder = tempfile::Builder::new();
    builder.prefix(".oxigin-migration-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    let dir = builder
        .tempdir_in(parent)
        .map_err(|_| "Cannot create a private migration directory.")?;
    let temp = tempfile::TempPath::try_from_path(dir.path().join("target.oxdb"))
        .map_err(|_| "Cannot prepare migration destination.")?;
    // The verification stream holds a second plaintext copy of every value.
    // Remove its name before writing any rows. The handle remains usable on
    // Unix and on Windows (where private files allow shared deletion).
    let (spool, spool_path) = crate::private_file::tempfile_in(dir.path())
        .map_err(|_| "Cannot create migration verification data.")?
        .into_parts();
    spool_path
        .close()
        .map_err(|_| "Cannot protect temporary verification data.")?;
    let db = Database::create_paged(&temp, CACHE)
        .map_err(|_| "Cannot create the temporary Paged database.")?;
    let (spool, counts) = populate(source, expected, &db, spool)?;
    drop(db);
    let reopened =
        Database::open_existing(&temp).map_err(|_| "Cannot reopen the migration destination.")?;
    let report = proof::verify(&reopened, expected, &counts, spool)?;
    drop(reopened);
    temp.persist_noclobber(path).map_err(
        |_| "Cannot publish the destination. Check for an existing file or missing permissions.",
    )?;
    #[cfg(unix)]
    File::open(parent)
        .and_then(|d| d.sync_all())
        .map_err(|_| "Destination published, but directory sync failed.")?;
    Ok(report)
}
