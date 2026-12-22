//! OxiginDB is a local database with SQL tables, JSON documents and string keys.
//!
//! Use [`Database::memory`] for temporary data or [`Database::create`] to reserve
//! a new Classic file. Use [`Database::create_paged`] for on-demand disk reads
//! and persistent index pages. Each [`Database::execute`] call runs one transaction.
//!
//! ```
//! use oxigindb::{Database, Value};
//!
//! let db = Database::memory();
//! db.execute("CREATE TABLE notes (id INTEGER PRIMARY KEY, title TEXT NOT NULL)")?;
//! let add = db.prepare("INSERT INTO notes VALUES (?, ?)")?;
//! add.execute(&db, &[Value::Int(1), Value::Text("First entry".into())])?;
//! let row = db.execute("SELECT title FROM notes WHERE id = 1")?;
//! assert_eq!(row.rows[0][0], Value::Text("First entry".into()));
//! # Ok::<(), String>(())
//! ```

pub mod analytics;
mod batch;
mod cache;
mod commit;
#[cfg(feature = "updates")]
#[doc(hidden)]
pub mod updates;
pub use batch::SqlBatch;
pub use wal::CommitStats;
pub mod engine;
pub mod migration;
pub mod model;
pub mod multimodel;
pub mod optimize;
mod paged;
pub use paged::{ReadSnapshot, WriteIntent};
pub mod parser;
mod prepared;
#[doc(hidden)]
pub mod private_file;
pub mod query;
mod rows;
mod snapshot;
pub mod vault;
pub mod vector;
pub mod wal;
pub use prepared::Prepared;

/// Human-facing release string shared by the console, Studio and Web.
pub const RELEASE: &str = env!("OXIGIN_RELEASE");

use engine::State;
pub use model::*;
use std::path::Path;
use std::sync::RwLock;
use wal::{OpenMode, Wal};

/// Share with Arc to reuse one cache. Paged also supports independent local opens.
pub struct Database {
    inner: RwLock<Inner>,
    pending: Option<commit::Queue>,
    disk: Option<paged::Disk>,
}

struct Inner {
    state: State,
    wal: Option<Wal>,
}

#[derive(Clone, Debug)]
pub struct TableInfo {
    pub name: String,
    pub columns: Vec<Column>,
    pub rows: usize,
    pub indexes: Vec<(String, String, bool)>,
}
#[derive(Clone, Debug)]
pub struct Schema {
    pub tables: Vec<TableInfo>,
    pub bytes: u64,
}

const LOCK_ERR: &str = "Database locked after an internal error. Reopen the database.";

impl Database {
    pub fn memory() -> Self {
        Self {
            disk: None,
            pending: None,
            inner: RwLock::new(Inner {
                state: State::default(),
                wal: None,
            }),
        }
    }

