//! Independent Paged query oracles. No reference SQL engine, query planner or
//! OxiginDB ordering helper participates in calculating the expected rows.
//! The five finite suites check 12,818 SELECT results. Each suite asserts its
//! own comparison count and specifies the input domain it enumerates.
//!
//! Every query runs on two copies: a heap without any indexes and a table with
//! an integer primary key and separate integer, text and real secondary indexes.
//! The 100-row fixture contains every tuple in INTS × LABELS × REALS exactly
//! once. The insertion and primary key permutations deliberately disagree.
//! Rust stable sort retains insertion order for equal keys in either direction.
//! SQL NULL sorts first ascending but never passes an ordinary comparison.

use oxigindb::{Database, Row, Value};
use std::{cmp::Ordering, fmt::Debug};

const INTS: [Option<i64>; 4] = [None, Some(-1), Some(0), Some(1)];
const LABELS: [Option<&str>; 5] = [None, Some(""), Some("a"), Some("a\0"), Some("é")];
const REALS: [Option<f64>; 5] = [None, Some(-1.5), Some(-0.0), Some(0.0), Some(1.5)];
const TABLES: [&str; 2] = ["plain", "keyed"];

#[derive(Clone, Copy, Debug)]
struct Sample {
    id: i64,
    n: Option<i64>,
    label: Option<&'static str>,
    x: Option<f64>,
}

fn domain() -> Vec<Sample> {
    (0..100)
        .map(|i| {
            let p = (37 * i + 11) % 100;
            Sample {
                id: ((61 * i + 23) % 100) as i64 - 50,
                n: INTS[p / 25],
                label: LABELS[(p / 5) % 5],
                x: REALS[p % 5],
            }
        })
        .collect()
}

fn fixture(rows: &[Sample]) -> (tempfile::TempDir, Database) {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::create_paged(dir.path().join("queries.oxdb"), 2 * 1024 * 1024).unwrap();
    let values = rows
        .iter()
        .map(|r| {
            let n = r.n.map_or_else(|| "NULL".to_owned(), |v| v.to_string());
            let text = r.label.map_or_else(
                || "NULL".to_owned(),
                |s| format!("'{}'", s.replace('\'', "''")),
            );
            let x = r.x.map_or_else(|| "NULL".to_owned(), |v| format!("{v:?}"));
            format!("({},{n},{text},{x})", r.id)
        })
        .collect::<Vec<_>>()
        .join(",");
    db.execute(&format!(
        "
        CREATE TABLE plain(id INT NOT NULL,n INT,label TEXT,x REAL);
        CREATE TABLE keyed(id INT PRIMARY KEY,n INT,label TEXT,x REAL);
        INSERT INTO plain VALUES {values};
        INSERT INTO keyed VALUES {values};
        CREATE INDEX ix_n ON keyed(n);
        CREATE INDEX ix_label ON keyed(label);
        CREATE INDEX ix_x ON keyed(x)
    "
    ))
    .unwrap();
    (dir, db)
}

fn int(v: Option<i64>) -> Value {
    v.map_or(Value::Null, Value::Int)
}
fn text(v: Option<&str>) -> Value {
    v.map_or(Value::Null, |s| Value::Text(s.to_owned()))
}
fn real(v: Option<f64>) -> Value {
    v.map_or(Value::Null, |x| Value::Real(x.into()))
}

// Value equality treats the two signs of zero as equal. Compare the bits in
// the returned row, while deliberately tying -0.0 and +0.0 for sorting.
fn assert_page(actual: &[Row], expected: &[&Sample], case: impl Debug) {
    assert_eq!(actual.len(), expected.len(), "length for {case:?}");
    for (i, (row, want)) in actual.iter().zip(expected).enumerate() {
        let [Value::Int(id), x] = row.as_slice() else {
            panic!("wrong projection for {case:?}")
        };
        let bits = match x {
            Value::Null => None,
            Value::Real(x) => Some(x.0.to_bits()),
            _ => panic!("expected a real or null for {case:?}"),
        };
        assert_eq!(
            (*id, bits),
            (want.id, want.x.map(f64::to_bits)),
            "row {i} for {case:?}"
        );
    }
}

fn cmp<K: PartialOrd>(a: K, b: K) -> Ordering {
    a.partial_cmp(&b).expect("all fixture numbers are finite")
}

