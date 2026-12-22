//! Opportunistic secondary indexes. These hints never participate in durability,
//! constraint checks or schema discovery. The database lock protects row identity.
use crate::{Database, LOCK_ERR, Value, engine::Table};
use serde::Serialize;
use std::{
    hash::{BuildHasher, RandomState},
    ops::Range,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

const MIN_ROWS: usize = 1_024;
const MAX_ROWS: usize = 1_048_576;
const WARMUP: u8 = 3;
const TRACKED: usize = 8;
const PER_TABLE: usize = 2;
const MAX_BYTES: usize = 64 * 1024 * 1024;
static RESERVED: AtomicUsize = AtomicUsize::new(0);

/// One active in-memory index. Hits count queries, including indexed misses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OptimizationInfo {
    pub table: String,
    pub column: String,
    pub rows: usize,
    pub hits: u64,
}

impl Database {
    /// Currently active automatic indexes, in table and column order.
    pub fn optimization_stats(&self) -> Result<Vec<OptimizationInfo>, String> {
        let inner = self.inner.read().map_err(|_| LOCK_ERR)?;
        let mut stats = Vec::new();
        for (name, table) in &inner.state.tables {
            let cache = table.adaptive.0.lock().map_err(|_| LOCK_ERR)?;
            for entry in &cache.active {
                stats.push(OptimizationInfo {
                    table: name.clone(),
                    column: table.columns[entry.col].name.clone(),
                    rows: entry.index.postings.len(),
                    hits: entry.hits,
                });
            }
        }
        stats.sort_unstable_by(|a, b| (&a.table, &a.column).cmp(&(&b.table, &b.column)));
        Ok(stats)
    }
}

type Posting = (u64, u64); // randomized hash, stable row ID

struct Index {
    hash: RandomState,
    postings: Vec<Posting>,
    reserved: usize,
}

impl Index {
    fn build(table: &Table, col: usize) -> Option<Arc<Self>> {
        let rows = table.rows.len();
        let bytes = rows.checked_mul(size_of::<Posting>())?;
        // A shared ceiling prevents many connections or tables from each
        // consuming the entire budget. No values, including TEXT, are copied.
        #[allow(deprecated)] // Rust 1.90 predates the rename to try_update.
        RESERVED
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
                used.checked_add(bytes).filter(|n| *n <= MAX_BYTES)
            })
            .ok()?;
        let mut index = Self {
            hash: RandomState::new(),
            postings: Vec::new(),
            reserved: bytes,
        };
        index.postings.try_reserve_exact(rows).ok()?;
        for (id, row) in table.rows.iter() {
            index.postings.push((index.hash.hash_one(&row[col]), id));
        }
        // Equal hashes stay in row ID order, preserving scan order and ties.
        index.postings.sort_unstable();
        Some(Arc::new(index))
    }

    fn range(&self, key: &Value) -> Range<usize> {
        let h = self.hash.hash_one(key);
        let first = self.postings.partition_point(|p| p.0 < h);
        let len = self.postings[first..].partition_point(|p| p.0 == h);
        first..first + len
    }
}

impl Drop for Index {
    fn drop(&mut self) {
        RESERVED.fetch_sub(self.reserved, Ordering::Relaxed);
    }
}

struct Active {
    col: usize,
    index: Arc<Index>,
    hits: u64,
}

#[derive(Default)]
struct Cache {
    probes: Vec<(usize, u8)>,
    active: Vec<Active>,
}

#[derive(Default)]
pub(crate) struct Adaptive(Mutex<Cache>);

// State comparison concerns logical content, independent of query history.
impl PartialEq for Adaptive {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}
impl std::fmt::Debug for Adaptive {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Adaptive")
    }
}

/// A candidate cursor is detached from the cache lock. Callers must verify
/// actual values before emitting rows, even for counting or pagination.
pub(crate) struct Candidates {
    pub col: usize,
    index: Arc<Index>,
    range: Range<usize>,
}
impl Candidates {
    pub fn ids(&self) -> impl Iterator<Item = u64> + '_ {
        self.index.postings[self.range.clone()].iter().map(|p| p.1)
    }
}

