//! Read-only microbenchmarks against SQLite. Run with cargo run --release --locked.
use oxigindb::{Database, QueryResult, Value};
use rusqlite::Connection;
use std::fmt::Write as _;
use std::time::Instant;

const ROWS: usize = 100_000;
const SENSORS: usize = 997;
const WARM: usize = 5_000;
const QUERIES: usize = 50_000;
const ROUNDS: usize = 8;

struct Sample {
    arg: i64,
    literal: String,
    expected: i64,
}

fn reading(id: usize) -> i64 {
    ((id * 17 + 3) % 4096) as i64
}

fn samples(prefix: &str, count: bool) -> Vec<Sample> {
    let mut state = 0x1357_2468_u32;
    (0..WARM + QUERIES)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            let arg = state as usize % if count { SENSORS } else { ROWS };
            let expected = if count {
                ((ROWS - arg).div_ceil(SENSORS)) as i64
            } else {
                reading(arg)
            };
            Sample {
                arg: arg as i64,
                literal: format!("{prefix}{arg}"),
                expected,
            }
        })
        .collect()
}

fn setup() -> String {
    let mut sql = String::from(
        "CREATE TABLE readings(id INTEGER PRIMARY KEY, sensor INTEGER NOT NULL, val INTEGER NOT NULL);
         INSERT INTO readings VALUES ",
    );
    for id in 0..ROWS {
        if id > 0 {
            sql.push(',');
        }
        write!(&mut sql, "({id},{},{})", id % SENSORS, reading(id)).unwrap();
    }
    sql.push_str("; CREATE INDEX by_sensor ON readings(sensor);");
    sql
}

fn scalar(result: QueryResult) -> i64 {
    let Value::Int(n) = result.rows[0][0] else {
        panic!("expected an integer")
    };
    n
}

// Include one scalar extraction and an independent correctness check per query.
// Start a single timer per batch to minimize clock overhead.
fn measure(data: &[Sample], mut query: impl FnMut(&Sample) -> i64) -> f64 {
    for s in &data[..WARM] {
        assert_eq!(query(s), s.expected);
    }
    let start = Instant::now();
    for s in &data[WARM..] {
        assert_eq!(query(s), s.expected);
    }
    start.elapsed().as_secs_f64() * 1e6 / QUERIES as f64
}

fn median(mut values: [f64; ROUNDS]) -> f64 {
    values.sort_by(f64::total_cmp);
    (values[ROUNDS / 2 - 1] + values[ROUNDS / 2]) / 2.0
}

fn compare(oxi: &Database, sqlite: &Connection, storage: &str, prefix: &str, count: bool) {
    let data = samples(prefix, count);
    let sql = format!("{prefix}?");
    let query = if count { "count" } else { "point" };
    let plan = oxi.execute(&data[0].literal).unwrap().plan;
    let sqlite_plan: String = sqlite
        .query_row(&format!("EXPLAIN QUERY PLAN {sql}"), [data[0].arg], |r| {
            r.get(3)
        })
        .unwrap();
    println!("# {storage} {query} plans: {plan} | {sqlite_plan}");

    for prepared in [true, false] {
        let binding = if prepared { "prepared" } else { "literal" };
        let mut a = [0.0; ROUNDS];
        let mut b = [0.0; ROUNDS];
        for i in 0..ROUNDS {
            let time_oxi = || {
                if prepared {
                    let stmt = oxi.prepare(&sql).unwrap();
                    measure(&data, |s| {
                        scalar(stmt.execute(oxi, &[Value::Int(s.arg)]).unwrap())
                    })
                } else {
                    measure(&data, |s| scalar(oxi.execute(&s.literal).unwrap()))
                }
            };
            let time_sqlite = || {
                if prepared {
                    let mut stmt = sqlite.prepare(&sql).unwrap();
                    measure(&data, |s| stmt.query_row([s.arg], |r| r.get(0)).unwrap())
                } else {
                    measure(&data, |s| {
                        sqlite.query_row(&s.literal, [], |r| r.get(0)).unwrap()
                    })
                }
            };
            if i % 2 == 0 {
                a[i] = time_oxi();
                b[i] = time_sqlite();
            } else {
                b[i] = time_sqlite();
                a[i] = time_oxi();
            }
            println!(
                "{storage},{query},{binding},{},{:.6},{:.6}",
                i + 1,
                a[i],
                b[i]
            );
        }
        println!(
            "# {storage} {query} {binding} median_us {:.6} {:.6}",
            median(a),
            median(b)
        );
    }
}

fn main() {
    assert!(!cfg!(debug_assertions), "use cargo run --release --locked");
    println!(
        "# OxiginDB {} | SQLite {}",
        oxigindb::RELEASE,
        rusqlite::version()
    );
    println!("storage,query,mode,round,oxigindb_us,sqlite_us");
    let load = setup();
    for storage in ["memory", "file", "exclusive"] {
        let dir = tempfile::tempdir().unwrap();
        let (oxi, sqlite) = if storage == "memory" {
            (Database::memory(), Connection::open_in_memory().unwrap())
        } else {
            (
                Database::create(dir.path().join("test.oxdb")).unwrap(),
                Connection::open(dir.path().join("test.sqlite")).unwrap(),
            )
        };
        if storage == "exclusive" {
            sqlite
                .execute_batch("PRAGMA locking_mode=EXCLUSIVE; PRAGMA cache_size=-32768;")
                .unwrap();
        }
        oxi.execute(&load).unwrap();
        sqlite
            .execute_batch(&format!("BEGIN;{load}COMMIT;"))
            .unwrap();
        let locking: String = sqlite
            .query_row("PRAGMA locking_mode", [], |r| r.get(0))
            .unwrap();
        let cache: i64 = sqlite
            .query_row("PRAGMA cache_size", [], |r| r.get(0))
            .unwrap();
        println!("# {storage} SQLite locking_mode={locking} cache_size={cache}");
        if storage == "exclusive" {
            assert_eq!(locking, "exclusive");
            assert_eq!(cache, -32768);
        }
        compare(
            &oxi,
            &sqlite,
            storage,
            "SELECT val FROM readings WHERE id = ",
            false,
        );
        compare(
            &oxi,
            &sqlite,
            storage,
            "SELECT COUNT(*) FROM readings WHERE sensor = ",
            true,
        );
    }
}