// Every pair of endpoints (including NULL, equal and reversed pairs), with
// each endpoint independently open or closed. Reuse prepared statements with
// changing values. Each page starts inside a tie whenever the domain permits.
fn ranges<K: Copy + PartialOrd + Debug>(
    db: &Database,
    rows: &[Sample],
    table: &str,
    key: &str,
    endpoints: &[Option<K>],
    get: fn(&Sample) -> Option<K>,
    value: fn(Option<K>) -> Value,
) -> usize {
    let mut checks = 0;
    for lo_op in ["<", "<="] {
        for hi_op in ["<", "<="] {
            let from = format!("FROM {table} WHERE ? {lo_op} {key} AND {key} {hi_op} ?");
            let count = db.prepare(&format!("SELECT COUNT(*) {from}")).unwrap();
            let order = ["ASC", "DESC"].map(|dir| {
                db.prepare(&format!(
                    "SELECT id,x {from} ORDER BY {key} {dir} LIMIT 7 OFFSET 3"
                ))
                .unwrap()
            });
            let extrema = ["MIN", "MAX"]
                .map(|agg| db.prepare(&format!("SELECT {agg}({key}) {from}")).unwrap());
            for &lo in endpoints {
                for &hi in endpoints {
                    let args = [value(lo), value(hi)];
                    let mut expected: Vec<_> = rows
                        .iter()
                        .filter(|r| match (lo, get(r), hi) {
                            (Some(a), Some(k), Some(b)) => {
                                (a < k || (lo_op == "<=" && a == k))
                                    && (k < b || (hi_op == "<=" && k == b))
                            }
                            _ => false,
                        })
                        .collect();
                    let case = (&from, lo, hi);
                    assert_eq!(
                        count.execute(db, &args).unwrap().rows,
                        vec![vec![Value::Int(expected.len() as i64)]],
                        "count for {case:?}"
                    );
                    checks += 1;
                    for direction in 0..2 {
                        expected.sort_by(|a, b| {
                            if direction == 0 {
                                cmp(get(a), get(b))
                            } else {
                                cmp(get(b), get(a))
                            }
                        });
                        let page = expected.iter().skip(3).take(7).copied().collect::<Vec<_>>();
                        assert_page(
                            &order[direction].execute(db, &args).unwrap().rows,
                            &page,
                            (case, direction),
                        );
                        checks += 1;
                        if key != "x" {
                            let extreme = expected.first().and_then(|r| get(r));
                            assert_eq!(
                                extrema[direction].execute(db, &args).unwrap().rows,
                                vec![vec![value(extreme)]],
                                "extremum {direction} for {case:?}"
                            );
                            checks += 1;
                        }
                    }
                }
            }
        }
    }
    checks
}

#[test]
fn all_nullable_ranges_counts_and_endpoints() {
    let rows = domain();
    let (_dir, db) = fixture(&rows);
    let mut checks = 0;
    for table in TABLES {
        checks += ranges(&db, &rows, table, "n", &INTS, |r| r.n, int);
        checks += ranges(&db, &rows, table, "label", &LABELS, |r| r.label, text);
        checks += ranges(&db, &rows, table, "x", &REALS, |r| r.x, real);
    }
    // Per table: 64 integer and 100 text ranges × 5 queries; 100 real
    // ranges × 3 queries. Signed-zero variants are distinct test inputs.
    assert_eq!(checks, 2240);
}

#[test]
fn unique_lookup_and_broad_conditions_both_have_to_match() {
    let rows = domain();
    let (_dir, db) = fixture(&rows);
    // Both sides include NULL. IDs cover every stored key plus one miss
    // beyond either end. Alternate a constant before the bind slots.
    let mut checks = 0;
    for table in TABLES {
        for (i, predicate) in [
            "n = ? AND id = ?",
            "id = ? AND n = ?",
            "n >= ? AND id = ?",
            "id = ? AND ? < n",
            "n = ? AND id >= ?",
            "id <= ? AND ? <= n",
        ]
        .iter()
        .enumerate()
        {
            let prefix = if i % 2 == 0 { "" } else { "id >= -50 AND " };
            let from = format!("FROM {table} WHERE {prefix}{predicate}");
            let page = db
                .prepare(&format!("SELECT id,x {from} ORDER BY id DESC LIMIT 4"))
                .unwrap();
            let count = db.prepare(&format!("SELECT COUNT(*) {from}")).unwrap();
            for id in std::iter::once(None).chain((-51..=50).map(Some)) {
                for n in INTS {
                    let args = if i % 2 == 0 {
                        [int(n), int(id)]
                    } else {
                        [int(id), int(n)]
                    };
                    let mut expected: Vec<_> = rows
                        .iter()
                        .filter(|r| {
                            let (Some(k), Some(lo), Some(v)) = (id, n, r.n) else {
                                return false;
                            };
                            match i {
                                0 | 1 => r.id == k && v == lo,
                                2 => r.id == k && v >= lo,
                                3 => r.id == k && v > lo,
                                4 => r.id >= k && v == lo,
                                5 => r.id <= k && v >= lo,
                                _ => unreachable!(),
                            }
                        })
                        .collect();
                    let case = (&from, &args);
                    assert_eq!(
                        count.execute(&db, &args).unwrap().rows,
                        vec![vec![Value::Int(expected.len() as i64)]],
                        "count for {case:?}"
                    );
                    expected.sort_by_key(|r| std::cmp::Reverse(r.id));
                    expected.truncate(4);
                    assert_page(&page.execute(&db, &args).unwrap().rows, &expected, case);
                    checks += 2;
                }
            }
        }
    }
    // Two tables × six predicates × 103 IDs × four keys × two results.
    assert_eq!(checks, 9888);
}

