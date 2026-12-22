//! OxiginDB Paged. A schema catalog, row trees and ordered secondary trees
//! share one transactional keyspace. A prefix is a monotonically allocated
//! tree number, so dropping/recreating a name cannot alias stale postings.
use crate::{engine::Table, *};
use redb::{ReadableDatabase, ReadableTable};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::File,
    sync::atomic::{AtomicU64, Ordering},
};
mod change;
mod copy;
mod file;
mod keys;
mod replication;
pub(crate) use file::{detect, open, validate_locked};
pub(crate) use keys::Bounds;
use keys::*;
type Db<T> = Result<T, String>;
fn err(e: impl std::fmt::Display) -> String {
    format!("Paged storage: {e}")
}
const DATA: redb::TableDefinition<&[u8], &[u8]> = redb::TableDefinition::new("oxigin.v2");
const CATALOG: &[u8] = b"\0";

pub(crate) struct Disk {
    db: redb::Database,
    metadata: File,
    cache: usize,
    commits: AtomicU64,
}

#[derive(Default, Serialize, Deserialize, Clone)]
struct Catalog {
    #[serde(default)]
    peer: Option<replication::Peer>,
    last: u64,
    tables: BTreeMap<String, Relation>,
}
#[derive(Serialize, Deserialize, Clone)]
struct Relation {
    root: u64,
    columns: Vec<Column>,
    indexes: Vec<Index>,
    next: u64,
    count: usize,
    totals: Vec<(i64, i128)>,
}
#[derive(Serialize, Deserialize, Clone)]
struct Index {
    root: u64,
    col: usize,
    unique: bool,
    name: Option<String>,
}
impl Catalog {
    fn allocate(&mut self) -> Db<u64> {
        self.last = self.last.checked_add(1).ok_or("Too many trees.")?;
        Ok(self.last)
    }
}
impl Relation {
    // Update exact non-null counts and integer sums in the same commit
    // as every posting, including partial updates and aborted batches.
    fn account(&mut self, row: &Row, sign: i64) {
        for (v, (n, sum)) in row.iter().zip(&mut self.totals) {
            if *v != Value::Null {
                *n += sign;
            }
            if let Value::Int(i) = v {
                *sum += i128::from(*i) * i128::from(sign);
            }
        }
    }
    fn index(&self, col: usize) -> Db<&Index> {
        self.indexes
            .iter()
            .find(|i| i.col == col)
            .ok_or_else(|| "Missing disk index.".to_string())
    }
    fn primary(&self) -> Db<&Index> {
        self.indexes
            .iter()
            .find(|i| i.name.is_none())
            .ok_or_else(|| "No primary key.".to_string())
    }
    fn define(&self, name: &str, state: &mut State) -> Db<()> {
        state.apply(
            &Statement::CreateTable {
                table: name.into(),
                columns: self.columns.clone(),
                if_not_exists: false,
            },
            &mut vec![],
        )?;
        for idx in &self.indexes {
            if let Some(index) = &idx.name {
                state.apply(
                    &Statement::CreateIndex {
                        name: index.clone(),
                        table: name.into(),
                        column: self
                            .columns
                            .get(idx.col)
                            .ok_or("Invalid index schema.")?
                            .name
                            .clone(),
                        unique: idx.unique,
                        if_not_exists: false,
                    },
                    &mut vec![],
                )?;
            }
        }
        Ok(())
    }
}

