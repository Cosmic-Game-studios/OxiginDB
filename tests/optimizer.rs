use oxigindb::{
    Database, Value,
    Value::{Int, Text},
};

fn paged() -> (tempfile::TempDir, Database) {
    let temp = tempfile::tempdir().unwrap();
    let db = Database::create_paged(temp.path().join("paths.oxdb"), 1 << 20).unwrap();
    (temp, db)
}
fn detail(db: &Database, sql: &str) -> String {
    let plan = db.execute(&format!("EXPLAIN {sql}")).unwrap();
    let Text(s) = &plan.rows[0][2] else {
        panic!("missing explain details")
    };
    s.clone()
}

#[test]
fn bounded_competition_and_residuals() -> Result<(), String> {
    let (_temp, db) = paged();
    let values = (0..180)
        .map(|id| format!("({id}, {}, {}, 'x{id}')", id % 2, id % 91))
        .collect::<Vec<_>>()
        .join(",");
    db.execute(&format!(
        "CREATE TABLE t(id INT PRIMARY KEY,broad INT,narrow INT,name TEXT);
        INSERT INTO t VALUES {values}; CREATE INDEX by_broad ON t(broad);
        CREATE INDEX by_narrow ON t(narrow); CREATE UNIQUE INDEX by_name ON t(name)"
    ))?;
    for p in [
        "broad=1 AND narrow=1",
        "narrow=1 AND broad=1",
        "broad>=0 AND narrow>89",
    ] {
        let q = format!("SELECT id FROM t WHERE {p}");
        let d = detail(&db, &q);
        assert!(
            d.contains("by_narrow")
                && d.contains("2 bounded index probes")
                && d.contains("recheck"),
            "{d}"
        );
        assert_eq!(
            db.execute(&q)?.rows,
            [vec![Int(if p.contains('>') { 90 } else { 1 })]]
        );
    }
    let q = "SELECT id FROM t WHERE broad=0 AND narrow=1 AND name='x92'";
    assert!(detail(&db, q).contains("by_name"));
    assert_eq!(db.execute(q)?.rows, [vec![Int(92)]]);
    let q = "SELECT id FROM t WHERE broad=1 AND 92=id";
    assert!(detail(&db, q).contains("PRIMARY"));
    assert!(db.execute(q)?.rows.is_empty());
    assert!(
        db.execute("SELECT id FROM t WHERE id=2.5 AND broad=0")?
            .rows
            .is_empty()
    );
    assert!(
        db.execute(
            "SELECT id FROM t WHERE broad=0 AND (narrow=1 OR narrow=2) ORDER BY id LIMIT 2 OFFSET 1"
        )?
        .rows
            == [vec![Int(92)]]
    );
    assert_eq!(
        db.execute("SELECT COUNT(*) FROM t WHERE NOT (id=2 AND broad=1)")?
            .rows,
        [vec![Int(180)]]
    );
    let q = "SELECT id FROM t WHERE broad=0 OR id=1";
    assert!(detail(&db, q) == "t");
    assert_eq!(db.execute(q)?.rows.len(), 91);
    Ok(())
}

#[test]
fn page_fits_even_when_the_skipped_payload_exceeds_the_work_budget() -> Result<(), String> {
    let (_temp, db) = paged();
    db.execute("CREATE TABLE t(id INT PRIMARY KEY, priority INT, body TEXT, label TEXT)")?;
    let put = db.prepare("INSERT INTO t VALUES (?, ?, ?, ?)")?;
    let mut args = [
        Int(0),
        Int(0),
        Text("界".repeat(350_000)),
        Text("yes".into()),
    ];
    for id in 0..20 {
        args[0] = Int(id);
        args[1] = Int(19 - id);
        put.execute(&db, &args)?;
    }
    let q = "SELECT id,body FROM t WHERE NOT(label='no' OR label IS NULL) ORDER BY priority LIMIT 2 OFFSET 17";
    let result = db.execute(q)?;
    assert!(result.plan.contains("Late Top-K"));
    assert_eq!(result.rows.len(), 2);
    for (id, row) in [2, 1].into_iter().zip(&result.rows) {
        assert_eq!(row[0], Int(id));
        assert_eq!(row[1], args[2]);
    }
    assert!(
        db.execute("SELECT body FROM t ORDER BY priority LIMIT 20")
            .unwrap_err()
            .contains("working budget")
    );
    assert_eq!(
        db.execute("SELECT COUNT(*) FROM t GROUP BY label ORDER BY label")?
            .rows,
        [vec![Int(20)]]
    );
    assert_eq!(db.execute("SELECT label FROM t WHERE id IS NOT NULL AND label LIKE 'y%' ORDER BY priority DESC LIMIT 1")?.rows,[vec![Text("yes".into())]]);
    Ok(())
}

fn words(chars: &[char], size: usize) -> Vec<String> {
    let mut result = vec![String::new()];
    let mut start = 0;
    for _ in 0..size {
        let end = result.len();
        for i in start..end {
            for c in chars {
                let mut next = result[i].clone();
                next.push(*c);
                result.push(next);
            }
        }
        start = end;
    }
    result
}
// Independent finite reference. '%' consumes every possible number of scalars.
fn matches_pattern(input: &[char], pattern: &[char]) -> bool {
    match pattern.split_first() {
        None => input.is_empty(),
        Some(('%', tail)) => (0..=input.len()).any(|n| matches_pattern(&input[n..], tail)),
        Some((c, tail)) => {
            !input.is_empty() && (*c == '_' || input[0] == *c) && matches_pattern(&input[1..], tail)
        }
    }
}

#[test]
fn exhaustive_short_prefixes_preserve_nulls_order_escapes_and_residuals() -> Result<(), String> {
    let (_dir, file) = paged();
    let alphabet = ['a', '\0', 'λ', char::MAX, '_', '%'];
    let inputs = words(&alphabet, 2);
    let patterns = words(&alphabet, 3);
    assert_eq!((inputs.len(), patterns.len()), (43, 259));
    for db in [&file, &Database::memory()] {
        db.execute("CREATE TABLE test(id INT PRIMARY KEY, title TEXT);CREATE INDEX by_title ON test(title);INSERT INTO test VALUES(1000,NULL)")?;
        let add = db.prepare("INSERT INTO test VALUES(?,?)")?;
        for (i, s) in inputs.iter().enumerate() {
            add.execute(db, &[Int(i as i64), Text(s.clone())])?;
        }
        let count = db.prepare("SELECT COUNT(*) FROM test WHERE title LIKE ?")?;
        let rows = db.prepare("SELECT id FROM test WHERE title LIKE ?")?;
        for pattern in &patterns {
            let chars = pattern.chars().collect::<Vec<_>>();
            let expected = inputs
                .iter()
                .enumerate()
                .filter(|(_, s)| matches_pattern(&s.chars().collect::<Vec<_>>(), &chars))
                .map(|(i, _)| vec![Int(i as i64)])
                .collect::<Vec<_>>();
            let param = [Text(pattern.clone())];
            let reply = count.execute(db, &param)?;
            assert_eq!(
                reply.rows,
                [vec![Int(expected.len() as i64)]],
                "{pattern:?}"
            );
            assert_eq!(rows.execute(db, &param)?.rows, expected, "{pattern:?}");
        }
        assert_eq!(count.execute(db, &[Value::Null])?.rows, [vec![Int(0)]]);
    }
    Ok(())
}
