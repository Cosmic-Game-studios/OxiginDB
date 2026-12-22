//! Fixed, checked workloads. This example also compiles against v0.2.0.
//! cargo run --release --locked --no-default-features --example engine_lab
use oxigindb::{Database, QueryResult, Value::Int};
use std::fmt::Write as _;
use std::time::{Duration, Instant};

const N: usize = 100_000;
const GROUPS: usize = 1_000;
const DOCUMENTS: usize = 8192;
const DIMS: usize = 384;
type Result<T> = std::result::Result<T, String>;

fn report(name: &str, samples: &mut [Duration], plan: &str) {
    samples.sort_unstable();
    let us = |p: usize| samples[(p * samples.len()).div_ceil(100) - 1].as_secs_f64() * 1e6;
    println!(
        "{name},{},{:.4},{:.4},{plan}",
        samples.len(),
        us(50),
        us(95)
    );
}

fn measured<T>(f: impl FnOnce() -> Result<T>) -> Result<(T, Duration)> {
    let start = Instant::now();
    let result = f()?;
    Ok((result, start.elapsed()))
}
fn workload(
    db: &Database,
    name: &str,
    sql: &str,
    iterations: usize,
    check: impl Fn(&QueryResult),
) -> Result<()> {
    let q = db.prepare(sql)?;
    let mut samples = Vec::with_capacity(iterations);
    for i in 0..iterations + 3 {
        let (r, t) = measured(|| q.execute(db, &[]))?;
        check(&r);
        if i >= 3 {
            samples.push(t)
        }
        if i == iterations + 2 {
            report(name, &mut samples, &r.plan);
        }
    }
    Ok(())
}

fn queries(db: &Database) -> Result<()> {
    let point = db.prepare("SELECT reading FROM sample WHERE id=?")?;
    let mut key = 7_u64;
    let mut samples = Vec::new();
    for _ in 0..40 {
        let start = Instant::now();
        for _ in 0..1000 {
            key = key.wrapping_mul(6364136223846793005).wrapping_add(1);
            let id = ((key >> 24) % N as u64) as i64;
            let r = point.execute(db, &[Int(id)])?;
            assert_eq!(r.rows[0][0], Int((id * 17 + 3) % 4096));
        }
        samples.push(start.elapsed() / 1000);
    }
    report("prepared_primary", &mut samples, "mean of 1000 per sample");
    workload(
        db,
        "primary_page",
        "SELECT id FROM sample WHERE id >= 99880 ORDER BY id LIMIT 20 OFFSET 8",
        40,
        |r| {
            assert_eq!(r.rows.len(), 20);
            for (i, row) in r.rows.iter().enumerate() {
                assert_eq!(row[0], Int(i as i64 + 99888))
            }
        },
    )?;
    workload(
        db,
        "secondary_page",
        "SELECT id FROM sample WHERE sensor >= 900 AND sensor < 912 ORDER BY sensor DESC LIMIT 25 OFFSET 90",
        40,
        |r| {
            assert_eq!(r.rows.len(), 25);
            for (i, row) in r.rows.iter().enumerate() {
                let j = i + 90;
                assert_eq!(row[0], Int((911 - j / 100 + 1000 * (j % 100)) as i64));
            }
        },
    )?;
    workload(
        db,
        "range_count",
        "SELECT COUNT(*) FROM sample WHERE 140 <= sensor AND sensor < 150",
        32,
        |r| assert_eq!(r.rows, [vec![Int(1000)]]),
    )?;
    workload(
        db,
        "range_sum",
        "SELECT SUM(id) FROM sample WHERE sensor >= 140 AND sensor < 150",
        32,
        |r| assert_eq!(r.rows, [vec![Int(49_644_500)]]),
    )?;
    workload(
        db,
        "extrema",
        "SELECT MIN(sensor), MAX(sensor), COUNT(sensor) FROM sample",
        32,
        |r| assert_eq!(r.rows, [vec![Int(0), Int(999), Int(100000)]]),
    )?;
    workload(
        db,
        "group_count",
        "SELECT sensor,COUNT(*) FROM sample GROUP BY sensor ORDER BY sensor",
        24,
        |r| {
            assert_eq!(r.rows.len(), GROUPS);
            for (i, row) in r.rows.iter().enumerate() {
                assert_eq!(row.as_slice(), [Int(i as i64), Int(100)])
            }
        },
    )?;
    let mut expected = [0i64; GROUPS];
    for id in 0..N {
        expected[id % GROUPS] += ((id * 17 + 3) % 4096) as i64;
    }
    workload(
        db,
        "group_sum",
        "SELECT sensor,SUM(reading) FROM sample GROUP BY sensor ORDER BY sensor",
        24,
        |r| {
            assert_eq!(r.rows.len(), GROUPS);
            for (i, row) in r.rows.iter().enumerate() {
                assert_eq!(row.as_slice(), [Int(i as i64), Int(expected[i])])
            }
        },
    )?;
    workload(
        db,
        "join",
        "SELECT COUNT(*),SUM(d.weight) FROM sample s JOIN devices d ON s.sensor=d.id",
        20,
        |r| assert_eq!(r.rows, [vec![Int(100000), Int(49950000)]]),
    )?;
    let expected = (0..N)
        .filter(|id| (id * 17 + 3) % 4096 >= 3072)
        .map(|id| (id * 17 + 3) % 4096)
        .sum::<usize>();
    workload(
        db,
        "numeric_scan",
        "SELECT SUM(reading) FROM sample WHERE reading>=3072",
        32,
        |r| assert_eq!(r.rows, [vec![Int(expected as i64)]]),
    )?;
    Ok(())
}