    /// Open an existing database or create a missing file. An existing
    /// zero-byte file may have been truncated and is never initialized.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, String> {
        Self::open_with(path.as_ref(), OpenMode::OpenOrCreate)
    }

    /// Atomically reserve a new file. Any existing destination, even an
    /// empty file, causes an error without changing the existing contents.
    pub fn create(path: impl AsRef<Path>) -> Result<Self, String> {
        Self::open_with(path.as_ref(), OpenMode::CreateNew)
    }

    /// Open and recover a database without creating or initializing a file.
    pub fn open_existing(path: impl AsRef<Path>) -> Result<Self, String> {
        Self::open_with(path.as_ref(), OpenMode::Existing)
    }

    fn open_with(path: &Path, mode: OpenMode) -> Result<Self, String> {
        if mode != OpenMode::CreateNew && paged::detect(path)? {
            return paged::open(path, None);
        }
        let mut state = State::default();
        let wal = Wal::open_with(path, mode, |batch| {
            for stmt in batch {
                // A failed replay drops the whole local state, so no undo survives this call.
                state.replay(stmt)?;
            }
            Ok(())
        })?;
        Ok(Self {
            disk: None,
            pending: Some(commit::Queue::default()),
            inner: RwLock::new(Inner {
                state,
                wal: Some(wal),
            }),
        })
    }

    pub fn schema(&self) -> Result<Schema, String> {
        if let Some(disk) = &self.disk {
            return disk.schema();
        }
        let inner = self.inner.read().map_err(|_| LOCK_ERR)?;
        let tables = inner
            .state
            .tables
            .iter()
            .map(|(name, t)| TableInfo {
                name: name.clone(),
                columns: t.columns.clone(),
                rows: t.rows.len(),
                indexes: t
                    .indexes
                    .iter()
                    .map(|(n, i)| (n.clone(), t.columns[i.col].name.clone(), i.unique))
                    .collect(),
            })
            .collect();
        Ok(Schema {
            tables,
            bytes: inner.wal.as_ref().map_or(0, Wal::bytes),
        })
    }

    /// Parse outside the lock. A request is a single transaction. An explicit
    /// BEGIN … COMMIT or BEGIN … ROLLBACK must surround the entire batch.
    pub fn execute(&self, sql: &str) -> Result<QueryResult, String> {
        self.execute_parsed(&parser::parse(sql)?)
    }

    pub(crate) fn execute_parsed(&self, batch: &[Statement]) -> Result<QueryResult, String> {
        let (batch, rollback) = match batch {
            [Statement::Begin, statements @ .., Statement::Commit] => (statements, false),
            [Statement::Begin, statements @ .., Statement::Rollback] => (statements, true),
            [Statement::Begin, ..] => {
                return Err("Run BEGIN and COMMIT or ROLLBACK in the same request.".into());
            }
            _ => (batch, false),
        };
        if batch.is_empty() {
            return Err("Enter a SQL statement.".into());
        }
        if batch.iter().any(|s| {
            matches!(
                s,
                Statement::Begin | Statement::Commit | Statement::Rollback
            )
        }) {
            return Err(
                "A request can contain only one transaction, starting with BEGIN and ending with COMMIT or ROLLBACK."
                    .into(),
            );
        }
        if let Some(disk) = &self.disk {
            return disk.run(batch, rollback);
        }
        if !rollback && batch.iter().all(is_read) {
            let inner = self.inner.read().map_err(|_| LOCK_ERR)?;
            let mut last = QueryResult::default();
            for s in batch {
                last = read(&inner.state, s)?;
            }
            return Ok(last);
        }

        if !rollback && let Some(queue) = &self.pending {
            return queue.execute(self, batch);
        }
        let mut inner = self.inner.write().map_err(|_| LOCK_ERR)?;
        Self::execute_locked(&mut inner, batch, rollback)
    }

    fn apply_batch(
        inner: &mut Inner,
        batch: &[Statement],
    ) -> Result<(QueryResult, Vec<engine::Undo>), String> {
        let mut undo = Vec::new();
        let mut last = QueryResult::default();
        for stmt in batch {
            let result = if is_read(stmt) {
                read(&inner.state, stmt)
            } else {
                inner.state.apply(stmt, &mut undo)
            };
            match result {
                Ok(q) => last = q,
                Err(err) => {
                    inner.state.rollback(undo);
                    return Err(err);
                }
            }
        }
        Ok((last, undo))
    }

    fn execute_locked(
        inner: &mut Inner,
        batch: &[Statement],
        rollback: bool,
    ) -> Result<QueryResult, String> {
        let (last, undo) = Self::apply_batch(inner, batch)?;
        if rollback {
            inner.state.rollback(undo);
            return Ok(QueryResult {
                plan: "ROLLBACK · Changes discarded".into(),
                ..Default::default()
            });
        }
        if let Some(wal) = &mut inner.wal {
            // Publish to readers only after the commit is durable.
            let mutations;
            let changes = if batch.iter().any(is_read) {
                mutations = batch
                    .iter()
                    .filter(|s| !is_read(s))
                    .cloned()
                    .collect::<Vec<_>>();
                mutations.as_slice()
            } else {
                batch
            };
            if let Err(err) = wal.append(changes) {
                inner.state.rollback(undo);
                return Err(err);
            }
        }
        Ok(last)
    }
}

fn is_read(stmt: &Statement) -> bool {
    matches!(
        stmt,
        Statement::Select(_)
            | Statement::Explain(_)
            | Statement::Describe(_)
            | Statement::ShowTables
    )
}

