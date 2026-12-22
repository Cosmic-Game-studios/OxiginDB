//! Group commit for small, overlapping file-backed SQL writes. The first
//! waiter becomes the leader. While it waits for the database write lock,
//! other writers can join it. No timer, worker thread or extra fsync on the
//! uncontended path. Never wait for the database while holding the queue.
use crate::{
    CommitStats, Database, Expr, Inner, LOCK_ERR, Op, Operand, QueryResult, Statement, Value,
};
use std::sync::{Mutex, TryLockError, mpsc};

const MAX_GROUP: usize = 32;
const MAX_INPUT: usize = 64 * 1024;
type Reply = Result<QueryResult, String>;

#[derive(Default)]
pub(crate) struct Queue(Mutex<Vec<Job>>);
struct Job {
    batch: Vec<Statement>,
    reply: mpsc::SyncSender<Reply>,
}

impl Database {
    /// Successful durable commits since open. An in-memory database never
    /// writes log frames, so its counters stay at zero.
    pub fn commit_stats(&self) -> Result<CommitStats, String> {
        if let Some(disk) = &self.disk {
            return Ok(disk.stats());
        }
        let inner = self.inner.read().map_err(|_| LOCK_ERR)?;
        Ok(inner
            .wal
            .as_ref()
            .map_or_else(CommitStats::default, |wal| wal.stats))
    }
}

pub(crate) fn point(filter: &Option<Expr>) -> Option<(&str, &Value)> {
    match filter.as_ref()? {
        Expr::Compare(Operand::Column(col), Op::Eq, Operand::Literal(v))
        | Expr::Compare(Operand::Literal(v), Op::Eq, Operand::Column(col)) => Some((col, v)),
        _ => None,
    }
}

fn size(v: &Value) -> usize {
    size_of::<Value>()
        + if let Value::Text(text) = v {
            text.len()
        } else {
            0
        }
}

// Bound the additional memory held in the follower queue. Multi-row DML,
// reads mixed with writes and schema changes can still commit independently.
pub(crate) fn eligible(batch: &[Statement]) -> bool {
    if batch.len() > 16 {
        return false;
    }
    let mut budget = MAX_INPUT;
    for stmt in batch {
        let bytes = match stmt {
            Statement::Insert {
                table,
                columns,
                rows,
            } if rows.len() <= 256 && columns.len() <= 1024 => {
                let mut n = table.len()
                    + columns
                        .iter()
                        .map(|s| s.len() + size_of::<String>())
                        .sum::<usize>();
                for row in rows {
                    if row.len() > 1024 {
                        return false;
                    }
                    n += size_of::<crate::Row>() + row.iter().map(size).sum::<usize>();
                    if n > budget {
                        return false;
                    }
                }
                n
            }
            Statement::Update {
                table,
                assignments,
                filter,
            } if assignments.len() <= 256 => {
                let Some((col, v)) = point(filter) else {
                    return false;
                };
                table.len()
                    + col.len()
                    + size(v)
                    + assignments
                        .iter()
                        .map(|(name, v)| name.len() + size_of::<String>() + size(v))
                        .sum::<usize>()
            }
            Statement::Delete { table, filter } => {
                let Some((col, v)) = point(filter) else {
                    return false;
                };
                table.len() + col.len() + size(v)
            }
            _ => return false,
        };
        let Some(left) = budget.checked_sub(bytes) else {
            return false;
        };
        budget = left;
    }
    true
}

