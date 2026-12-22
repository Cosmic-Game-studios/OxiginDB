//! Parallel CPU work on immutable versions. The commit leader never holds
//! the admissions mutex while waiting for the storage writer or doing I/O.
//! An unsuccessful speculative group is dropped before retrying individually.
use super::*;
use redb::WriteTransaction;
use std::sync::{
    Mutex,
    atomic::{
        AtomicBool, AtomicU64, AtomicUsize,
        Ordering::{Acquire, Relaxed, Release},
    },
    mpsc,
};

const MAX_GROUP: usize = 32;
const MAX_IMAGE: usize = 64 * 1024;
const STALE: &str = "Write conflict. The row or schema changed. Stage the statement again.";

#[derive(Default)]
pub(super) struct Writers {
    pending: Mutex<Vec<Job>>,
    poisoned: AtomicBool,
    transactions: AtomicU64,
    commits: AtomicU64,
    groups: AtomicU64,
    largest: AtomicUsize,
}
struct Job {
    stmt: Statement,
    draft: Draft,
    out: mpsc::SyncSender<Db<QueryResult>>,
}
struct Image {
    row: Row,
    bytes: Vec<u8>,
}
struct Draft {
    table: String,
    root: u64,
    indexes: Vec<u64>,
    before: Option<(u64, Image)>,
    after: Option<Image>,
}
impl Image {
    fn new(row: Row) -> Db<Self> {
        let mut bytes = Vec::new();
        encode(&row, &mut bytes)?;
        if bytes.len() > MAX_IMAGE {
            return Err("Row too large for staging.".into());
        }
        Ok(Self { row, bytes })
    }
}
impl Tx<'_> {
    fn stage(&self, stmt: &Statement) -> Db<Draft> {
        self.require_writable()?;
        let (table, filter, updates) = match stmt {
            Statement::Insert { table, rows, .. } if rows.len() == 1 => (table, None, None),
            Statement::Update {
                table,
                filter,
                assignments,
            } if !assignments.is_empty() => (table, filter.as_ref(), Some(assignments)),
            Statement::Delete { table, filter } => (table, filter.as_ref(), None),
            _ => return Err("Stage one INSERT row or one UPDATE/DELETE by unique key.".into()),
        };
        let r = self.relation(table)?;
        if r.columns.len() > 1024 || r.indexes.len() > 1024 {
            return Err("Schema too large for staging.".into());
        }
        let t = &self.compiled()?.tables[table];
        let (before, after) = if let Statement::Insert { columns, rows, .. } = stmt {
            let cols = change::insert_columns(t, columns)?;
            let row = change::typed_row(t, &cols, &rows[0], 0)?;
            (None, Some(Image::new(row)?))
        } else {
            let (probe, accepts) = query::disk::mutation(table, t, filter)?;
            let (col, key) = probe.ok_or("Staging requires equality on a unique key.")?;
            let bounds = Bounds::equal(r.index(col)?.root, &key);
            let (k, _) = self
                .data
                .range(&bounds)?
                .next()
                .transpose()
                .map_err(err)?
                .ok_or("Staging requires an existing row.")?;
            let id = row_id(k.value())?;
            let old = self
                .data
                .lookup(&row_key(r.root, id))?
                .ok_or("Missing row.")?;
            if old.value().len() > MAX_IMAGE {
                return Err("Row too large for staging.".into());
            }
            let row = decode(old.value(), r)?;
            if !accepts(&row) {
                return Err("Staging requires an exact match.".into());
            }
            let after = if let Some(a) = updates {
                let cols = t.mapping(a.iter().map(|(name, _)| name))?;
                let mut next = row.clone();
                for (col, (_, v)) in cols.into_iter().zip(a) {
                    next[col] = t.typed(col, v)?;
                }
                Some(Image::new(next)?)
            } else {
                None
            };
            (
                Some((
                    id,
                    Image {
                        row,
                        bytes: old.value().to_vec(),
                    },
                )),
                after,
            )
        };
        Ok(Draft {
            table: table.clone(),
            root: r.root,
            indexes: r.indexes.iter().map(|i| i.root).collect(),
            before,
            after,
        })
    }

    fn current(&self, d: &Draft) -> Db<bool> {
        let Some(r) = self.catalog.tables.get(&d.table) else {
            return Ok(false);
        };
        if r.root != d.root
            || r.indexes
                .iter()
                .map(|i| i.root)
                .ne(d.indexes.iter().copied())
        {
            return Ok(false);
        }
        if let Some((id, old)) = &d.before {
            return Ok(self
                .data
                .lookup(&row_key(r.root, *id))?
                .is_some_and(|got| got.value() == old.bytes));
        }
        Ok(true)
    }

    // Only called after validation under the writer lock. Row IDs and
    // uniqueness checks are never reserved on the speculative snapshot.
    fn apply_draft(&mut self, stmt: &Statement, d: &Draft) -> Db<QueryResult> {
        let mut r = self.relation(&d.table)?.clone();
        let id = if let Some((id, old)) = &d.before {
            r.account(&old.row, -1);
            *id
        } else {
            let id = r.next;
            r.next = id.checked_add(1).ok_or("No more row IDs available.")?;
            r.count += 1;
            id
        };
        for idx in &r.indexes {
            let from = d.before.as_ref().map(|(_, old)| &old.row[idx.col]);
            let to = d.after.as_ref().map(|new| &new.row[idx.col]);
            if from == to {
                continue;
            }
            if let Some(v) = from {
                self.data.remove(&posting(idx.root, v, id))?;
            }
            if let Some(v) = to {
                self.add_posting(idx, v, id)?;
            }
        }
        let op = if let Some(new) = &d.after {
            r.account(&new.row, 1);
            if d.before.is_none() {
                self.data.insert(&row_key(r.root, id), &new.bytes)?;
                "INSERT"
            } else {
                self.data.put(&row_key(r.root, id), &new.bytes)?;
                "UPDATE"
            }
        } else {
            r.count -= 1;
            self.data.remove(&row_key(r.root, id))?;
            "DELETE"
        };
        self.catalog.tables.insert(d.table.clone(), r);
        if self.catalog.peer.is_some() {
            self.record(stmt)?;
        }
        Ok(QueryResult {
            plan: format!("Paged {op} · {}", d.table),
            affected: 1,
            ..Default::default()
        })
    }
}

