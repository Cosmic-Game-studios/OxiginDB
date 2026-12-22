use Value::{Int, Null, Text};
use oxigindb::{Database, QueryResult, Value};

fn paged(dir: &tempfile::TempDir) -> Result<Database, String> {
    Database::create_paged(dir.path().join("joins.oxdb"), 4 * 1024 * 1024)
}

fn compare(db: &Database, reference: &Database, sql: &str) -> Result<QueryResult, String> {
    let expected = reference.execute(sql)?;
    let result = db.execute(sql)?;
    assert_eq!(result.columns, expected.columns, "{sql}");
    assert_eq!(result.rows, expected.rows, "{sql}");
    Ok(result)
}

#[test]
fn all_short_nullable_key_sequences_match_independent_nested_loops() -> Result<(), String> {
    let dir = tempfile::tempdir().unwrap();
    let db = paged(&dir)?;
    let domain = [Null, Int(-1), Int(7)];
    let mut keys = Vec::new();
    // Enumerate all 3^3 length-three sequences, retaining their row positions.
    for mut n in 0..27 {
        for _ in 0..3 {
            keys.push(domain[n % 3].clone());
            n /= 3;
        }
    }
    let values = keys
        .iter()
        .enumerate()
        .map(|(i, k)| format!("({i},{k})"))
        .collect::<Vec<_>>()
        .join(",");
    db.execute(&format!(
        "CREATE TABLE t(id INT PRIMARY KEY, k INT); INSERT INTO t VALUES {values}"
    ))?;
    for left in [false, true] {
        let how = if left { "LEFT JOIN" } else { "JOIN" };
        let sql = format!("SELECT a.id,b.id FROM t a {how} t b ON b.k=a.k");
        let mut expected = Vec::new();
        for (i, a) in keys.iter().enumerate() {
            let before = expected.len();
            for (j, b) in keys.iter().enumerate() {
                if *a != Null && a == b {
                    expected.push(vec![Int(i as i64), Int(j as i64)]);
                }
            }
            if left && expected.len() == before {
                expected.push(vec![Int(i as i64), Null]);
            }
        }
        let all = db.execute(&sql)?;
        assert!(all.plan.contains("Paged Hash Join"), "{}", all.plan);
        assert_eq!(all.rows, expected);
        assert_eq!(
            db.execute(&format!("{sql} LIMIT 7 OFFSET 31"))?.rows,
            expected[31..38]
        );
        assert!(db.execute(&format!("{sql} LIMIT 0"))?.rows.is_empty());
        assert!(
            db.execute(&format!("{sql} LIMIT 5 OFFSET 5000"))?
                .rows
                .is_empty()
        );
    }
    Ok(())
}

#[test]
fn null_extension_happens_after_on_and_before_where_even_for_collisions() -> Result<(), String> {
    let dir = tempfile::tempdir().unwrap();
    let db = paged(&dir)?;
    db.execute(
        "CREATE TABLE a(id INT PRIMARY KEY,k TEXT); CREATE TABLE b(k TEXT,tag TEXT);
                INSERT INTO a VALUES(1,'abc'),(2,'ABC'),(3,NULL),(4,'abc'),(5,'')",
    )?;
    let sql = "SELECT a.id,b.tag FROM a LEFT JOIN b ON a.k=b.k";
    assert_eq!(db.execute(sql)?.rows.len(), 5);
    // A one-row build has one bucket. Every non-null probe collides.
    db.execute("INSERT INTO b VALUES('abc','reject')")?;
    let filtered = db.execute(&format!("{sql} WHERE b.tag IS NULL"))?;
    assert!(filtered.plan.contains("Paged Hash Join"));
    assert_eq!(
        filtered.rows,
        [vec![Int(2), Null], vec![Int(3), Null], vec![Int(5), Null]]
    );
    db.execute("INSERT INTO b VALUES(NULL,'never'),('abc','first'),('abc','second'),('',NULL)")?;
    assert_eq!(
        db.execute(&format!("{sql} WHERE b.tag='second' OR b.k IS NULL"))?
            .rows,
        [
            vec![Int(1), Text("second".into())],
            vec![Int(2), Null],
            vec![Int(3), Null],
            vec![Int(4), Text("second".into())]
        ]
    );
    let key = Text("Ω\0α".into());
    db.prepare("INSERT INTO a VALUES(6,?)")?
        .execute(&db, std::slice::from_ref(&key))?;
    db.prepare("INSERT INTO b VALUES(?,'unicode')")?
        .execute(&db, &[key])?;
    assert_eq!(
        db.execute(&format!("{sql} WHERE a.id=6"))?.rows,
        [vec![Int(6), Text("unicode".into())]]
    );
    Ok(())
}

