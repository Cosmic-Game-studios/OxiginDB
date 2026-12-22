//! Differential checks against an independent stable sort of unsorted input.
use oxigindb::{Database, Value};

fn seed(db: &Database) {
    let labels = ["NULL", "''", "'É'", "'東京'", "'z'"];
    let values = (0..257)
        .map(|i| {
            let id = (i * 43) % 257; // primary-key order differs from insertion order
            let score = if id % 13 == 0 {
                "NULL".into()
            } else {
                (id % 17 - 8).to_string()
            };
            let price = if i % 23 == 0 {
                "NULL".into()
            } else {
                format!("{}.25", id % 11)
            };
            format!(
                "({id},{i},{score},{price},{},{})",
                labels[id as usize % 5],
                i % 5 == 0
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    db.execute(&format!(
        "CREATE TABLE t(id INT PRIMARY KEY, seq INT, score INT, price REAL, label TEXT, active BOOL);
         INSERT INTO t VALUES {values}"
    )).unwrap();
}

#[test]
fn pages_match_stable_sort_for_mixed_types_and_boundary_ties() {
    let db = Database::memory();
    seed(&db);
    let source = db
        .execute("SELECT id,seq,score,price,label,active FROM t")
        .unwrap();
    // Includes improving, deteriorating and tied input, as well as late
    // competitors that improve only on the second or third key.
    let orders: &[(&str, &[(usize, bool)])] = &[
        ("seq", &[(1, false)]),
        ("seq DESC", &[(1, true)]),
        ("score", &[(2, false)]),
        ("price DESC", &[(3, true)]),
        ("label", &[(4, false)]),
        ("active DESC", &[(5, true)]),
        (
            "active, label DESC, score",
            &[(5, false), (4, true), (2, false)],
        ),
        (
            "label DESC, price, seq DESC",
            &[(4, true), (3, false), (1, true)],
        ),
    ];
    for (order, keys) in orders {
        let mut expected = source.rows.clone();
        expected.sort_by(|a, b| {
            keys.iter()
                .map(|&(i, desc)| {
                    let ord = a[i].cmp(&b[i]);
                    if desc { ord.reverse() } else { ord }
                })
                .find(|ord| !ord.is_eq())
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        // Both sides of the 2K threshold, deep and out-of-range pages, and
        // saturating arithmetic without allocating the requested limit.
        for (limit, offset) in [
            (0, 0),
            (1, 0),
            (2, 1),
            (3, 7),
            (10, 0),
            (7, 121),
            (7, 122),
            (1, 250),
            (9, 256),
            (1, 257),
            (2, usize::MAX),
            (usize::MAX, 1),
        ] {
            let sql = format!("SELECT id FROM t ORDER BY {order} LIMIT {limit} OFFSET {offset}");
            let page = db.execute(&sql).unwrap();
            assert!(page.plan.contains("Top-K"), "{sql}");
            assert_eq!(page.columns, ["id"]);
            let ids: Vec<_> = expected
                .iter()
                .skip(offset)
                .take(limit)
                .map(|r| vec![r[0].clone()])
                .collect();
            assert_eq!(page.rows, ids, "{sql}");
        }
    }
}

fn check_pages(db: &Database, sql: &str) {
    let all = db.execute(sql).unwrap();
    assert!(all.rows.len() > 40);
    for offset in [0, 5, 14, all.rows.len() - 4, all.rows.len()] {
        let page = db
            .execute(&format!("{sql} LIMIT 6 OFFSET {offset}"))
            .unwrap();
        assert_eq!(page.columns, all.columns);
        assert!(page.plan.contains("Top-K"), "{sql}");
        assert_eq!(
            page.rows,
            all.rows[offset..(offset + 6).min(all.rows.len())],
            "{sql}"
        );
    }
}

#[test]
fn hidden_keys_and_left_join_preserve_unmatched_nulls_and_duplicate_order() {
    let db = Database::memory();
    seed(&db);
    db.execute(
        "CREATE TABLE u(n INT, name TEXT);
                INSERT INTO u VALUES (0,'A'),(0,'B'),(0,NULL),(1,'A'),(7,'Z')",
    )
    .unwrap();
    let sql = "SELECT t.id, u.name AS tag FROM t LEFT JOIN u ON t.score=u.n
               WHERE t.seq > 3 ORDER BY tag DESC, t.active, t.price DESC";
    check_pages(&db, sql);
    db.execute("CREATE INDEX ux ON u(n)").unwrap();
    check_pages(&db, sql);
    check_pages(
        &db,
        "SELECT t.id,u.name FROM t JOIN u ON t.score=u.n ORDER BY 2, t.score DESC",
    );
}

#[test]
fn classic_reopen_and_prepared_filters_do_not_reuse_old_boundaries() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("scores.oxdb");
    let db = Database::create(&path).unwrap();
    seed(&db);
    db.execute("CREATE INDEX ax ON t(active)").unwrap();
    let prepared = db
        .prepare("SELECT id FROM t WHERE active=? ORDER BY score DESC LIMIT 8 OFFSET 3")
        .unwrap();
    let check = |db: &Database| {
        for active in [true, false] {
            let all = db
                .execute(&format!(
                    "SELECT id FROM t WHERE active={active} ORDER BY score DESC"
                ))
                .unwrap();
            let page = prepared.execute(db, &[Value::Bool(active)]).unwrap();
            assert_eq!(page.rows, all.rows[3..11]);
            assert!(page.plan.contains("Top-K"));
        }
    };
    check(&db);
    db.execute("DELETE FROM t WHERE id < 11; UPDATE t SET score=999 WHERE seq >= 250")
        .unwrap();
    check(&db);
    drop(db);
    check(&Database::open_existing(path).unwrap());
}
