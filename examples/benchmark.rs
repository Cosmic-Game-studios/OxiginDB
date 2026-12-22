//! Reproducible, checked, in-process measurements on a fresh database per run.
//! Run with: cargo run --release --no-default-features --example benchmark

use oxigindb::{Database, QueryResult, Value};
use std::fmt::Write;
use std::time::{Duration, Instant};

const ROWS: usize = 100_000;
const SENSORS: usize = 1_000;
const READS: usize = 100_000;
const LOOKUPS: usize = 10_000;
const FILTERS: usize = 128;
const SINGLE_WRITES: usize = 32;

fn reading(id: usize) -> usize {
    (id * 17 + 3) % 4096
}

fn insert(ids: std::ops::Range<usize>) -> String {
    let mut sql = String::with_capacity(ids.len() * 24 + 32);
    sql.push_str("INSERT INTO readings VALUES ");
    for (n, id) in ids.enumerate() {
        if n > 0 {
            sql.push(',');
        }
        write!(&mut sql, "({id},{},{},'ok')", id % SENSORS, reading(id)).unwrap();
    }
    sql
}

// Fixed seed and order so the indexed and unindexed trials use the same keys.
fn keys(limit: usize) -> impl Iterator<Item = usize> {
    let mut state = 0x1357_2468_u32;
    std::iter::from_fn(move || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        Some(state as usize % limit)
    })
}

fn timed(db: &Database, sql: &str) -> Result<(QueryResult, Duration), String> {
    let start = Instant::now();
    let result = db.execute(sql)?;
    Ok((result, start.elapsed()))
}

fn report(name: &str, samples: &mut [Duration]) {
    samples.sort_unstable();
    let micros =
        |p: usize| samples[(p * samples.len()).div_ceil(100) - 1].as_secs_f64() * 1_000_000.0;
    println!(
        "{name:<26} P50 {:>9.2} µs   P95 {:>9.2} µs",
        micros(50),
        micros(95)
    );
}

fn check_point(result: &QueryResult, id: usize) {
    assert_eq!(result.rows.len(), 1);
    assert_eq!(result.rows[0], [Value::Int(reading(id) as i64)]);
}

fn points(
    label: &str,
    queries: &[(usize, String)],
    execute: impl Fn(usize, &str) -> Result<QueryResult, String>,
) -> Result<(), String> {
    let mut samples = Vec::with_capacity(LOOKUPS);
    for (i, (id, sql)) in queries.iter().take(500 + LOOKUPS).enumerate() {
        let start = Instant::now();
        let result = execute(*id, sql)?;
        let elapsed = start.elapsed();
        check_point(&result, *id);
        if i == 0 {
            println!("{label:<26} {}", result.plan);
        }
        if i >= 500 {
            samples.push(elapsed);
        }
    }
    report(label, &mut samples);
    Ok(())
}

fn filters(db: &Database, label: &str, expected: &str) -> Result<(), String> {
    let mut samples = Vec::with_capacity(FILTERS);
    // A compound predicate forces the scan control without mutating the
    // database. The isolated benchmark in optimize.rs uses identical SQL.
    let tail = if expected == "Table Scan" {
        " AND 1=1"
    } else {
        ""
    };
    for (i, sensor) in keys(SENSORS).take(8 + FILTERS).enumerate() {
        let sql = format!("SELECT id, val FROM readings WHERE sensor = {sensor}{tail}");
        let (mut result, elapsed) = timed(db, &sql)?;
        if i == 8 {
            println!("{label:<26} {}", result.plan);
        }
        if i >= 8 {
            assert!(
                result.plan.starts_with(expected),
                "Unexpected plan: {}",
                result.plan
            );
            samples.push(elapsed);
        }
        // SQL does not require the two paths to return rows in the same order.
        result.rows.sort_unstable();
        assert_eq!(result.rows.len(), ROWS / SENSORS);
        for (row, id) in result.rows.iter().zip((sensor..ROWS).step_by(SENSORS)) {
            assert_eq!(
                row.as_slice(),
                [Value::Int(id as i64), Value::Int(reading(id) as i64)]
            );
        }
    }
    report(label, &mut samples);
    Ok(())
}

