//! Differential checks against the same Paged engine before creating indexes.
use oxigindb::{Database, QueryResult, Value, Value::*};

const PLAN: &str = "Paged Index Extrema";
const MIB: usize = 1024 * 1024;
const DEFINITION: &str =
    "CREATE TABLE t(id INT NOT NULL, score INT, x REAL, label TEXT, active BOOL)";
const INDEXES: &str = "CREATE INDEX si ON t(score); CREATE INDEX xi ON t(x);
                       CREATE INDEX li ON t(label); CREATE INDEX ai ON t(active)";

fn same(scan: QueryResult, indexed: QueryResult) {
    assert_eq!(indexed.plan, PLAN);
    assert_eq!(indexed.columns, scan.columns);
    assert_eq!(indexed.rows, scan.rows);
    for (a, b) in indexed
        .rows
        .iter()
        .flatten()
        .zip(scan.rows.iter().flatten())
    {
        if let (Real(x), Real(y)) = (a, b) {
            assert_eq!(x.to_bits(), y.to_bits());
        }
    }
}

#[test]
fn endpoints_match_scans_for_exact_spans_nulls_ties_and_multiple_indexes() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::create_paged(dir.path().join("test"), MIB).unwrap();
    db.execute(DEFINITION).unwrap();
    db.execute(
        "INSERT INTO t VALUES (9,NULL,NULL,NULL,NULL),
        (7,2,-0.0,'a',FALSE),(4,-4,0.0,'a',NULL),(1,2,-0.0,'',TRUE),
        (5,8,2.25,'Ω',TRUE),(8,-4,-1.25,'x',FALSE)",
    )
    .unwrap();
    let mut statements = vec![
        "SELECT MIN(score),MAX(score) FROM t",
        "SELECT MAX(x),MIN(label),MIN(active),MAX(score),COUNT(*),COUNT(label) FROM t",
        "SELECT MIN(a.score) AS low, MAX(a.score) AS high FROM t a ORDER BY low LIMIT 1",
        "SELECT MAX(score) FROM t LIMIT 0",
        "SELECT MIN(score) FROM t OFFSET 1",
        "SELECT MIN(active),MAX(active) FROM t WHERE active=FALSE",
        "SELECT MAX(label),MIN(label) FROM t WHERE label>'a'",
        "SELECT MAX(x),MIN(x) FROM t WHERE x=0",
        "SELECT MAX(x) FROM t WHERE x<=0.0",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect::<Vec<_>>();
    for filter in [
        "score IS NULL",
        "score IS NOT NULL",
        "score=NULL",
        "score=2",
        "score < 2",
        "2 <= score",
        "-4 < score AND score <= 8",
        "score > 2 AND score < 2",
        "score IS NULL AND score >= 1",
        "score > 30",
    ] {
        statements.push(format!(
            "SELECT COUNT(*),COUNT(score),MIN(score),MAX(score),COUNT(id) FROM t WHERE {filter}"
        ));
    }
    let scans: Vec<_> = statements
        .iter()
        .map(|sql| db.execute(sql).unwrap())
        .collect();
    db.execute(INDEXES).unwrap();
    for (sql, scan) in statements.iter().zip(scans) {
        let explain = db.execute(&format!("EXPLAIN {sql}")).unwrap();
        assert_eq!(explain.rows[0][1], Text(PLAN.into()));
        same(scan, db.execute(sql).unwrap());
    }
    for sql in [
        "SELECT MIN(id) FROM t",
        "SELECT MAX(x) FROM t WHERE score > 1",
        "SELECT MAX(score),COUNT(x) FROM t WHERE score>1",
        "SELECT MAX(score) FROM t WHERE score>1 AND active=TRUE",
        "SELECT MIN(score) FROM t WHERE score>2.5",
        "SELECT MAX(x),MIN(score) FROM t WHERE score<2",
        "SELECT MIN(score),SUM(score) FROM t",
        "SELECT MAX(score) FROM t GROUP BY active",
        "SELECT MAX(a.score) FROM t a JOIN t b ON a.id=b.id",
    ] {
        assert!(!db.execute(sql).unwrap().plan.contains(PLAN), "{sql}");
    }
}

