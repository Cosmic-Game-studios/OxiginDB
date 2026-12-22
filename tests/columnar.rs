use oxigindb::{Database, Value};
use std::fmt::Write;

fn setup() -> Database {
    let db = Database::memory();
    let mut sql = String::from(
        "CREATE TABLE a(id INT PRIMARY KEY, g INT, val INT, other REAL);INSERT INTO a VALUES ",
    );
    for i in 0..5301 {
        if i > 0 {
            sql.push(',')
        }
        let v = if i < 1024 || i % 19 == 0 {
            "NULL".into()
        } else {
            (i - 3000).to_string()
        };
        let g = if i % 17 == 0 {
            "NULL".into()
        } else {
            ((i % 33) - 15).to_string()
        };
        write!(sql, "({i},{g},{v},-1.25)").unwrap();
    }
    db.execute(&sql).unwrap();
    db
}

fn compare(db: &Database, fields: &str, filter: &str, suffix: &str) {
    // The constant residual selects the ordinary row implementation.
    let a = format!("SELECT {fields} FROM a WHERE {filter} {suffix}");
    let b = format!("SELECT {fields} FROM a WHERE ({filter}) AND 1=1 {suffix}");
    let packed = db.execute(&a);
    let plain = db.execute(&b);
    match (packed, plain) {
        (Ok(p), Ok(r)) => {
            assert!(p.plan.contains("Columnar"), "{a}: {}", p.plan);
            assert!(!r.plan.contains("Columnar"), "{b}: {}", r.plan);
            assert_eq!(p.columns, r.columns);
            assert_eq!(p.rows, r.rows, "{a}");
        }
        (Err(x), Err(y)) => assert_eq!(x, y),
        (x, y) => panic!("Divergence {a} {x:?} {y:?}"),
    }
}

#[test]
fn integer_blocks_match_general_interpreter() {
    let db = setup();
    let stats = "MIN(val),MAX(val),SUM(val),COUNT(val),COUNT(*),AVG(val)";
    for predicate in [
        "val IS NOT NULL",
        "val >= -100 AND val < 128",
        "val > 4000",
        "val > 9223372036854775807",
        "val < -9223372036854775808",
        "val <= 9223372036854775807",
        "val >= -9223372036854775808",
        "val > 0 AND val <= 0",
        "val < NULL",
        "val >= 17 AND val < 20",
        "197 >= val",
    ] {
        compare(&db, stats, predicate, "");
        compare(&db, stats, predicate, "LIMIT 1 OFFSET 2");
        compare(&db, &format!("g,{stats}"), predicate, "GROUP BY g");
        compare(
            &db,
            "g,SUM(val) AS total",
            predicate,
            "GROUP BY g ORDER BY total DESC, g ASC LIMIT 8 OFFSET 3",
        );
        compare(
            &db,
            "g,COUNT(*)",
            predicate,
            "GROUP BY g ORDER BY MAX(val) DESC LIMIT 20",
        );
    }
    for fields in [
        stats,
        "g,COUNT(*),SUM(val),AVG(val)",
        "g,COUNT(g),COUNT(*)",
        "g,MIN(val),MAX(val)",
    ] {
        let suffix = if fields.starts_with('g') {
            " GROUP BY g ORDER BY g"
        } else {
            ""
        };
        let r = db
            .execute(&format!("SELECT {fields} FROM a{suffix}"))
            .unwrap();
        let other = db
            .execute(&format!("SELECT {fields} FROM a WHERE 1=1{suffix}"))
            .unwrap();
        assert_eq!(r.rows, other.rows);
        assert!(r.plan.contains("Columnar"));
    }
}

#[test]
fn stale_or_overflowing_blocks_cannot_produce_a_result() {
    let db = setup();
    let query = "SELECT g,SUM(val) FROM a GROUP BY g ORDER BY g";
    let before = db.execute(query).unwrap();
    assert!(
        db.execute(&format!(
            "UPDATE a SET val=13;{query};INSERT INTO a VALUES (0,0,1,1)"
        ))
        .is_err()
    );
    assert_eq!(db.execute(query).unwrap(), before);
    db.execute(&format!(
        "BEGIN;DELETE FROM a WHERE id<500;{query};ROLLBACK"
    ))
    .unwrap();
    assert_eq!(db.execute(query).unwrap(), before);
    db.execute("UPDATE a SET val=9223372036854775807 WHERE id<200")
        .unwrap();
    let err = db.execute("SELECT SUM(val) FROM a").unwrap_err();
    assert!(err.contains("overflow"));
    compare(
        &db,
        "g, SUM(val)",
        "val > 3",
        "GROUP BY g ORDER BY g LIMIT 1 OFFSET 67",
    );
    compare(&db, "AVG(val),MIN(val),MAX(val)", "val > 0", "");
    db.execute("UPDATE a SET g=9223372036854775807 WHERE id=0;UPDATE a SET g=-9223372036854775808 WHERE id=1").unwrap();
    let fallback = db
        .execute("SELECT g,COUNT(*) FROM a GROUP BY g ORDER BY g")
        .unwrap();
    assert!(!fallback.plan.contains("Columnar"));
    assert_eq!(fallback.rows[1][0], Value::Int(i64::MIN));
    db.execute("UPDATE a SET g=NULL, val=NULL").unwrap();
    let rows = db
        .execute("SELECT g,SUM(val),COUNT(*),COUNT(val) FROM a GROUP BY g")
        .unwrap()
        .rows;
    assert_eq!(
        rows,
        [vec![
            Value::Null,
            Value::Null,
            Value::Int(5301),
            Value::Int(0)
        ]]
    );
}

#[test]
fn real_and_mixed_projections_keep_their_types() {
    let db = setup();
    for sql in [
        "SELECT SUM(other) FROM a",
        "SELECT SUM(val),AVG(id) FROM a",
        "SELECT SUM(val) FROM a WHERE val < 1.25",
        "SELECT SUM(val) FROM a WHERE val > 0 OR val IS NULL",
        "SELECT other, AVG(val) FROM a GROUP BY other",
        "SELECT SUM(val) FROM a WHERE other < -1",
    ] {
        assert!(!db.execute(sql).unwrap().plan.contains("Columnar"), "{sql}");
    }
}