impl Adaptive {
    pub fn invalidate(&mut self, cols: &[usize]) {
        let cache = self.0.get_mut().unwrap_or_else(|e| e.into_inner());
        cache.probes.retain(|(col, _)| !cols.contains(col));
        cache.active.retain(|entry| !cols.contains(&entry.col));
    }

    /// Called once per mutation under an exclusive database lock, including
    /// undo. A rollback must discard any index learned from uncommitted rows.
    pub fn clear(&mut self) {
        let cache = self.0.get_mut().unwrap_or_else(|e| e.into_inner());
        cache.probes.clear();
        cache.active.clear();
    }

    pub fn observe(&self, col: usize, total: usize, hits: usize) {
        if !(MIN_ROWS..=MAX_ROWS).contains(&total) {
            return;
        }
        let Ok(mut cache) = self.0.try_lock() else {
            return;
        };
        if cache.active.len() >= PER_TABLE || cache.active.iter().any(|a| a.col == col) {
            return;
        }
        if let Some((_, score)) = cache.probes.iter_mut().find(|p| p.0 == col) {
            *score = if hits <= total / 16 {
                score.saturating_add(1)
            } else {
                0
            };
        } else if hits <= total / 16 {
            if cache.probes.len() == TRACKED {
                cache.probes.remove(0);
            }
            cache.probes.push((col, 1));
        }
    }