#[test]
fn signed_zero_boolean_ordering_and_aggregates_track_classic() -> Result<(), String> {
    let dir = tempfile::tempdir().unwrap();
    let db = paged(&dir)?;
    let reference = Database::memory();
    compare(
        &db,
        &reference,
        "CREATE TABLE a(id INT PRIMARY KEY, n REAL, flag BOOL);
        CREATE TABLE b(id INT PRIMARY KEY, n REAL, flag BOOL);
        INSERT INTO a VALUES(3,0.0,true),(2,-0.0,false),(5,NULL,NULL),(1,3.5,false);
        INSERT INTO b VALUES(10,-0.0,true),(4,NULL,true),(9,3.5,NULL),(2,0.0,false),(6,3.5,true)",
    )?;
    for sql in [
        "SELECT a.id,b.id FROM a JOIN b ON a.n=b.n",
        "SELECT a.id,b.id FROM a LEFT JOIN b ON b.flag=a.flag ORDER BY a.id DESC LIMIT 5 OFFSET 1",
        "SELECT a.id FROM a LEFT JOIN b ON a.n=b.n ORDER BY b.id DESC,a.id LIMIT 4 OFFSET 2",
        "SELECT a.flag,COUNT(*),COUNT(b.n),SUM(b.id) FROM a LEFT JOIN b ON a.flag=b.flag GROUP BY a.flag ORDER BY SUM(b.id) DESC",
        "SELECT a.*,b.* FROM a JOIN b ON a.flag=b.flag WHERE a.id>=2 AND b.n IS NOT NULL",
        "SELECT COUNT(*),SUM(b.n),AVG(b.n) FROM a JOIN b ON a.n=b.n",
    ] {
        let result = compare(&db, &reference, sql)?;
        assert!(
            result.plan.contains("Paged Hash Join"),
            "{sql}: {}",
            result.plan
        );
    }
    Ok(())
}

#[test]
fn pinned_prepared_reads_and_reopened_index_use_their_own_layouts() -> Result<(), String> {
    let dir = tempfile::tempdir().unwrap();
    let db = paged(&dir)?;
    db.execute(
        "CREATE TABLE a(id INTEGER PRIMARY KEY); CREATE TABLE b(id INT, name TEXT);
                INSERT INTO a VALUES(1),(2),(3); INSERT INTO b VALUES(1,'a'),(1,'b'),(2,'second')",
    )?;
    let select = "SELECT a.id,b.name FROM a LEFT JOIN b ON a.id=b.id";
    let prepared = db.prepare(&format!("{select} WHERE a.id >= ?"))?;
    let explain = format!("EXPLAIN {select}");
    assert!(db.execute(&explain)?.plan.contains("Paged Hash Join"));
    let view = db.read_snapshot()?;
    let before = view.query(&prepared, &[Int(2)])?;
    assert_eq!(
        before.rows,
        [vec![Int(2), Text("second".into())], vec![Int(3), Null]]
    );
    db.execute("INSERT INTO b VALUES(3,'third'); CREATE INDEX by_id ON b(id)")?;
    assert!(db.execute(&explain)?.plan.contains("Paged Index Join"));
    let current = prepared.execute(&db, &[Int(2)])?;
    assert_eq!(current.rows[1], [Int(3), Text("third".into())]);
    assert!(current.plan.contains("Paged Index Join"));
    let old = view.query(&prepared, &[Int(2)])?;
    assert_eq!(old.rows, before.rows);
    assert!(old.plan.contains("Paged Hash Join"));
    drop(view);
    drop(db);
    let db = Database::open_existing(dir.path().join("joins.oxdb"))?;
    assert!(db.execute(select)?.plan.contains("Paged Index Join"));
    let changed = db.execute(&format!("DROP INDEX by_id; {select}"))?;
    assert!(changed.plan.contains("Paged Hash Join"));
    assert_eq!(changed.rows.len(), 4);
    Ok(())
}

#[test]
fn mixed_numeric_keys_skew_and_large_payloads_fall_back_without_partial_results()
-> Result<(), String> {
    let dir = tempfile::tempdir().unwrap();
    let db = paged(&dir)?;
    db.execute(
        "CREATE TABLE a(id INT PRIMARY KEY); CREATE TABLE b(n REAL);
        INSERT INTO a VALUES(1),(9007199254740993);
        INSERT INTO b VALUES(1.0),(9007199254740992.0),(1.5),(NULL)",
    )?;
    let mixed = db.execute("SELECT a.id FROM a JOIN b ON a.id=b.n")?;
    assert!(mixed.plan.contains("Nested Loop Join"));
    assert_eq!(mixed.rows, [vec![Int(1)]]);
    let rows = vec!["(1)"; 4097].join(",");
    db.execute(&format!(
        "CREATE TABLE skew(k INT); INSERT INTO skew VALUES {rows}"
    ))?;
    let skew = db.execute("SELECT COUNT(*),COUNT(s.k) FROM a LEFT JOIN skew s ON s.k=a.id")?;
    assert!(skew.plan.contains("Nested Loop Join"), "{}", skew.plan);
    assert_eq!(skew.rows, [vec![Int(4098), Int(4097)]]);
    db.execute("CREATE TABLE wide(k INT, payload TEXT); INSERT INTO wide VALUES(1,'short')")?;
    db.prepare("INSERT INTO wide VALUES(1,?)")?
        .execute(&db, &[Text("x".repeat(8 * 1024 * 1024))])?;
    let wide = db.execute("SELECT a.id,w.k FROM a LEFT JOIN wide w ON a.id=w.k")?;
    assert!(wide.plan.contains("Nested Loop Join"), "{}", wide.plan);
    assert_eq!(
        wide.rows,
        [
            vec![Int(1), Int(1)],
            vec![Int(1), Int(1)],
            vec![Int(9007199254740993), Null]
        ]
    );
    Ok(())
}
