//! OFFSET can count postings only when each one survives in cursor order.
use oxigindb::{Database, Value::Int};

fn fixture() -> (tempfile::TempDir, Database) {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::create_paged(dir.path().join("offset.oxdb"), 1 << 20).unwrap();
    db.execute(
        "CREATE TABLE t(id INT PRIMARY KEY, score INT, note TEXT);
         CREATE INDEX by_score ON t(score);
         INSERT INTO t VALUES
            (7,NULL,'g'),(3,5,'c'),(2,1,'b'),(4,5,'d'),
            (9,NULL,'i'),(6,5,'f'),(1,1,'a'),(8,3,'h'),(5,NULL,'e')",
    )
    .unwrap();
    (dir, db)
}

#[test]
fn each_page_matches_the_requested_slice_including_ties_and_nulls() {
    let (_dir, db) = fixture();
    for (tail, expected) in [
        ("", &[7, 3, 2, 4, 9, 6, 1, 8, 5][..]),
        ("ORDER BY score", &[7, 9, 5, 2, 1, 8, 3, 4, 6]),
        ("ORDER BY score DESC", &[3, 4, 6, 8, 2, 1, 7, 9, 5]),
        ("WHERE score = 5", &[3, 4, 6]),
        ("WHERE score IS NULL ORDER BY score DESC", &[7, 9, 5]),
        (
            "WHERE score IS NOT NULL ORDER BY score",
            &[2, 1, 8, 3, 4, 6],
        ),
        (
            "WHERE 1 <= score AND score < 5 ORDER BY score DESC",
            &[8, 2, 1],
        ),
        (
            "WHERE score > 1 AND 5 >= score ORDER BY score",
            &[8, 3, 4, 6],
        ),
        ("WHERE id >= 4 ORDER BY id DESC", &[9, 8, 7, 6, 5, 4]),
    ] {
        for offset in 1..=expected.len() + 1 {
            for limit in [1, 2, 4, 12] {
                let sql = format!("SELECT id FROM t {tail} LIMIT {limit} OFFSET {offset}");
                let page = db.execute(&sql).unwrap();
                let want = expected
                    .iter()
                    .skip(offset)
                    .take(limit)
                    .map(|&id| vec![Int(id)])
                    .collect::<Vec<_>>();
                assert_eq!(page.rows, want, "{sql}");
                assert!(page.plan.contains("Early Offset"), "{sql}: {}", page.plan);
            }
        }
    }
}

#[test]
fn sparse_table_rank_and_index_ties_survive_updates_and_reopen() {
    let (dir, db) = fixture();
    db.execute(
        "DELETE FROM t WHERE id=7 OR id=2;
         UPDATE t SET score=5 WHERE id=1;
         INSERT INTO t VALUES(7,5,'new')",
    )
    .unwrap();
    drop(db);
    let db = Database::open_existing(dir.path().join("offset.oxdb")).unwrap();
    let page = db.execute("SELECT id FROM t LIMIT 3 OFFSET 1").unwrap();
    assert_eq!(page.rows, [[Int(4)], [Int(9)], [Int(6)]]);
    assert!(page.plan.contains("Early Offset"));
    let page = db
        .execute("SELECT id FROM t ORDER BY score DESC LIMIT 3 OFFSET 2")
        .unwrap();
    assert_eq!(page.rows, [[Int(6)], [Int(1)], [Int(7)]]);
    assert!(
        db.execute("SELECT id FROM t ORDER BY score DESC LIMIT 0 OFFSET 3")
            .unwrap()
            .rows
            .is_empty()
    );
    assert!(
        db.execute("SELECT id FROM t ORDER BY id LIMIT 2 OFFSET 2147483647")
            .unwrap()
            .rows
            .is_empty()
    );
}

#[test]
fn prepared_page_without_limit_respects_the_reader_snapshot() {
    let (_dir, db) = fixture();
    let statement = db
        .prepare("SELECT id FROM t WHERE score >= ? ORDER BY score DESC OFFSET 3")
        .unwrap();
    let snapshot = db.read_snapshot().unwrap();
    db.execute("INSERT INTO t VALUES(10,9,'new')").unwrap();
    let before = snapshot.query(&statement, &[Int(3)]).unwrap();
    let after = statement.execute(&db, &[Int(3)]).unwrap();
    assert_eq!(before.rows, [[Int(8)]]);
    assert_eq!(after.rows, [[Int(6)], [Int(8)]]);
    assert!(before.plan.contains("Early Offset"));
    assert!(after.plan.contains("Early Offset"));
}

#[test]
fn crossing_btree_pages_skips_whole_runs_and_part_of_the_next() {
    let (_dir, db) = fixture();
    // Interleaved groups with more postings than fit on one leaf.
    let data = (0..1800)
        .map(|id| format!("({id},{})", id % 3))
        .collect::<Vec<_>>()
        .join(",");
    db.execute(&format!(
        "CREATE TABLE events(seq INT, category INT);
         CREATE INDEX events_category ON events(category);
         INSERT INTO events VALUES {data}"
    ))
    .unwrap();
    for offset in [1, 598, 600, 601, 1198, 1200, 1732, 1799] {
        let query =
            format!("SELECT seq FROM events ORDER BY category DESC LIMIT 5 OFFSET {offset}");
        let result = db.execute(&query).unwrap();
        let expected = (offset..(offset + 5).min(1800))
            .map(|n| vec![Int((n % 600) * 3 + 2 - n / 600)])
            .collect::<Vec<_>>();
        assert_eq!(result.rows, expected, "{query}");
        assert!(result.plan.contains("Early Offset"));
    }
}

#[test]
fn residual_filters_joins_groups_and_sorts_keep_offset_after_evaluation() {
    let (_dir, db) = fixture();
    db.execute("CREATE TABLE tags(k INT); INSERT INTO tags VALUES(5),(5),(1)")
        .unwrap();
    for (query, expected) in [
        (
            "SELECT id FROM t WHERE score >= 1 AND note <> 'c' ORDER BY score DESC",
            6,
        ),
        ("SELECT id FROM t WHERE score > 1.5 ORDER BY score", 3),
        (
            "SELECT id FROM t WHERE score = 1 OR score IS NULL ORDER BY score",
            9,
        ),
        ("SELECT id FROM t WHERE score >= 1", 2),
        ("SELECT id FROM t ORDER BY score DESC, id DESC", 4),
        ("SELECT id FROM t ORDER BY note", 2),
        (
            "SELECT t.id FROM t JOIN tags ON t.score=tags.k ORDER BY t.score DESC",
            3,
        ),
        ("SELECT score FROM t GROUP BY score ORDER BY score DESC", 3),
    ] {
        let sql = format!("{query} LIMIT 1 OFFSET 1");
        let page = db.execute(&sql).unwrap();
        assert_eq!(page.rows, [[Int(expected)]], "{sql}");
        assert!(!page.plan.contains("Early Offset"), "{sql}: {}", page.plan);
    }
}
