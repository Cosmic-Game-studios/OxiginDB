//! Correctness-checked, single-threaded SQL workloads on fresh disk files.
//! See benchmarks/query/README.md for the two-build comparison.
use oxigindb::{Database, Row, Value, Value::Int};
use std::cmp::Reverse;
use std::fmt::Write as _;
use std::time::Instant;

const N: usize = 8192;
const CACHE: usize = 64 << 20;
const WARM: usize = 4;
const SAMPLES: usize = 128;
type Result<T> = std::result::Result<T, String>;

fn priority(id: usize) -> i64 {
    ((2539 * id + 77) % N) as i64
}

fn score(id: usize) -> Option<i64> {
    (!id.is_multiple_of(17)).then_some(((37 * id + 19) % 4096) as i64 - 2048)
}

fn segment(id: usize) -> i64 {
    i64::from(id.is_multiple_of(8))
}

fn link(id: usize, left: bool) -> Option<i64> {
    let (period, stride) = if left { (19, 11) } else { (23, 7) };
    (!id.is_multiple_of(period)).then_some(((id * stride + 3) % 97) as i64)
}

fn literal(n: Option<i64>) -> String {
    n.map_or_else(|| "NULL".into(), |i| i.to_string())
}

fn seed(db: &Database) -> Result<()> {
    db.execute(
        "CREATE TABLE t(id INT PRIMARY KEY, score INT, priority INT, category INT, \
         segment INT, sku TEXT, payload TEXT)",
    )?;
    for base in (0..N).step_by(256) {
        let mut sql = String::from("INSERT INTO t VALUES ");
        for i in base..base + 256 {
            if i != base {
                sql.push(',');
            }
            // Both odd multipliers permute all 2^13 keys. Physical insertion
            // order, primary key order and priority order are different.
            let id = (4051 * i + 31) % N;
            write!(
                sql,
                "({id},{},{},{},{},'sku-{id:04}','{}')",
                literal(score(id)),
                priority(id),
                id % 7,
                segment(id),
                format!("row{id:05}").repeat(128)
            )
            .unwrap();
        }
        assert_eq!(db.execute(&sql)?.affected, 256);
    }
    db.execute(
        "CREATE INDEX by_score ON t(score); CREATE INDEX by_segment ON t(segment); \
         CREATE INDEX by_sku ON t(sku)",
    )?;
    for (table, count, left) in [("lhs", 400, true), ("rhs", 350, false)] {
        db.execute(&format!(
            "CREATE TABLE {table}(id INT PRIMARY KEY, link INT)"
        ))?;
        let mut sql = format!("INSERT INTO {table} VALUES ");
        for id in 0..count {
            if id > 0 {
                sql.push(',');
            }
            write!(sql, "({id},{})", literal(link(id, left))).unwrap();
        }
        assert_eq!(db.execute(&sql)?.affected, count);
    }
    Ok(())
}

type Test = (Vec<Value>, Vec<Row>);

struct Case {
    name: &'static str,
    sql: &'static str,
    calls: usize,
    unordered: bool,
    tests: Vec<Test>,
}

impl Case {
    fn fixed(name: &'static str, sql: &'static str, calls: usize, rows: Vec<Row>) -> Self {
        Self {
            name,
            sql,
            calls,
            unordered: false,
            tests: vec![(vec![], rows)],
        }
    }

    fn measure(&self, db: &Database, store: &str) -> Result<()> {
        let prepared = db.prepare(self.sql)?;
        let mut timings = Vec::with_capacity(self.calls);
        let mut plan = String::new();
        let mut checked = 0;
        for i in 0..self.calls + WARM {
            let (params, expected) = &self.tests[i % self.tests.len()];
            let start = Instant::now();
            let mut result = prepared.execute(db, params)?;
            let ns = start.elapsed().as_nanos();
            if self.unordered {
                result.rows.sort_unstable();
            }
            assert_eq!(result.rows, *expected, "{store} {}, call {i}", self.name);
            if i == 0 {
                plan = result.plan;
            } else {
                assert_eq!(plan, result.plan, "Plan changed during {}", self.name);
            }
            if i >= WARM {
                checked += result.rows.len();
                timings.push(ns);
            }
        }
        let explanation = db
            .prepare(&format!("EXPLAIN {}", self.sql))?
            .execute(db, &self.tests[0].0)?;
        let detail = explanation.rows[0][2].to_string();
        timings.sort_unstable();
        let pct = |n: usize| timings[(self.calls * n).div_ceil(100) - 1];
        let mean = timings.iter().sum::<u128>() as f64 / self.calls as f64;
        let csv = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
        println!(
            "{store},{},{},{checked},{mean:.2},{},{},{},{},{},{}",
            self.name,
            self.calls,
            timings[0],
            pct(50),
            pct(95),
            pct(100),
            csv(&plan),
            csv(&detail)
        );
        Ok(())
    }
}

