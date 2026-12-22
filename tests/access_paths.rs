//! Differential checks against the same data with all indexes removed.
//! Compare row order as well as values to detect tie and pagination changes.
use oxigindb::{Database, Value};
use std::fmt::Write;

fn pair() -> (Database, Database) {
    let a = Database::memory();
    let b = Database::memory();
    let mut setup = String::from(
        "CREATE TABLE t(id INT NOT NULL, n INT, x REAL, g TEXT, b BOOLEAN); INSERT INTO t VALUES ",
    );
    for i in 0..257 {
        if i > 0 {
            setup.push(',')
        }
        let id = i * 43 % 257;
        let n = if i % 17 == 0 {
            "NULL".into()
        } else {
            (id % 23 - 11).to_string()
        };
        let x = if i % 11 == 0 {
            "NULL".into()
        } else {
            format!("{}.25", id % 31 - 15)
        };
        let g = ["'ab'", "'a'", "'z'", "'ß'", "'Æ'", "''", "NULL"][id as usize % 7];
        let b = ["FALSE", "TRUE", "NULL"][id as usize % 3];
        write!(setup, "({id},{n},{x},{g},{b})").unwrap();
    }
    setup.push_str(",(900,9007199254740993,9007199254740992,'Ω',TRUE),(901,-9007199254740993,-9007199254740992,'ω',FALSE);CREATE TABLE j(k INT,v INT);INSERT INTO j VALUES(-1,4),(-1,5),(2,6),(2,1)");
    a.execute(&setup).unwrap();
    b.execute(&setup.replace("id INT NOT NULL", "id INT PRIMARY KEY"))
        .unwrap();
    b.execute("CREATE INDEX n1 ON t(n);CREATE INDEX x1 ON t(x);CREATE INDEX g1 ON t(g);CREATE INDEX b1 ON t(b);CREATE INDEX j1 ON j(k)").unwrap();
    (a, b)
}

fn same(a: &Database, b: &Database, sql: &str) {
    let plain = a.execute(sql).unwrap_or_else(|e| panic!("{sql}: {e}"));
    let indexed = b.execute(sql).unwrap_or_else(|e| panic!("{sql}: {e}"));
    assert_eq!(indexed.columns, plain.columns, "{sql}");
    assert_eq!(indexed.rows, plain.rows, "{sql}");
    assert_eq!(indexed.affected, plain.affected, "{sql}");
}

#[test]
fn ordered_range_and_covering_aggregates_match_scans() {
    let (a, b) = pair();
    for (col, lo, hi) in [
        ("id", "11", "100"),
        ("n", "-3", "5"),
        ("x", "-4.25", "1.25"),
        ("g", "'a'", "'z'"),
        ("b", "FALSE", "TRUE"),
    ] {
        for predicate in [
            format!("{lo} <= {col} AND {col} < {hi}"),
            format!("{col} > {lo} AND {hi} >= {col}"),
            format!("{col} IS NULL"),
            format!("{col} IS NOT NULL"),
            format!("{col} IS NULL AND {col} <= {lo}"),
            format!("{col} IS NULL AND {col} IS NOT NULL"),
            format!("{col} < {hi} AND {col} > {hi}"),
            format!("{col} > {lo} AND {col} <= {lo}"),
            format!("{col} >= {hi} AND {col} <= {hi}"),
            format!("{col} >= {hi} AND {col} < {lo}"),
            format!("{col} < NULL"),
            format!("{col} = NULL"),
            format!("{col} > {lo} AND ({col} < {hi} OR id=5)"),
            format!("{col} < {hi} AND n IS NOT NULL"),
            format!("NOT ({col} < {hi}) OR {col} IS NULL"),
        ] {
            for order in ["", " ASC", " DESC"] {
                let sort = if order.is_empty() {
                    String::new()
                } else {
                    format!(" ORDER BY {col}{order}")
                };
                for page in ["", " LIMIT 9 OFFSET 4", " LIMIT 0", " OFFSET 290"] {
                    same(
                        &a,
                        &b,
                        &format!("SELECT id,g,n FROM t WHERE {predicate}{sort}{page}"),
                    );
                }
            }
            let agg = format!("COUNT(*),COUNT({col}),MIN({col}),MAX({col})");
            same(&a, &b, &format!("SELECT {agg} FROM t WHERE {predicate}"));
            same(
                &a,
                &b,
                &format!(
                    "SELECT {col},{agg} FROM t WHERE {predicate} GROUP BY {col} ORDER BY 2 DESC LIMIT 8 OFFSET 1"
                ),
            );
            same(
                &a,
                &b,
                &format!(
                    "SELECT {agg} FROM t WHERE {predicate} GROUP BY {col} ORDER BY {col} DESC LIMIT 12"
                ),
            );
            same(
                &a,
                &b,
                &format!("SELECT {col},{agg} FROM t WHERE {predicate} GROUP BY {col}"),
            );
        }
    }
}