#[test]
fn prepared_extremes_empty_sets_and_old_snapshots() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::create_paged(dir.path().join("test"), MIB).unwrap();
    db.execute(DEFINITION).unwrap();
    db.execute(INDEXES).unwrap();
    let sql = "SELECT MIN(score),MAX(score),COUNT(score),COUNT(*) FROM t";
    for n in 0..=1 {
        assert_eq!(
            db.execute(sql).unwrap().rows,
            vec![vec![Null, Null, Int(0), Int(n)]]
        );
        if n == 0 {
            db.execute("INSERT INTO t VALUES(0,NULL,NULL,NULL,NULL)")
                .unwrap();
        }
    }
    let add = db.prepare("INSERT INTO t VALUES(?, ?, ?, ?, ?)").unwrap();
    for (id, n, x, s) in [(1, i64::MIN, -0.0, "a\0\0"), (2, i64::MAX, 0.0, "a\0z")] {
        add.execute(
            &db,
            &[Int(id), Int(n), Real(x.into()), Text(s.into()), Bool(true)],
        )
        .unwrap();
    }
    let query = db
        .prepare("SELECT MIN(score),MAX(score),COUNT(*) FROM t WHERE score>=? AND score<=?")
        .unwrap();
    for (args, row) in [
        (
            [Int(i64::MIN), Int(i64::MAX)],
            vec![Int(i64::MIN), Int(i64::MAX), Int(2)],
        ),
        (
            [Int(i64::MIN), Int(0)],
            vec![Int(i64::MIN), Int(i64::MIN), Int(1)],
        ),
        ([Null, Int(0)], vec![Null, Null, Int(0)]),
    ] {
        let result = query.execute(&db, &args).unwrap();
        assert_eq!(result.plan, PLAN);
        assert_eq!(result.rows, vec![row]);
    }
    let view = db.read_snapshot().unwrap();
    db.execute("DELETE FROM t WHERE id=1; DROP INDEX si")
        .unwrap();
    let old = view
        .execute("SELECT MIN(label),MAX(label),MIN(x),MAX(x) FROM t")
        .unwrap();
    assert_eq!(
        old.rows[0][..2],
        [Text("a\0\0".into()), Text("a\0z".into())]
    );
    for v in &old.rows[0][2..] {
        assert!(matches!(v,Real(x) if x.is_sign_negative()));
    }
    assert_eq!(view.execute(sql).unwrap().plan, PLAN);
    assert_ne!(db.execute(sql).unwrap().plan, PLAN);
    let new = db.execute("SELECT MAX(x) FROM t").unwrap();
    assert!(matches!(new.rows[0][0],Value::Real(x) if x.is_sign_positive()));
}

#[test]
fn exact_like_prefix_stops_before_successor_and_excludes_nulls() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::create_paged(dir.path().join("test"), MIB).unwrap();
    db.execute("CREATE TABLE t(s TEXT); CREATE INDEX ix ON t(s); INSERT INTO t VALUES (NULL)")
        .unwrap();
    let add = db.prepare("INSERT INTO t VALUES(?)").unwrap();
    for s in [
        "a",
        "a\0",
        "a\u{10ffff}",
        "b",
        "\u{d7ff}x",
        "\u{e000}",
        "\u{10ffff}",
        "\u{10ffff}z",
    ] {
        add.execute(&db, &[Text(s.into())]).unwrap();
    }
    let stmt = db
        .prepare("SELECT MIN(s), MAX(s), COUNT(*) FROM t WHERE s LIKE ?")
        .unwrap();
    for (pattern, lo, hi, n) in [
        ("a%", "a", "a\u{10ffff}", 3),
        ("a\0%", "a\0", "a\0", 1),
        ("\u{d7ff}%", "\u{d7ff}x", "\u{d7ff}x", 1),
        ("\u{10ffff}%", "\u{10ffff}", "\u{10ffff}z", 2),
    ] {
        let r = stmt.execute(&db, &[Text(pattern.into())]).unwrap();
        assert_eq!(r.plan, PLAN);
        assert_eq!(r.rows, vec![vec![Text(lo.into()), Text(hi.into()), Int(n)]]);
    }
    let r = stmt.execute(&db, &[Text("a_".into())]).unwrap();
    assert_ne!(r.plan, PLAN);
    assert_eq!(
        r.rows,
        vec![vec![Text("a\0".into()), Text("a\u{10ffff}".into()), Int(2)]]
    );
}

#[test]
fn repeated_large_text_endpoints_obey_the_output_budget() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::create_paged(dir.path().join("test"), MIB).unwrap();
    db.execute("CREATE TABLE t(k TEXT PRIMARY KEY)").unwrap();
    let add = db.prepare("INSERT INTO t VALUES(?)").unwrap();
    add.execute(&db, &[Text("x".repeat(256 * 1024))]).unwrap();
    let fields = vec!["MAX(k)"; 65].join(",");
    assert_eq!(db.execute("SELECT MAX(k) FROM t").unwrap().plan, PLAN);
    assert!(
        db.execute(&format!("SELECT {fields} FROM t"))
            .unwrap_err()
            .contains("16 MiB")
    );
}