enum Map<'a> {
    Reader(redb::ReadOnlyTable<&'static [u8], &'static [u8]>),
    Writer(redb::Table<'a, &'static [u8], &'static [u8]>),
}
type Cursor<'a> = redb::Range<'a, &'static [u8], &'static [u8]>;
impl Map<'_> {
    fn lookup(&self, key: &[u8]) -> Db<Option<redb::AccessGuard<'_, &'static [u8]>>> {
        match self {
            Self::Reader(t) => t.get(key),
            Self::Writer(t) => t.get(key),
        }
        .map_err(err)
    }
    fn range(&self, b: &Bounds) -> Db<Cursor<'_>> {
        let r = b.0.as_slice()..b.1.as_slice();
        match self {
            Self::Reader(t) => t.range(r),
            Self::Writer(t) => t.range(r),
        }
        .map_err(err)
    }
    fn put(&mut self, k: &[u8], v: &[u8]) -> Db<()> {
        let Self::Writer(t) = self else {
            return Err("Read-only transaction.".into());
        };
        t.insert(k, v).map_err(err)?;
        Ok(())
    }
    fn remove(&mut self, k: &[u8]) -> Db<()> {
        let Self::Writer(t) = self else {
            return Err("Read-only transaction.".into());
        };
        if t.remove(k).map_err(err)?.is_none() {
            return Err("Expected entry is missing.".into());
        }
        Ok(())
    }
}
pub(crate) struct Tx<'a> {
    data: Map<'a>,
    catalog: Catalog,
    recorded: u32,
}
impl Disk {
    pub(crate) fn stats(&self) -> CommitStats {
        let n = self.commits.load(Ordering::Relaxed);
        CommitStats {
            transactions: n,
            syncs: n,
            grouped_syncs: 0,
            largest_group: usize::from(n != 0),
        }
    }
    pub(crate) fn schema(&self) -> Db<Schema> {
        self.read(|t| {
            Ok(Schema {
                bytes: self.metadata.metadata().map_err(err)?.len(),
                tables: t
                    .catalog
                    .tables
                    .iter()
                    .map(|(name, r)| TableInfo {
                        name: name.clone(),
                        columns: r.columns.clone(),
                        rows: r.count,
                        indexes: r
                            .indexes
                            .iter()
                            .filter_map(|i| {
                                Some((i.name.clone()?, r.columns[i.col].name.clone(), i.unique))
                            })
                            .collect(),
                    })
                    .collect(),
            })
        })
    }
    pub(crate) fn read<T>(&self, f: impl FnOnce(&mut Tx<'_>) -> Db<T>) -> Db<T> {
        let r = self.db.begin_read().map_err(err)?;
        let mut tx = Tx::new(Map::Reader(r.open_table(DATA).map_err(err)?))?;
        f(&mut tx)
    }
    pub(crate) fn write<T>(&self, f: impl FnOnce(&mut Tx<'_>) -> Db<T>) -> Db<T> {
        self.transaction(|tx| {
            tx.require_writable()?;
            let result = f(tx)?;
            tx.finish_log()?;
            Ok(result)
        })
    }
    fn transaction<T>(&self, f: impl FnOnce(&mut Tx<'_>) -> Db<T>) -> Db<T> {
        let w = self.db.begin_write().map_err(err)?;
        let result = {
            let mut tx = Tx::new(Map::Writer(w.open_table(DATA).map_err(err)?))?;
            let result = f(&mut tx)?;
            tx.data
                .put(CATALOG, &serde_json::to_vec(&tx.catalog).map_err(err)?)?;
            result
        };
        w.commit().map_err(err)?;
        self.commits.fetch_add(1, Ordering::Relaxed);
        Ok(result)
    }
    pub(crate) fn run(&self, batch: &[Statement], rollback: bool) -> Db<QueryResult> {
        if rollback {
            let w = self.db.begin_write().map_err(err)?;
            Tx::new(Map::Writer(w.open_table(DATA).map_err(err)?))?.execute(batch)?;
            w.abort().map_err(err)?;
            return Ok(QueryResult {
                plan: "ROLLBACK · Changes discarded".into(),
                ..Default::default()
            });
        }
        if batch.iter().all(is_read) {
            self.read(|t| t.execute(batch))
        } else {
            self.write(|t| t.execute(batch))
        }
    }
}

impl<'a> Tx<'a> {
    fn new(data: Map<'a>) -> Db<Self> {
        let catalog: Catalog = serde_json::from_slice(
            data.lookup(CATALOG)?
                .ok_or("Missing OxiginDB catalog.")?
                .value(),
        )
        .map_err(err)?;
        Ok(Self {
            data,
            catalog,
            recorded: 0,
        })
    }
    fn relation(&self, name: &str) -> Db<&Relation> {
        self.catalog
            .tables
            .get(name)
            .ok_or_else(|| format!("Unknown table '{name}'."))
    }
    pub(crate) fn total(&self, name: &str, col: Option<usize>) -> Db<(i64, i128)> {
        if let Some(i) = col {
            self.relation(name)?
                .totals
                .get(i)
                .copied()
                .ok_or_else(|| "Missing column totals.".into())
        } else {
            Ok((self.count(name)? as i64, 0))
        }
    }
    pub(crate) fn count(&self, name: &str) -> Db<usize> {
        Ok(self.relation(name)?.count)
    }
    pub(crate) fn layout(&self) -> Db<State> {
        let mut s = State::default();
        for (name, t) in &self.catalog.tables {
            t.define(name, &mut s)?;
        }
        Ok(s)
    }
    pub(crate) fn execute(&mut self, batch: &[Statement]) -> Db<QueryResult> {
        let mut result = QueryResult::default();
        for stmt in batch {
            result = match stmt {
                Statement::Select(q) | Statement::Explain(q) => query::disk::select(
                    self,
                    &self.layout()?,
                    q,
                    matches!(stmt, Statement::Explain(_)),
                )?,
                Statement::ShowTables => {
                    let mut r = read(&self.layout()?, stmt)?;
                    for (row, t) in r.rows.iter_mut().zip(self.catalog.tables.values()) {
                        row[1] = Value::Int(t.count as i64);
                    }
                    r
                }
                Statement::Describe(_) => read(&self.layout()?, stmt)?,
                Statement::Insert {
                    table,
                    columns,
                    rows,
                } => self.insert(table, columns, rows)?,
                Statement::Delete { table, filter } => self.modify(table, filter.as_ref(), None)?,
                Statement::Update {
                    table,
                    filter,
                    assignments,
                } => self.modify(table, filter.as_ref(), Some(assignments))?,
                _ => self.ddl(stmt)?,
            };
            if !is_read(stmt) && self.catalog.peer.is_some() {
                self.record(stmt)?;
            }
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    // Exit a dedicated test process without destructors halfway through a
    // transaction larger than its page cache. Only the prior commit survives.
    #[test]
    fn crash_before_publish() -> Db<()> {
        const CHILD: &str = "OXIGIN_TEST_CRASH_IN_PRIVATE_DIR";
        const PATH: &str = "interrupted.oxdb";
        if std::env::var_os(CHILD).is_some() {
            let db = Database::create_paged(PATH, 1 << 20)?;
            db.execute("CREATE TABLE t(id INT PRIMARY KEY, label TEXT); CREATE UNIQUE INDEX uq ON t(label); INSERT INTO t VALUES (1,'committed')")?;
            db.enable_replication()?;
            let disk = db.disk.as_ref().unwrap();
            return disk.write(|tx| {
                tx.execute(&parser::parse("DELETE FROM t; DROP INDEX uq")?)?;
                let rows = (0..128)
                    .map(|id| vec![Value::Int(id), Value::Text("x".repeat(32768))])
                    .collect();
                tx.execute(&[Statement::Insert {
                    table: "t".into(),
                    columns: vec![],
                    rows,
                }])?;
                std::process::exit(73)
            });
        }
        let dir = tempfile::tempdir().map_err(err)?;
        let child = Command::new(std::env::current_exe().map_err(err)?)
            .args(["--exact", "paged::tests::crash_before_publish"])
            .env(CHILD, "1")
            .current_dir(dir.path())
            .output()
            .map_err(err)?;
        assert_eq!(child.status.code(), Some(73), "{child:?}");
        let path = dir.path().join(PATH);
        let db = Database::open_existing(&path)?;
        assert!(db.replication_cursor()?.ends_with(":0"));
        let read = db.execute("SELECT id FROM t WHERE label='committed'")?;
        assert!(read.plan.contains("Index Seek"));
        assert_eq!(read.rows, [vec![Value::Int(1)]]);
        assert!(db.execute("INSERT INTO t VALUES (3,'committed')").is_err());
        db.execute("INSERT INTO t VALUES (2,'new')")?;
        drop(db);
        let fresh = Database::open_existing(path)?;
        assert_eq!(
            fresh.execute("SELECT SUM(id) FROM t")?.rows,
            [vec![Value::Int(3)]]
        );
        assert!(fresh.replication_cursor()?.ends_with(":1"));
        Ok(())
    }
}