#[test]
fn inexact_numeric_bounds_reversed_columns_and_joins() {
    let (a, b) = pair();
    for p in [
        "n > -1.5",
        "n < 9007199254740992.0",
        "n < 9223372036854775808.0",
        "x < 9007199254740993",
        "x >= -9007199254740993",
        "n > -1.25 AND n < 4",
        "n < 3 AND 0 < n AND x < 3",
        "n <= 8 AND n < 8 AND n >= -1 AND n > -1",
        "n IS NOT NULL AND n <= 0 AND n >= -100",
    ] {
        for order in [
            "",
            " ORDER BY n LIMIT 18",
            " ORDER BY x DESC LIMIT 30",
            " ORDER BY b DESC,n ASC LIMIT 5 OFFSET 3",
        ] {
            same(&a, &b, &format!("SELECT id,n,x FROM t WHERE {p}{order}"));
        }
        same(
            &a,
            &b,
            &format!("SELECT MIN(n),MAX(n),COUNT(n),COUNT(*) FROM t WHERE {p}"),
        );
        same(
            &a,
            &b,
            &format!("SELECT MIN(x),MAX(x),COUNT(x),COUNT(*) FROM t WHERE {p}"),
        );
    }
    for p in [
        "t.n >= -1 AND j.v<5",
        "t.n <= 2 AND j.v IS NULL",
        "j.k < 1 OR j.v IS NULL",
        "t.id>10 AND t.g='a'",
    ] {
        for ordering in ["t.n DESC", "j.v", "t.g", "t.id DESC"] {
            same(
                &a,
                &b,
                &format!(
                    "SELECT t.id,j.v FROM t LEFT JOIN j ON t.n=j.k WHERE {p} ORDER BY {ordering} LIMIT 18 OFFSET 2"
                ),
            )
        }
    }
}

#[test]
fn range_mutations_rollback_and_prepared_plans() {
    let (a, b) = pair();
    let sql = "SELECT id FROM t WHERE n>=? AND ? > n ORDER BY n DESC LIMIT 20";
    let x = a.prepare(sql).unwrap();
    let y = b.prepare(sql).unwrap();
    for cmd in [
        "BEGIN; DELETE FROM t WHERE n<4; ROLLBACK",
        "UPDATE t SET n=90 WHERE n>=1 AND n<3",
        "UPDATE t SET id=904 WHERE id=20",
        "DELETE FROM t WHERE n>=-3 AND n<0",
        "DROP INDEX n1",
    ] {
        if cmd.starts_with("DROP") {
            b.execute(cmd).unwrap();
        } else {
            same(&a, &b, cmd);
        }
        for (lo, hi) in [(-9, 9), (0, 0), (7, -5), (1, 3)] {
            let args = [Value::Int(lo), Value::Int(hi)];
            let result = y.execute(&b, &args).unwrap();
            assert_eq!(x.execute(&a, &args).unwrap().rows, result.rows);
            if !cmd.starts_with("DROP") {
                assert!(result.plan.starts_with("Index Range"))
            }
        }
        same(&a, &b, "SELECT * FROM t");
    }
}

#[test]
fn bulk_deletes_and_aborted_appends_keep_sparse_ids_recoverable() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("bulk.oxdb");
    let db = Database::create(&file).unwrap();
    db.execute("CREATE TABLE t(id INT PRIMARY KEY,v INT); CREATE INDEX by_v ON t(v)")
        .unwrap();
    let mut sql = String::from("INSERT INTO t VALUES ");
    for n in 0..10_000 {
        if n > 0 {
            sql.push(',')
        }
        write!(sql, "({},{})", n + 10, n % 13).unwrap();
    }
    db.execute(&sql).unwrap();
    let full = db.execute("SELECT * FROM t").unwrap();
    assert!(
        db.execute("DELETE FROM t WHERE id<9500; INSERT INTO t VALUES (9501,0)")
            .is_err()
    );
    assert_eq!(db.execute("SELECT * FROM t").unwrap().rows, full.rows);
    db.execute("DELETE FROM t WHERE id<9500; INSERT INTO t VALUES (22,98)")
        .unwrap();
    let previous = db
        .execute("SELECT id,v FROM t ORDER BY v LIMIT 99")
        .unwrap();
    db.execute("BEGIN; DELETE FROM t; INSERT INTO t VALUES(1,1); ROLLBACK")
        .unwrap();
    assert_eq!(
        db.execute("SELECT id,v FROM t ORDER BY v LIMIT 99")
            .unwrap()
            .rows,
        previous.rows
    );
    drop(db);
    let db = Database::open_existing(file).unwrap();
    assert_eq!(
        db.execute("SELECT id,v FROM t ORDER BY v LIMIT 99")
            .unwrap()
            .rows,
        previous.rows
    );
    db.execute("INSERT INTO t VALUES (23,97)").unwrap();
    assert_eq!(
        db.execute("SELECT v FROM t WHERE id=23").unwrap().rows[0][0],
        Value::Int(97)
    );
}