impl Disk {
    pub(crate) fn stats(&self) -> CommitStats {
        let w = &self.writers;
        CommitStats {
            transactions: w.transactions.load(Relaxed),
            syncs: w.commits.load(Relaxed),
            grouped_syncs: w.groups.load(Relaxed),
            largest_group: w.largest.load(Relaxed),
        }
    }
    pub(super) fn apply<T>(w: &WriteTransaction, f: impl FnOnce(&mut Tx<'_>) -> Db<T>) -> Db<T> {
        let mut tx = Tx::new(Map::Writer(w.open_table(DATA).map_err(err)?))?;
        let result = f(&mut tx)?;
        tx.data
            .put(CATALOG, &serde_json::to_vec(&*tx.catalog).map_err(err)?)?;
        Ok(result)
    }
    pub(super) fn check_writer(&self) -> Db<()> {
        if self.writers.poisoned.load(Acquire) {
            return Err(
                "Paged writes disabled after a storage failure. Reopen the database.".into(),
            );
        }
        Ok(())
    }
    pub(super) fn complete(&self, w: WriteTransaction, n: usize) -> Db<()> {
        self.check_writer()?;
        if let Err(failure) = w.commit() {
            self.writers.poisoned.store(true, Release);
            return Err(format!(
                "Paged commit failed ({failure}). The transaction outcome is unknown. Reopen and verify before retrying."
            ));
        }
        let stats = &self.writers;
        stats.transactions.fetch_add(n as u64, Relaxed);
        stats.commits.fetch_add(1, Relaxed);
        if n > 1 {
            stats.groups.fetch_add(1, Relaxed);
        }
        stats.largest.fetch_max(n, Relaxed);
        Ok(())
    }
    fn claim(&self) -> Db<Option<WriteTransaction>> {
        self.check_writer()?;
        match self.db.try_begin_write() {
            Ok(w) => Ok(Some(w)),
            Err(redb::TransactionError::WouldBlock) => Ok(None),
            Err(e) => Err(err(e)),
        }
    }
    pub(super) fn submit(&self, stmt: &Statement) -> Db<QueryResult> {
        let statements = std::slice::from_ref(stmt);
        let pending = &self.writers.pending;
        let idle = pending.lock().map_err(|_| LOCK_ERR)?.is_empty();
        if idle && let Some(w) = self.claim()? {
            let result = Self::apply(&w, |tx| {
                tx.require_writable()?;
                let result = tx.execute(statements)?;
                tx.finish_log()?;
                Ok(result)
            })?;
            self.complete(w, 1)?;
            return Ok(result);
        }

        // Drop the read view before joining a group. Missing targets, bulk
        // changes and oversized rows use the ordinary serial execution path.
        let Ok(draft) = self.acquire()?.stage(stmt) else {
            return self.write(|tx| tx.execute(statements));
        };
        let (out, rx) = mpsc::sync_channel(1);
        let leader = {
            let mut queue = pending.lock().map_err(|_| LOCK_ERR)?;
            if queue.len() >= MAX_GROUP {
                drop(queue);
                return self.write(|tx| tx.execute(statements));
            }
            queue.push(Job {
                stmt: stmt.clone(),
                draft,
                out,
            });
            queue.len() == 1
        };
        if leader {
            let w = self.db.begin_write().map_err(err);
            let jobs = std::mem::take(&mut *pending.lock().map_err(|_| LOCK_ERR)?);
            self.drain(w, jobs);
        }
        rx.recv().map_err(|_| "Commit leader stopped.")?
    }

    fn drain(&self, w: Db<WriteTransaction>, jobs: Vec<Job>) {
        let reject = |message: String| {
            for j in &jobs {
                let _ = j.out.send(Err(message.clone()));
            }
        };
        let w = match w {
            Ok(w) => w,
            Err(e) => return reject(e),
        };
        let results = Self::apply(&w, |tx| {
            tx.require_writable()?;
            let mut results = Vec::with_capacity(jobs.len());
            for job in &jobs {
                let out = if tx.current(&job.draft)? {
                    tx.apply_draft(&job.stmt, &job.draft)?
                } else {
                    tx.execute(std::slice::from_ref(&job.stmt))?
                };
                tx.finish_log()?;
                results.push(out);
            }
            Ok(results)
        });
        match results {
            Err(e) => {
                // A failed unique check can occur after partial changes.
                // Retry only once redb has confirmed that nothing committed.
                if let Err(failure) = w.abort() {
                    self.writers.poisoned.store(true, Release);
                    return reject(err(failure));
                }
                if jobs.len() == 1 {
                    return reject(e);
                }
                for job in &jobs {
                    let result = self.write(|tx| tx.execute(std::slice::from_ref(&job.stmt)));
                    let _ = job.out.send(result);
                }
            }
            Ok(results) => {
                if let Err(e) = self.complete(w, jobs.len()) {
                    return reject(e);
                }
                for (job, result) in jobs.iter().zip(results) {
                    let _ = job.out.send(Ok(result));
                }
            }
        }
    }
}

/// A speculative single-row change with no writer lock and no pinned pages.
/// A rejected or completed intent cannot be replayed.
pub struct WriteIntent<'db> {
    disk: &'db Disk,
    item: Option<(Statement, Draft)>,
}