    pub fn lookup(
        &self,
        table: &Table,
        col: usize,
        key: &Value,
        explain: bool,
    ) -> Option<Candidates> {
        let rows = table.rows.len();
        if !(MIN_ROWS..=MAX_ROWS).contains(&rows) {
            return None;
        }
        // Never queue a SELECT behind an index builder. Another reader may
        // just run a normal scan if the table's advisory latch is busy.
        let mut cache = self.0.try_lock().ok()?;
        let i = if let Some(i) = cache.active.iter().position(|a| a.col == col) {
            i
        } else {
            if explain || cache.active.len() >= PER_TABLE {
                return None;
            }
            let p = cache
                .probes
                .iter()
                .position(|&(k, n)| k == col && n >= WARMUP)?;
            cache.probes.remove(p);
            let index = Index::build(table, col)?;
            cache.active.push(Active {
                col,
                index,
                hits: 0,
            });
            cache.active.len() - 1
        };
        let entry = &mut cache.active[i];
        let range = entry.index.range(key);
        // Skew matters: a popular value can be cheaper to scan even if
        // other values on this same column are selective.
        if range.len() > rows / 16 {
            return None;
        }
        if !explain {
            entry.hits = entry.hits.saturating_add(1);
        }
        Some(Candidates {
            col,
            index: entry.index.clone(),
            range,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{QueryResult, Value::*};
    use std::{fmt::Write as _, time::Instant};

    fn fill(db: &Database, n: usize) {
        let mut sql = String::from(
            "CREATE TABLE t(id INT PRIMARY KEY,k INT,tag TEXT,flag BOOL);INSERT INTO t VALUES ",
        );
        for i in 0..n {
            if i > 0 {
                sql.push(',');
            }
            if i % 128 == 0 {
                write!(sql, "({i},NULL,NULL,true)").unwrap();
            } else {
                write!(sql, "({i},{},'v{}',false)", i % 1000, i % 64).unwrap();
            }
        }
        db.execute(&sql).unwrap();
    }

    fn warm(db: &Database, sql: &str) -> QueryResult {
        for _ in 0..WARMUP {
            db.execute(sql).unwrap();
        }
        let result = db.execute(sql).unwrap();
        assert!(
            result.plan.starts_with("Adaptive Index Seek"),
            "{}",
            result.plan
        );
        result
    }

    #[test]
    fn warmup_and_explain_are_distinct_and_stats_are_per_column() {
        let db = Database::memory();
        fill(&db, 2048);
        let sql = "SELECT id FROM t WHERE k=1";
        let plan = format!("EXPLAIN {sql}");
        for _ in 0..6 {
            assert!(db.execute(&plan).unwrap().plan.contains("Table Scan"));
        }
        for _ in 0..WARMUP {
            assert!(db.execute(sql).unwrap().plan.contains("Table Scan"));
        }
        assert!(db.optimization_stats().unwrap().is_empty());
        let result = db.execute(sql).unwrap();
        assert_eq!(
            result.rows,
            vec![vec![Int(1)], vec![Int(1001)], vec![Int(2001)]]
        );
        assert_eq!(result.plan, db.execute(&plan).unwrap().plan);
        assert_eq!(
            db.optimization_stats().unwrap(),
            vec![OptimizationInfo {
                table: "t".into(),
                column: "k".into(),
                rows: 2048,
                hits: 1
            }]
        );
        assert!(db.schema().unwrap().tables[0].indexes.is_empty());
        assert_eq!(
            db.execute("SELECT id FROM t WHERE k=2.0 LIMIT 1 OFFSET 1")
                .unwrap()
                .rows,
            vec![vec![Int(1002)]]
        );
        assert_eq!(
            db.execute("SELECT count(*) FROM t WHERE k IS NULL")
                .unwrap()
                .rows,
            vec![vec![Int(16)]]
        );
        assert!(
            db.execute("SELECT * FROM t WHERE k=NULL")
                .unwrap()
                .rows
                .is_empty()
        );
        assert!(
            db.execute("SELECT * FROM t WHERE k=1.5")
                .unwrap()
                .rows
                .is_empty()
        );
        let q = db
            .prepare("SELECT id FROM t WHERE ?=k ORDER BY id DESC LIMIT 1")
            .unwrap();
        let ordered = q.execute(&db, &[Int(3)]).unwrap();
        assert_eq!(ordered.rows, vec![vec![Int(2003)]]);
        assert!(ordered.plan.starts_with("Index Scan"));
        assert_eq!(db.optimization_stats().unwrap()[0].hits, 4);
        let prepared = db.prepare("SELECT id FROM t WHERE ?=k LIMIT 1").unwrap();
        assert_eq!(
            prepared.execute(&db, &[Int(3)]).unwrap().rows,
            vec![vec![Int(3)]]
        );
        assert_eq!(db.optimization_stats().unwrap()[0].hits, 5);
    }

    #[test]
    fn adaptive_results_match_scan_with_nulls_skew_and_limits() {
        let db = Database::memory();
        fill(&db, 2048);
        for _ in 0..6 {
            db.execute("SELECT id FROM t WHERE flag=false").unwrap();
        }
        assert!(db.optimization_stats().unwrap().is_empty());
        warm(&db, "SELECT id FROM t WHERE flag=true");
        assert!(
            db.execute("SELECT id FROM t WHERE flag=false")
                .unwrap()
                .plan
                .contains("Table Scan")
        );
        let sql = "SELECT count(*),sum(id) FROM t WHERE tag IS NULL";
        let initial = db.execute(sql).unwrap();
        assert_eq!(warm(&db, sql).rows, initial.rows);
        for predicate in ["tag='v17'", "tag IS NULL", "tag='unknown'"] {
            for suffix in ["", " ORDER BY id DESC", " LIMIT 3 OFFSET 4"] {
                let query = format!("SELECT id,tag FROM t WHERE {predicate}");
                let hot = db.execute(&format!("{query}{suffix}")).unwrap();
                let plain = db.execute(&format!("{query} AND 1=1{suffix}")).unwrap();
                assert_eq!(hot.rows, plain.rows);
            }
        }
        for _ in 0..6 {
            db.execute("SELECT id FROM t WHERE k=2").unwrap();
        }
        assert_eq!(db.optimization_stats().unwrap().len(), PER_TABLE);
    }

    #[test]
    fn mutations_rollback_and_recreated_tables_never_reuse_stale_ids() {
        let db = Database::memory();
        fill(&db, 2048);
        let q = "SELECT id FROM t WHERE k=1";
        let before = warm(&db, q);
        db.execute("UPDATE t SET k=9 WHERE id=1").unwrap();
        assert!(db.optimization_stats().unwrap().is_empty());
        assert_eq!(warm(&db, q).rows.len(), 2);
        db.execute("DELETE FROM t WHERE id=1001").unwrap();
        assert_eq!(warm(&db, q).rows, vec![vec![Int(2001)]]);
        db.execute("INSERT INTO t VALUES (9000,1,'z',true)")
            .unwrap();
        let committed = warm(&db, q);
        assert_eq!(committed.rows, vec![vec![Int(2001)], vec![Int(9000)]]);
        let batch = format!(
            "UPDATE t SET k=0 WHERE id=9000;{}",
            format!("{q};").repeat(5)
        );
        db.execute(&format!("BEGIN;{batch}ROLLBACK")).unwrap();
        assert!(db.optimization_stats().unwrap().is_empty());
        assert_eq!(warm(&db, q).rows, committed.rows);
        assert!(
            db.execute(&format!("{batch}INSERT INTO missing VALUES(1)"))
                .is_err()
        );
        assert!(db.optimization_stats().unwrap().is_empty());
        assert_eq!(warm(&db, q).rows, committed.rows);
        db.execute("CREATE INDEX permanent ON t(k)").unwrap();
        assert!(db.optimization_stats().unwrap().is_empty());
        assert!(db.execute(q).unwrap().plan.starts_with("Index Seek"));
        db.execute("DROP INDEX permanent; DROP TABLE t").unwrap();
        fill(&db, 2048);
        assert_eq!(db.execute(q).unwrap().rows, before.rows);
    }

    #[test]
    fn existing_files_warm_on_demand_without_log_or_schema_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("existing.oxdb");
        fill(&Database::create(&path).unwrap(), 2048);
        let bytes = std::fs::read(&path).unwrap();
        for _ in 0..2 {
            let db = Database::open_existing(&path).unwrap();
            assert!(db.optimization_stats().unwrap().is_empty());
            warm(&db, "SELECT * FROM t WHERE k=11");
            assert!(db.schema().unwrap().tables[0].indexes.is_empty());
        }
        assert_eq!(std::fs::read(path).unwrap(), bytes);
    }

    #[test]
    #[ignore = "Release benchmark, run separately with --ignored --nocapture"]
    fn adaptive_benchmark() {
        let db = Database::memory();
        fill(&db, 100_000);
        let query = db.prepare("SELECT id,k FROM t WHERE k=?").unwrap();
        let measure = |key: i64| {
            let start = Instant::now();
            let result = query.execute(&db, &[Int(key)]).unwrap();
            let elapsed = start.elapsed();
            let expected: Vec<_> = (0..100)
                .map(|i| key + i * 1000)
                .filter(|id| id % 128 != 0)
                .map(|id| vec![Int(id), Int(key)])
                .collect();
            assert_eq!(result.rows, expected);
            (elapsed, result.plan)
        };
        let mut cold = Vec::new();
        let mut warm = Vec::new();
        for n in 0..256 {
            db.inner
                .write()
                .unwrap()
                .state
                .tables
                .get_mut("t")
                .unwrap()
                .adaptive
                .clear();
            let (elapsed, plan) = measure(n * 37 % 1000);
            assert!(plan.starts_with("Table Scan"));
            cold.push(elapsed);
        }
        for _ in 1..WARMUP {
            measure(7);
        }
        let (build, plan) = measure(8);
        assert!(plan.starts_with("Adaptive Index Seek"));
        for n in 0..256 {
            let (elapsed, plan) = measure(n * 37 % 1000);
            assert!(plan.starts_with("Adaptive Index Seek"));
            warm.push(elapsed);
        }
        cold.sort_unstable();
        warm.sort_unstable();
        println!(
            "100,000 rows, 256 paired keys. Scan p50 {:?}, p95 {:?}. Build + first lookup {:?}. Adaptive p50 {:?}, p95 {:?}.",
            cold[127], cold[243], build, warm[127], warm[243]
        );
    }
}