fn throughput(db: &Database, queries: &[(usize, String)], readers: usize) -> Result<(), String> {
    let start = Instant::now();
    std::thread::scope(|scope| {
        let threads: Vec<_> = queries
            .chunks(queries.len().div_ceil(readers))
            .map(|part| {
                scope.spawn(move || {
                    for (id, sql) in part {
                        check_point(&db.execute(sql)?, *id);
                    }
                    Ok::<_, String>(())
                })
            })
            .collect();
        for thread in threads {
            thread.join().expect("Reader thread terminated")?;
        }
        Ok::<_, String>(())
    })?;
    let rate = queries.len() as f64 / start.elapsed().as_secs_f64();
    println!("{readers} reader thread(s)         {rate:.0} queries/s");
    Ok(())
}

fn trial() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let path = dir.path().join("benchmark.oxdb");
    {
        let db = Database::open(&path)?;
        db.execute("CREATE TABLE readings (id INTEGER PRIMARY KEY, sensor INTEGER NOT NULL, val INTEGER NOT NULL, status TEXT NOT NULL)")?;
        let (result, elapsed) = timed(&db, &insert(0..ROWS))?;
        assert_eq!(result.affected, ROWS);
        println!(
            "INSERT {ROWS} rows         {:.2} ms, {:.0} rows/s",
            elapsed.as_secs_f64() * 1000.0,
            ROWS as f64 / elapsed.as_secs_f64()
        );
    }
    let size = path.metadata().map_err(|e| e.to_string())?.len();
    let start = Instant::now();
    let db = Database::open(&path)?;
    let reopen = start.elapsed();
    println!(
        "Reopen WAL                 {:.2} ms, {size} bytes",
        reopen.as_secs_f64() * 1000.0
    );
    let count = db.execute("SELECT COUNT(*) FROM readings")?;
    assert_eq!(count.rows, [vec![Value::Int(ROWS as i64)]]);

    let queries: Vec<_> = keys(ROWS)
        .take(READS)
        .map(|id| (id, format!("SELECT val FROM readings WHERE id = {id}")))
        .collect();
    points("Primary key", &queries, |_, sql| db.execute(sql))?;
    let prepared = db.prepare("SELECT val FROM readings WHERE id = ?")?;
    points("Prepared primary key", &queries, |id, _| {
        prepared.execute(&db, &[Value::Int(id as i64)])
    })?;
    filters(&db, "Table scan control", "Table Scan")?;
    filters(&db, "Warm automatic index", "Adaptive Index Seek")?;
    let (_, build) = timed(&db, "CREATE INDEX by_sensor ON readings(sensor)")?;
    println!(
        "Build secondary index      {:.2} ms",
        build.as_secs_f64() * 1000.0
    );
    filters(&db, "With secondary index", "Index Seek")?;
    throughput(&db, &queries, 1)?;
    throughput(&db, &queries, 4)?;
    let mut writes = Vec::with_capacity(SINGLE_WRITES);
    for id in ROWS..ROWS + SINGLE_WRITES {
        let (result, elapsed) = timed(&db, &insert(id..id + 1))?;
        assert_eq!(result.affected, 1);
        writes.push(elapsed);
    }
    report("Single INSERT", &mut writes);
    drop(db);
    let db = Database::open(&path)?;
    let count = db.execute("SELECT COUNT(*) FROM readings")?;
    assert_eq!(
        count.rows,
        [vec![Value::Int((ROWS + SINGLE_WRITES) as i64)]]
    );
    let last = ROWS + SINGLE_WRITES - 1;
    // Replayed secondary index must also include rows added after it was built.
    let sql = format!(
        "SELECT id, val, status FROM readings WHERE sensor = {} ORDER BY id DESC LIMIT 1",
        last % SENSORS
    );
    assert_eq!(
        db.execute(&sql)?.rows,
        [vec![
            Value::Int(last as i64),
            Value::Int(reading(last) as i64),
            Value::Text("ok".into())
        ]]
    );
    Ok(())
}

fn main() -> Result<(), String> {
    if cfg!(debug_assertions) {
        eprintln!("Debug build detected. Use --release for comparable timings.");
    }
    for run in 1..=3 {
        println!("\nOxiginDB {} · Trial {run}/3", oxigindb::RELEASE);
        trial()?;
    }
    println!("\nAll three trials and result checks passed.");
    Ok(())
}