impl Database {
    /// Stage a small single-row INSERT, or UPDATE / DELETE by unique key.
    /// Final uniqueness checks take place at publication.
    pub fn stage_write(&self, sql: &str) -> Db<WriteIntent<'_>> {
        self.stage_batch(&SqlBatch::parse(sql)?)
    }
    /// Use the same validated syntax tree for admission and staging.
    pub fn stage_batch(&self, batch: &SqlBatch) -> Db<WriteIntent<'_>> {
        let disk = self
            .disk
            .as_ref()
            .ok_or("Staging requires Paged storage.")?;
        let [stmt] = batch.statements() else {
            return Err("Stage exactly one statement.".into());
        };
        if !commit::eligible(batch.statements()) {
            return Err("Stage one small INSERT or one unique-key UPDATE / DELETE.".into());
        }
        let draft = disk.acquire()?.stage(stmt)?;
        Ok(WriteIntent {
            disk,
            item: Some((stmt.clone(), draft)),
        })
    }
}
impl WriteIntent<'_> {
    /// None means the publication slot is busy. Retry this intent later.
    /// Once the slot is acquired the durable commit still performs I/O.
    pub fn try_commit(&mut self) -> Db<Option<QueryResult>> {
        if self.item.is_none() {
            return Err("Write intent already consumed.".into());
        }
        let Some(w) = self.disk.claim()? else {
            return Ok(None);
        };
        let (stmt, draft) = self.item.take().unwrap();
        let result = Disk::apply(&w, |tx| {
            tx.require_writable()?;
            if !tx.current(&draft)? {
                return Err(STALE.into());
            }
            let result = tx.apply_draft(&stmt, &draft)?;
            tx.finish_log()?;
            Ok(result)
        })?;
        self.disk.complete(w, 1)?;
        Ok(Some(result))
    }
}
#[cfg(test)]
#[path = "parallel_tests.rs"]
mod tests;