fn setup(db: &Database) -> Result<()> {
    db.execute("CREATE TABLE sample(id INTEGER PRIMARY KEY,sensor INT,reading INT,status TEXT); CREATE TABLE devices(id INT PRIMARY KEY, weight INT)")?;
    let mut sql = String::from("INSERT INTO sample VALUES ");
    for i in 0..N {
        if i > 0 {
            sql.push(',')
        }
        write!(sql, "({i},{},{},'ok')", i % GROUPS, (i * 17 + 3) % 4096).unwrap();
    }
    let (result, elapsed) = measured(|| db.execute(&sql))?;
    assert_eq!(result.affected, N);
    report("insert_100k", &mut [elapsed], "one file-backed transaction");
    let mut sql = String::from("INSERT INTO devices VALUES ");
    for i in 0..GROUPS {
        if i > 0 {
            sql.push(',')
        }
        write!(sql, "({i},{i})").unwrap();
    }
    db.execute(&sql)?;
    let (_, elapsed) = measured(|| db.execute("CREATE INDEX by_sensor ON sample(sensor)"))?;
    report("index_100k", &mut [elapsed], "secondary");
    Ok(())
}

fn vector(id: usize) -> Vec<f32> {
    let mut x = (id + 1) as u32;
    (0..DIMS)
        .map(|_| {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            ((x >> 10) as f32 - 2097152.) / 2097152.
        })
        .collect()
}
fn retrieval() -> Result<()> {
    let db = Database::memory();
    for i in 0..DOCUMENTS {
        db.vector_upsert(
            "guide",
            &i.to_string(),
            &vector(i),
            "section",
            &serde_json::json!({"page":i}),
        )?;
    }
    let mut samples = Vec::new();
    for i in 0..25 {
        let id = (i * 173 + 97) % DOCUMENTS;
        let v = vector(id);
        let (hits, time) = measured(|| db.vector_search("guide", &v, 10))?;
        assert_eq!(hits.len(), 10);
        assert_eq!(hits[0].id, id.to_string());
        assert_eq!(hits[0].metadata["page"], id);
        assert!(hits[0].score > 0.999999);
        assert!(hits.windows(2).all(|p| p[0].score >= p[1].score));
        if i == 0 {
            report("vector_first", &mut [time], "8192x384 k=10")
        } else {
            samples.push(time)
        }
    }
    report("vector_warm", &mut samples, "8192x384 k=10");
    Ok(())
}

fn writes(path: &std::path::Path, threads: usize) -> Result<()> {
    let db = Database::create(path)?;
    db.execute("CREATE TABLE journal(id INT PRIMARY KEY, val INT)")?;
    let per_writer = if threads == 1 { 32 } else { 64 };
    let barrier = std::sync::Barrier::new(threads + 1);
    let elapsed = std::thread::scope(|s| -> Result<Duration> {
        let workers = (0..threads)
            .map(|thread| {
                let (db, gate) = (&db, &barrier);
                s.spawn(move || -> Result<()> {
                    let insert = db.prepare("INSERT INTO journal VALUES(?,?)")?;
                    gate.wait();
                    for i in 0..per_writer {
                        let id = (i * threads + thread) as i64;
                        assert_eq!(insert.execute(db, &[Int(id), Int(2 * id)])?.affected, 1)
                    }
                    Ok(())
                })
            })
            .collect::<Vec<_>>();
        let start = Instant::now();
        barrier.wait();
        for w in workers {
            w.join().unwrap()?
        }
        Ok(start.elapsed())
    })?;
    drop(db);
    let reopened = Database::open_existing(path)?;
    let rows = reopened
        .execute("SELECT id,val FROM journal ORDER BY id")?
        .rows;
    assert_eq!(rows.len(), per_writer * threads);
    for (i, row) in rows.iter().enumerate() {
        assert_eq!(row.as_slice(), [Int(i as i64), Int((i * 2) as i64)])
    }
    report(
        &format!("writer_{threads}"),
        &mut [elapsed / rows.len() as u32],
        "wall time per durable commit",
    );
    Ok(())
}

fn main() -> Result<()> {
    println!("# OxiginDB {}", oxigindb::RELEASE);
    println!("workload,samples,p50_us,p95_us,operation");
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let path = dir.path().join("readings.oxdb");
    setup(&Database::create(&path)?)?;
    let (db, elapsed) = measured(|| Database::open_existing(&path))?;
    report("reopen_100k", &mut [elapsed], "file-backed");
    queries(&db)?;
    drop(db);
    retrieval()?;
    writes(&dir.path().join("single.oxdb"), 1)?;
    writes(&dir.path().join("parallel.oxdb"), 8)
}