#[test]
fn all_length_three_sequences_keep_ties_and_aggregate_null_rules() {
    // Every ordered triple with replacement over these three record shapes.
    // They exercise all-null, all-equal, alternating and separated equal keys.
    let alphabet = [
        (None, None, None),
        (Some(1), Some(""), Some(-0.0)),
        (Some(-1), Some("Z"), Some(0.0)),
    ];
    let mut rows = Vec::new();
    for code in 0..27 {
        for place in [9, 3, 1] {
            let (n, label, x) = alphabet[code / place % 3];
            rows.push(Sample {
                id: rows.len() as i64,
                n,
                label,
                x,
            });
        }
    }
    let (_dir, db) = fixture(&rows);
    let mut checks = 0;
    for table in TABLES {
        let from = format!("FROM {table} WHERE id >= ? AND id <= ?");
        let aggregate = db
            .prepare(&format!(
                "SELECT MIN(n),MAX(n),MIN(label),MAX(label),COUNT(n) {from}"
            ))
            .unwrap();
        let mut pages = Vec::new();
        for dir in ["ASC", "DESC"] {
            for offset in 0..=3 {
                pages.push((
                    dir,
                    offset,
                    db.prepare(&format!(
                        "SELECT id,x {from} ORDER BY x {dir} LIMIT 1 OFFSET {offset}"
                    ))
                    .unwrap(),
                ));
            }
        }
        let (triples, remainder) = rows.as_chunks::<3>();
        assert!(remainder.is_empty());
        for triple in triples {
            let params = [Value::Int(triple[0].id), Value::Int(triple[2].id)];
            let ns = triple.iter().filter_map(|r| r.n);
            let labels = triple.iter().filter_map(|r| r.label);
            let expected = vec![
                int(ns.clone().min()),
                int(ns.clone().max()),
                text(labels.clone().min()),
                text(labels.max()),
                Value::Int(ns.count() as i64),
            ];
            assert_eq!(
                aggregate.execute(&db, &params).unwrap().rows,
                vec![expected],
                "{table} {triple:?}"
            );
            checks += 1;
            for (dir, offset, prepared) in &pages {
                let mut expected = triple.iter().collect::<Vec<_>>();
                expected.sort_by(|a, b| {
                    if *dir == "ASC" {
                        cmp(a.x, b.x)
                    } else {
                        cmp(b.x, a.x)
                    }
                });
                let page = expected
                    .get(*offset)
                    .copied()
                    .into_iter()
                    .collect::<Vec<_>>();
                assert_page(
                    &prepared.execute(&db, &params).unwrap().rows,
                    &page,
                    (table, dir, offset, triple),
                );
                checks += 1;
            }
        }
    }
    // Two tables × 27 triples × (one aggregate + two orders × four offsets).
    assert_eq!(checks, 486);
}

