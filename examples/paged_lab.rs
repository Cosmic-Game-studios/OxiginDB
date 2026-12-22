//! Fixed SQL workload for benchmarks/paged/measure.ps1.
//! Populate creates a new file. Read runs in a fresh process against that fixture.
use oxigindb::{Database, QueryResult, Value};
use serde_json::json;
use std::fmt::Write as _;
use std::io::{self, Write};
use std::path::Path;
use std::time::{Duration, Instant};

const MIB: usize = 1 << 20;
const ROWS: usize = 192 * 1024;
const WIDTH: usize = 1024;
const BATCH: usize = 256;
const RANGE: &str = "SELECT id, reading, payload FROM readings \
                     WHERE id >= 180000 AND id < 180032 ORDER BY id LIMIT 32";
const SUM: &str = "SELECT SUM(reading) FROM readings";
const SCAN: &str = "SELECT SUM(reading) FROM readings WHERE reading >= 0";
const USAGE: &str = "paged_lab <populate|read> <classic|paged4|paged16> <fixture.oxdb> [--sync]";
type Result<T> = std::result::Result<T, String>;

fn reading(id: usize) -> i64 {
    ((id * 17 + 3) % 4096) as i64
}

fn payload(id: usize) -> String {
    let mut x = id as u32 + 1;
    let mut text = String::with_capacity(WIDTH);
    for _ in 0..WIDTH {
        x = x.wrapping_mul(1664525).wrapping_add(1013904223);
        text.push(char::from(b'a' + (x >> 24) as u8 % 26));
    }
    text
}

fn populate(db: &Database, rows: usize) -> Result<()> {
    assert!(rows.is_multiple_of(BATCH));
    db.execute("CREATE TABLE readings(id INTEGER PRIMARY KEY, reading INT, payload TEXT)")?;
    let mut sql = String::with_capacity(BATCH * (WIDTH + 40));
    for start in (0..rows).step_by(BATCH) {
        sql.clear();
        sql.push_str("INSERT INTO readings VALUES ");
        for id in start..start + BATCH {
            if id != start {
                sql.push(',');
            }
            write!(sql, "({id},{},'{}')", reading(id), payload(id)).unwrap();
        }
        assert_eq!(db.execute(&sql)?.affected, BATCH);
    }
    Ok(())
}

fn timed(db: &Database, sql: &str) -> Result<(QueryResult, Duration)> {
    let start = Instant::now();
    let result = db.execute(sql)?;
    Ok((result, start.elapsed()))
}

struct Reporter<'a> {
    path: &'a Path,
    sync: bool,
}

impl Reporter<'_> {
    // The Windows sampler acknowledges each completed stage over stdin.
    // This keeps even very short runs alive until the counters are collected.
    fn stage(&self, name: &str, time: Duration, plan: &str, checked: Option<i64>) -> Result<()> {
        let bytes = self.path.metadata().map_err(|e| e.to_string())?.len();
        println!(
            "{}",
            json!({
                "stage": name, "elapsed_ns": time.as_nanos(), "file_bytes": bytes,
                "plan": plan, "checked": checked
            })
        );
        if self.sync {
            io::stdout().flush().map_err(|e| e.to_string())?;
            let mut line = String::new();
            io::stdin()
                .read_line(&mut line)
                .map_err(|e| e.to_string())?;
            if line.trim() != "next" {
                return Err("Missing measurement acknowledgement.".into());
            }
        }
        Ok(())
    }
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if !(args.len() == 3 || (args.len() == 4 && args[3] == "--sync")) {
        return Err(USAGE.into());
    }
    let cache = match args[1].as_str() {
        "classic" => None,
        "paged4" => Some(4 * MIB),
        "paged16" => Some(16 * MIB),
        _ => return Err(USAGE.into()),
    };
    let path = Path::new(&args[2]);
    let report = Reporter {
        path,
        sync: args.len() == 4,
    };
    let start = Instant::now();
    let db = match (args[0].as_str(), cache) {
        ("populate", None) => Database::create(path)?,
        ("populate", Some(n)) => Database::create_paged(path, n)?,
        ("read", None) => Database::open_existing(path)?,
        ("read", Some(n)) => Database::open_paged(path, n)?,
        _ => return Err(USAGE.into()),
    };
    let open = start.elapsed();
    assert_eq!(db.is_paged(), cache.is_some());
    assert_eq!(db.cache_bytes(), cache);
    if args[0] == "populate" {
        populate(&db, ROWS)?;
        drop(db);
        return report.stage("populate", start.elapsed(), "", Some(ROWS as i64));
    }
    report.stage("reopen", open, "", None)?;

    let (count, time) = timed(&db, "SELECT COUNT(*) FROM readings")?;
    assert_eq!(count.rows, [vec![Value::Int(ROWS as i64)]]);
    report.stage("count", time, &count.plan, Some(ROWS as i64))?;

    let (page, time) = timed(&db, RANGE)?;
    assert_eq!(page.rows.len(), 32);
    for (offset, row) in page.rows.iter().enumerate() {
        let id = 180000 + offset;
        assert_eq!(row[0], Value::Int(id as i64));
        assert_eq!(row[1], Value::Int(reading(id)));
        assert_eq!(row[2], Value::Text(payload(id)));
    }
    report.stage("range", time, &page.plan, Some(page.rows.len() as i64))?;
    drop(page);

    let expected = (0..ROWS).map(reading).sum::<i64>();
    // The filter matches every row. Paged must scan the unindexed field,
    // while Classic can reuse statistics built for the preceding sum.
    for (stage, sql) in [("sum", SUM), ("scan", SCAN)] {
        let (sum, time) = timed(&db, sql)?;
        assert_eq!(sum.rows, [vec![Value::Int(expected)]]);
        report.stage(stage, time, &sum.plan, Some(expected))?;
    }

    let start = Instant::now();
    drop(db);
    report.stage("close", start.elapsed(), "", None)
}

#[test]
fn small_paged_fixture() -> Result<()> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let path = dir.path().join("small.oxdb");
    let rows = BATCH * 2;
    populate(&Database::create_paged(&path, 4 * MIB)?, rows)?;
    let db = Database::open_paged(&path, 16 * MIB)?;
    assert_eq!(db.cache_bytes(), Some(16 * MIB));
    let stats = db.execute("SELECT COUNT(*), SUM(reading) FROM readings")?;
    let expected = Value::Int((0..rows).map(reading).sum());
    assert_eq!(
        stats.rows,
        [vec![Value::Int(rows as i64), expected.clone()]]
    );
    for sql in [SUM, SCAN] {
        assert_eq!(db.execute(sql)?.rows, [vec![expected.clone()]]);
    }
    let page = db.execute("SELECT payload FROM readings WHERE id >= 480 ORDER BY id LIMIT 32")?;
    assert_eq!(page.rows.len(), 32);
    assert_eq!(page.rows[31][0], Value::Text(payload(511)));
    Ok(())
}