impl Queue {
    pub(crate) fn execute(&self, db: &Database, batch: &[Statement]) -> Reply {
        // Do not let a writer repeatedly reacquire an unfair OS lock
        // ahead of a leader already waiting to drain its followers.
        let mut pending = self.0.lock().map_err(|_| LOCK_ERR)?;
        if pending.is_empty() {
            match db.inner.try_write() {
                Ok(mut guard) => {
                    drop(pending);
                    return Database::execute_locked(&mut guard, batch, false);
                }
                Err(TryLockError::Poisoned(_)) => return Err(LOCK_ERR.into()),
                Err(TryLockError::WouldBlock) => {}
            }
        }
        let direct = || {
            let mut inner = db.inner.write().map_err(|_| LOCK_ERR)?;
            Database::execute_locked(&mut inner, batch, false)
        };
        if pending.len() >= MAX_GROUP || !eligible(batch) {
            drop(pending);
            return direct();
        }
        let (reply, receiver) = mpsc::sync_channel(1);
        pending.push(Job {
            batch: batch.to_vec(),
            reply,
        });
        let leader = pending.len() == 1;
        drop(pending);
        if leader {
            // Drain even on poison: closing each sender releases its caller.
            let lock = db.inner.write();
            let jobs = std::mem::take(&mut *self.0.lock().unwrap_or_else(|e| e.into_inner()));
            if let Ok(mut inner) = lock {
                process(&mut inner, jobs);
            }
        }
        receiver.recv().unwrap_or_else(|_| Err(LOCK_ERR.into()))
    }
}

fn touches_one_key(inner: &Inner, stmt: &Statement) -> bool {
    match stmt {
        Statement::Insert { .. } => true,
        Statement::Delete { table, filter } | Statement::Update { table, filter, .. } => {
            let Some(t) = inner.state.tables.get(table) else {
                return false;
            };
            let Some((name, _)) = point(filter) else {
                return false;
            };
            t.primary.is_some_and(|pk| t.columns[pk].name == name)
        }
        _ => false,
    }
}