fn read(state: &State, stmt: &Statement) -> Result<QueryResult, String> {
    use Value::*;
    let (label, columns, rows) = match stmt {
        Statement::Select(q) => return query::select(state, q, false),
        Statement::Explain(q) => return query::select(state, q, true),
        Statement::ShowTables => (
            "SHOW TABLES",
            vec!["table_name", "rows", "columns", "indexes"],
            state
                .tables
                .iter()
                .map(|(name, t)| {
                    vec![
                        Text(name.clone()),
                        Int(t.rows.len() as i64),
                        Int(t.columns.len() as i64),
                        Int(t.indexes.len() as i64 + i64::from(t.primary.is_some())),
                    ]
                })
                .collect(),
        ),
        Statement::Describe(name) => {
            let t = state
                .tables
                .get(name)
                .ok_or_else(|| format!("Unknown table '{name}'."))?;
            (
                "DESCRIBE",
                vec![
                    "column_name",
                    "data_type",
                    "nullable",
                    "primary_key",
                    "indexes",
                ],
                t.columns
                    .iter()
                    .enumerate()
                    .map(|(idx, c)| {
                        let indexes = t
                            .indexes
                            .iter()
                            .filter(|(_, i)| i.col == idx)
                            .map(|(n, i)| {
                                if i.unique {
                                    format!("{n} (UNIQUE)")
                                } else {
                                    n.clone()
                                }
                            })
                            .collect::<Vec<_>>()
                            .join(", ");
                        vec![
                            Text(c.name.clone()),
                            Text(c.ty.to_string()),
                            Bool(c.nullable),
                            Bool(c.primary),
                            Text(indexes),
                        ]
                    })
                    .collect(),
            )
        }
        _ => return Err("Expected a read-only query.".into()),
    };
    Ok(QueryResult {
        plan: label.into(),
        columns: columns.into_iter().map(String::from).collect(),
        rows,
        affected: 0,
    })
}

#[cfg(test)]
mod file_tests {
    use super::*;
    use std::{fs, sync::Barrier, thread};

    #[test]
    fn create_and_open_existing_leave_other_files_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("catalog.oxdb");
        assert!(Database::open_existing(&file).is_err());
        assert!(!file.exists());
        for bytes in [b"".as_slice(), b"unrelated file"] {
            fs::write(&file, bytes).unwrap();
            assert!(Database::create(&file).is_err());
            assert!(Database::open_existing(&file).is_err());
            assert_eq!(fs::read(&file).unwrap(), bytes);
        }
    }

    #[test]
    fn open_only_initializes_missing_files() {
        let dir = tempfile::tempdir().unwrap();
        let empty = dir.path().join("empty.oxdb");
        fs::write(&empty, []).unwrap();
        assert!(Database::open(&empty).is_err());
        assert_eq!(fs::metadata(empty).unwrap().len(), 0);
        let file = dir.path().join("missing.oxdb");
        drop(Database::open(&file).unwrap());
        assert!(
            Database::open_existing(&file)
                .unwrap()
                .schema()
                .unwrap()
                .tables
                .is_empty()
        );
    }

    #[test]
    fn create_has_one_winner_and_keeps_the_lock_until_drop() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("orders.oxdb");
        let gate = Barrier::new(8);
        let mut winners = thread::scope(|scope| {
            let threads: Vec<_> = (0..8)
                .map(|id| {
                    let (gate, file) = (&gate, &file);
                    scope.spawn(move || {
                        gate.wait();
                        Database::create(file).ok().map(|db| (id, db))
                    })
                })
                .collect();
            threads
                .into_iter()
                .filter_map(|t| t.join().unwrap())
                .collect::<Vec<_>>()
        });
        assert_eq!(winners.len(), 1);
        let (id, db) = winners.pop().unwrap();
        assert!(Database::open_existing(&file).is_err());
        assert!(Database::open(&file).is_err());
        db.execute(&format!(
            "CREATE TABLE t(id INT); INSERT INTO t VALUES ({id})"
        ))
        .unwrap();
        drop(db);
        assert!(Database::create(&file).is_err());
        let db = Database::open_existing(&file).unwrap();
        assert_eq!(
            db.execute("SELECT id FROM t").unwrap().rows,
            vec![vec![Value::Int(id)]]
        );
        assert!(Database::open_existing(&file).is_err());
    }
}