#[test]
fn extrema_after_deleting_boundaries_all_null_and_empty() {
    let mut rows = vec![
        Sample {
            id: 3,
            n: None,
            label: None,
            x: None,
        },
        Sample {
            id: 2,
            n: Some(i64::MAX),
            label: Some("\u{10ffff}"),
            x: Some(0.0),
        },
        Sample {
            id: 4,
            n: Some(0),
            label: Some("a\0b"),
            x: Some(-0.0),
        },
        Sample {
            id: 1,
            n: Some(i64::MIN),
            label: Some(""),
            x: None,
        },
        Sample {
            id: 5,
            n: Some(0),
            label: Some("a\0"),
            x: None,
        },
        Sample {
            id: 6,
            n: None,
            label: None,
            x: None,
        },
    ];
    let (_dir, db) = fixture(&rows);
    let mut checks = 0;
    for (state, predicate) in ["", "id < 3", "n IS NOT NULL", "id >= 0"]
        .into_iter()
        .enumerate()
    {
        if state > 0 {
            db.execute(&format!(
                "DELETE FROM keyed WHERE {predicate};DELETE FROM plain WHERE {predicate}"
            ))
            .unwrap();
            rows.retain(|r| match state {
                1 => r.id >= 3,
                2 => r.n.is_none(),
                _ => false,
            });
        }
        let ns = rows.iter().filter_map(|r| r.n);
        let labels = rows.iter().filter_map(|r| r.label);
        let min_n = int(ns.clone().min());
        let max_n = int(ns.max());
        let min_t = text(labels.clone().min());
        let max_t = text(labels.max());
        for (fields, reference) in [
            ("MIN(n)", vec![min_n.clone()]),
            ("MAX(n)", vec![max_n.clone()]),
            ("MIN(label)", vec![min_t.clone()]),
            ("MAX(label)", vec![max_t.clone()]),
            ("MAX(n),MIN(n)", vec![max_n, min_n]),
            ("MIN(label),MAX(label)", vec![min_t, max_t]),
        ] {
            for table in TABLES {
                for page in ["", " LIMIT 0", " LIMIT 1 OFFSET 1"] {
                    let sql = format!("SELECT {fields} FROM {table}{page}");
                    let result = db.execute(&sql).unwrap();
                    let expected = if page.is_empty() {
                        vec![reference.clone()]
                    } else {
                        vec![]
                    };
                    assert_eq!(result.rows, expected, "state {state}, {sql}");
                    checks += 1;
                }
            }
        }
    }
    // Four successive states × six aggregates × two tables × three windows.
    assert_eq!(checks, 144);
}

#[test]
fn mixed_top_k_with_hidden_keys_and_wide_projected_text() {
    let rows = domain();
    let (_dir, db) = fixture(&rows);
    // Each projected label has an 8 KiB suffix and a distinct row prefix.
    // The ordering keys are hidden. Ties must survive a cutoff inside a run.
    let suffix = "λ".repeat(4096);
    let payload = |r: &Sample| format!("{}:{suffix}", r.id);
    let mut script = String::new();
    for table in TABLES {
        for r in &rows {
            script.push_str(&format!(
                "UPDATE {table} SET label='{}' WHERE id={};",
                payload(r),
                r.id
            ));
        }
    }
    db.execute(&script).unwrap();
    let mut checks = 0;
    for table in TABLES {
        for (i, order) in ["n DESC,x ASC", "x ASC,n DESC", "x DESC,n ASC"]
            .iter()
            .enumerate()
        {
            let mut expected = rows.iter().collect::<Vec<_>>();
            expected.sort_by(|a, b| match i {
                0 => b.n.cmp(&a.n).then_with(|| cmp(a.x, b.x)),
                1 => cmp(a.x, b.x).then_with(|| b.n.cmp(&a.n)),
                _ => cmp(b.x, a.x).then_with(|| a.n.cmp(&b.n)),
            });
            for (limit, offset) in [
                (0, 0),
                (1, 0),
                (1, 2),
                (4, 7),
                (7, 18),
                (13, 42),
                (100, 0),
                (10, 95),
                (2, 100),
                (2, usize::MAX),
            ] {
                let sql = format!(
                    "SELECT id,label FROM {table} ORDER BY {order} LIMIT {limit} OFFSET {offset}"
                );
                let got = db.execute(&sql).unwrap();
                let page = expected.iter().skip(offset).take(limit).collect::<Vec<_>>();
                assert_eq!(got.rows.len(), page.len(), "{sql}");
                for (j, (row, want)) in got.rows.iter().zip(page).enumerate() {
                    let [Value::Int(id), Value::Text(body)] = row.as_slice() else {
                        panic!("wrong projection: {sql}")
                    };
                    assert_eq!(*id, want.id, "row {j}: {sql}");
                    assert!(body == &payload(want), "payload at row {j}: {sql}");
                }
                checks += 1;
            }
        }
    }
    // Two tables × three orderings × ten windows, including saturating limits.
    assert_eq!(checks, 60);
}