fn process(inner: &mut Inner, jobs: Vec<Job>) {
    // Re-check the current schema under the lock. A syntactic equality
    // filter can affect the whole relation unless it uses a primary key.
    if jobs.len() == 1
        || !jobs
            .iter()
            .all(|job| job.batch.iter().all(|s| touches_one_key(inner, s)))
    {
        for job in jobs {
            let _ = job
                .reply
                .send(Database::execute_locked(inner, &job.batch, false));
        }
        return;
    }
    let mut undo = Vec::new();
    let mut responses = Vec::with_capacity(jobs.len());
    let mut frames = Vec::with_capacity(jobs.len());
    for job in &jobs {
        // A later job sees earlier successful writes in queue order. Failure
        // rewinds that job only. Its response must also wait for durability:
        // a rejected duplicate can depend on an earlier provisional insert.
        match Database::apply_batch(inner, &job.batch) {
            Ok((result, changes)) => {
                undo.extend(changes);
                frames.push(job.batch.as_slice());
                responses.push(Ok(result));
            }
            Err(error) => responses.push(Err(error)),
        }
    }
    let wal = inner
        .wal
        .as_mut()
        .expect("Only file-backed writes can queue");
    if let Err(error) = wal.append_group(&frames) {
        inner.state.rollback(undo);
        for job in jobs {
            let _ = job.reply.send(Err(error.clone()));
        }
    } else {
        for (job, result) in jobs.into_iter().zip(responses) {
            let _ = job.reply.send(result);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Value::Int;
    use std::{
        thread,
        time::{Duration, Instant},
    };

    // Hold a shared guard until each worker has joined the same queue.
    // Wait with a deadline, not sleeps or assumptions about scheduling.
    fn queued(db: &Database, sql: &[&str]) -> Vec<Reply> {
        thread::scope(|scope| {
            let read = db.inner.read().unwrap();
            let queue = &db.pending.as_ref().unwrap().0;
            let deadline = Instant::now() + Duration::from_secs(10);
            let mut workers = Vec::new();
            for statement in sql {
                workers.push(scope.spawn(move || db.execute(statement)));
                while queue.lock().unwrap().len() < workers.len() {
                    assert!(Instant::now() < deadline, "writer did not join the queue");
                    thread::yield_now()
                }
            }
            assert!(workers.iter().all(|w| !w.is_finished()));
            drop(read);
            workers.into_iter().map(|w| w.join().unwrap()).collect()
        })
    }

    #[test]
    fn one_barrier_separate_results_and_replay_boundaries() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("writers.oxdb");
        let db = Database::create(&file).unwrap();
        db.execute("CREATE TABLE t(id INT PRIMARY KEY,n INT);CREATE UNIQUE INDEX unique_n ON t(n)")
            .unwrap();
        let replies = queued(
            &db,
            &[
                "INSERT INTO t VALUES(1,11),(2,22)",
                "INSERT INTO t VALUES(3,33);INSERT INTO t VALUES(4,22)",
                "INSERT INTO t VALUES(3,333)",
                "UPDATE t SET n=111 WHERE id=1",
                "DELETE FROM t WHERE id=2",
                "INSERT INTO t VALUES(4,22)",
            ],
        );
        assert_eq!(
            replies.iter().map(Result::is_ok).collect::<Vec<_>>(),
            [true, false, true, true, true, true]
        );
        assert_eq!(replies[0].as_ref().unwrap().affected, 2);
        assert!(replies[1].as_ref().unwrap_err().contains("Duplicate"));
        assert_eq!(
            db.commit_stats().unwrap(),
            CommitStats {
                transactions: 6,
                syncs: 2,
                grouped_syncs: 1,
                largest_group: 5
            }
        );
        let sql = "SELECT * FROM t ORDER BY id";
        let expected = vec![
            vec![Int(1), Int(111)],
            vec![Int(3), Int(333)],
            vec![Int(4), Int(22)],
        ];
        assert_eq!(db.execute(sql).unwrap().rows, expected);
        drop(db);
        let reopened = Database::open_existing(&file).unwrap();
        assert_eq!(reopened.execute(sql).unwrap().rows, expected);
        assert_eq!(reopened.commit_stats().unwrap(), CommitStats::default());
    }

    #[test]
    fn failed_log_publish_rewinds_group_and_frees_all_waiters() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("fail.oxdb");
        let db = Database::create(&file).unwrap();
        db.execute("CREATE TABLE t(id INT PRIMARY KEY,n INT);INSERT INTO t VALUES(1,1)")
            .unwrap();
        db.inner
            .write()
            .unwrap()
            .wal
            .as_mut()
            .unwrap()
            .inject_stale_offset();
        let replies = queued(
            &db,
            &[
                "INSERT INTO t VALUES(2,2)",
                "UPDATE t SET n=3 WHERE id=2",
                "DELETE FROM t WHERE id=1",
                "INSERT INTO t VALUES(1,9)",
            ],
        );
        assert!(
            replies
                .iter()
                .all(|r| r.as_ref().unwrap_err().contains("size changed"))
        );
        assert!(
            db.execute("INSERT INTO t VALUES(8,8)")
                .unwrap_err()
                .contains("disabled")
        );
        let sql = "SELECT * FROM t";
        assert_eq!(db.execute(sql).unwrap().rows, [vec![Int(1), Int(1)]]);
        assert_eq!(db.commit_stats().unwrap().transactions, 1);
        drop(db);
        assert_eq!(
            Database::open_existing(file)
                .unwrap()
                .execute(sql)
                .unwrap()
                .rows,
            [vec![Int(1), Int(1)]]
        );
    }

    #[test]
    fn non_primary_equality_and_large_inputs_stay_independent() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::create(dir.path().join("other.oxdb")).unwrap();
        db.execute("CREATE TABLE t(id INT PRIMARY KEY,n INT);INSERT INTO t VALUES(1,1),(2,1)")
            .unwrap();
        let replies = queued(
            &db,
            &["UPDATE t SET n=3 WHERE n=1", "INSERT INTO t VALUES(3,1)"],
        );
        assert_eq!(replies[0].as_ref().unwrap().affected, 2);
        assert_eq!(db.commit_stats().unwrap().syncs, 3);
        assert!(!eligible(&crate::parser::parse("DELETE FROM t").unwrap()));
        assert!(!eligible(
            &crate::parser::parse(&format!(
                "INSERT INTO t VALUES(4,'{}')",
                "x".repeat(MAX_INPUT)
            ))
            .unwrap()
        ));
    }
}