fn top(tied: bool) -> Case {
    // Independent full sort, including the hidden ordering fields.
    let mut ids = (0..N).collect::<Vec<_>>();
    ids.sort_unstable_by_key(|&id| (if tied { id % 7 } else { 0 }, Reverse(priority(id))));
    let rows = ids
        .into_iter()
        .skip(if tied { 256 } else { 0 })
        .take(10)
        .map(|id| vec![Int(id as i64), score(id).map_or(Value::Null, Int)])
        .collect();
    if tied {
        Case::fixed(
            "top_offset",
            "SELECT id, score FROM t ORDER BY category ASC, priority DESC LIMIT 10 OFFSET 256",
            SAMPLES,
            rows,
        )
    } else {
        Case::fixed(
            "top",
            "SELECT id, score FROM t ORDER BY priority DESC LIMIT 10",
            SAMPLES,
            rows,
        )
    }
}

fn join() -> Case {
    // Check every matching pair, including duplicates of each join key.
    let mut pairs = Vec::new();
    for a in 0..400 {
        if let Some(key) = link(a, true) {
            for b in 0..350 {
                if link(b, false) == Some(key) {
                    pairs.push(vec![Int(a as i64), Int(b as i64)]);
                }
            }
        }
    }
    Case {
        unordered: true,
        ..Case::fixed(
            "join",
            "SELECT a.id, b.id FROM lhs a JOIN rhs b ON a.link = b.link",
            SAMPLES,
            pairs,
        )
    }
}

fn paged_cases() -> Vec<Case> {
    let point = Case {
        name: "point",
        sql: "SELECT score, priority FROM t WHERE id = ?",
        calls: N,
        unordered: false,
        tests: (0..N)
            .map(|i| {
                let id = (i * 3331 + 11) % N;
                (
                    vec![Int(id as i64)],
                    vec![vec![score(id).map_or(Value::Null, Int), Int(priority(id))]],
                )
            })
            .collect(),
    };
    let sparse = Case {
        name: "sparse",
        sql: "SELECT id, priority FROM t WHERE score >= ? AND score < ?",
        calls: 256,
        unordered: true,
        tests: (0..256)
            .map(|i| {
                let lo = (i * 173 + 11) % 4088 - 2048;
                let hi = lo + 8;
                let rows = (0..N)
                    .filter(|&id| score(id).is_some_and(|s| lo <= s && s < hi))
                    .map(|id| vec![Int(id as i64), Int(priority(id))])
                    .collect();
                (vec![Int(lo), Int(hi)], rows)
            })
            .collect(),
    };
    let broad = Case {
        name: "conjunction",
        sql: "SELECT id, priority FROM t WHERE segment = 0 AND id = ?",
        calls: SAMPLES,
        unordered: false,
        tests: (0..SAMPLES)
            .map(|i| {
                let id = (i * 3331 + 11) % N;
                let rows = if segment(id) == 0 {
                    vec![vec![Int(id as i64), Int(priority(id))]]
                } else {
                    vec![]
                };
                (vec![Int(id as i64)], rows)
            })
            .collect(),
    };
    let scores = (0..N).filter_map(score);
    let extrema = Case::fixed(
        "extrema",
        "SELECT MIN(score), MAX(score) FROM t",
        SAMPLES,
        vec![vec![
            Int(scores.clone().min().unwrap()),
            Int(scores.max().unwrap()),
        ]],
    );
    let page = Case::fixed(
        "page",
        "SELECT priority FROM t ORDER BY id LIMIT 20 OFFSET 5000",
        SAMPLES,
        (5000..5020).map(|id| vec![Int(priority(id))]).collect(),
    );
    let prefix = Case::fixed(
        "prefix",
        "SELECT COUNT(*) FROM t WHERE sku LIKE 'sku-73%'",
        SAMPLES,
        vec![vec![Int(100)]],
    );
    let control = Case::fixed(
        "control",
        "SELECT COUNT(*) FROM t",
        1024,
        vec![vec![Int(N as i64)]],
    );
    vec![
        point,
        sparse,
        top(false),
        join(),
        extrema,
        page,
        broad,
        prefix,
        control,
    ]
}

fn main() -> Result<()> {
    println!("store,case,calls,rows_checked,mean_ns,min_ns,p50_ns,p95_ns,max_ns,plan,first_step");
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    for (store, paged) in [("paged", true), ("classic", false)] {
        let path = dir.path().join(format!("{store}.oxdb"));
        if paged {
            seed(&Database::create_paged(&path, CACHE)?)?;
        } else {
            seed(&Database::create(&path)?)?;
        }
        let db = if paged {
            Database::open_paged(&path, CACHE)?
        } else {
            Database::open_existing(&path)?
        };
        assert_eq!(db.is_paged(), paged);
        let cases = if paged {
            paged_cases()
        } else {
            vec![top(false), top(true), join()]
        };
        for case in cases {
            case.measure(&db, store)?;
        }
    }
    Ok(())
}
