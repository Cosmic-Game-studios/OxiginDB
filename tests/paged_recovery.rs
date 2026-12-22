use oxigindb::{Database, SqlBatch, Value};
use std::fs::OpenOptions;
use std::io::{Read, Seek, Write};
const CACHE: usize = 1024 * 1024;

#[test]
fn damaged_header_and_invalid_cache_fail_without_opening_a_new_store() -> Result<(), String> {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("recover.oxdb");
    assert!(Database::create_paged(&path, 0).is_err());
    assert!(!path.exists());
    Database::create_paged(&path, CACHE)?.execute("CREATE TABLE t(id INT PRIMARY KEY)")?;
    let mut f = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();
    let mut prefix = [0; 24];
    f.read_exact(&mut prefix).unwrap();
    prefix[16] ^= 128;
    f.rewind().unwrap();
    f.write_all(&prefix).unwrap();
    f.sync_all().unwrap();
    drop(f);
    let bytes = std::fs::read(&path).unwrap();
    assert!(Database::open(&path).is_err());
    assert!(Database::open_existing(&path).is_err());
    assert!(Database::open_paged(&path, CACHE).is_err());
    assert_eq!(std::fs::read(path).unwrap(), bytes);
    Ok(())
}

#[test]
fn result_budget_aborts_transaction_and_bounded_scans_still_work() -> Result<(), String> {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("budget.oxdb");
    let db = Database::create_paged(&path, CACHE)?;
    db.execute("CREATE TABLE large(id INT PRIMARY KEY, payload TEXT)")?;
    let add = db.prepare("INSERT INTO large VALUES (?,?)")?;
    let mut values = [Value::Int(0), Value::Text("x".repeat(1024 * 1024))];
    for n in 0..18 {
        values[0] = Value::Int(n);
        add.execute(&db, &values)?;
    }
    let fail = db.execute("DELETE FROM large WHERE id=2; SELECT * FROM large");
    assert!(fail.unwrap_err().contains("working budget"));
    let mut page = SqlBatch::parse("SELECT * FROM large ORDER BY id DESC")?;
    page.cap_select_rows(3);
    let result = page.execute(&db)?;
    assert_eq!(result.rows.len(), 3);
    assert_eq!(result.rows[2][0], Value::Int(15));
    let n = db.execute("SELECT COUNT(*) FROM large WHERE id>=2 AND id<16")?;
    assert_eq!(n.rows[0][0], Value::Int(14));
    assert!(n.plan.contains("Index Count"));
    drop(db);
    let db = Database::open_existing(&path)?;
    assert_eq!(
        db.execute("SELECT id FROM large WHERE id=2")?.rows[0][0],
        Value::Int(2)
    );
    Ok(())
}

#[test]
fn replicated_indexes_totals_and_other_stores_advance_atomically() -> Result<(), String> {
    let d = tempfile::tempdir().unwrap();
    let create = |name: &str| Database::create_paged(d.path().join(name), CACHE);
    let primary = create("primary")?;
    let a = create("east")?;
    let b = create("west")?;
    primary.execute("CREATE TABLE events(id INT PRIMARY KEY, amount INT); INSERT INTO events VALUES(1,40),(2,2); CREATE UNIQUE INDEX uq ON events(amount)")?;
    primary.kv_set("status", "one", None)?;
    let base = primary.enable_replication()?;
    let mut snapshot = vec![];
    primary.send_replica(None, &mut snapshot)?;
    a.apply_replica(&snapshot[..])?;
    b.apply_replica(&snapshot[..])?;
    assert!(a.kv_set("status", "two", None).is_err());
    assert!(
        primary
            .execute("UPDATE events SET amount=3 WHERE id=2; INSERT INTO events VALUES(3,3)")
            .is_err()
    );
    SqlBatch::parse("DROP TABLE events")?.preview(&primary)?;
    assert_eq!(primary.replication_cursor()?, base);
    primary.execute("UPDATE events SET amount=3 WHERE id=2; INSERT INTO events VALUES(3,-1)")?;
    primary.doc_put("notes", "daily", &serde_json::json!({"ok":true}))?;
    primary.vector_upsert("chunks", "doc", &[1., 2.], "Hello", &serde_json::json!({}))?;
    primary.kv_set("status", "two", None)?;
    let mut changes = vec![];
    let head = primary.send_replica(Some(&base), &mut changes)?;
    let mut bad = changes.clone();
    *bad.last_mut().unwrap() ^= 1;
    assert!(a.apply_replica(&bad[..]).is_err());
    assert_eq!(a.replication_cursor()?, base);
    assert_eq!(a.kv_get("status")?.unwrap().value, "one");
    assert!(a.doc_get("notes", "daily")?.is_none());
    for db in [&a, &b] {
        assert_eq!(db.apply_replica(&changes[..])?, head);
        assert!(
            db.execute("EXPLAIN SELECT id FROM events WHERE amount=3")?
                .plan
                .contains("Index Seek")
        );
        assert_eq!(
            db.execute("SELECT SUM(amount) FROM events")?.rows[0][0],
            Value::Int(42)
        );
        assert_eq!(db.kv_get("status")?.unwrap().value, "two");
        assert!(db.doc_get("notes", "daily")?.is_some());
        assert_eq!(db.vector_search("chunks", &[1., 2.], 1)?[0].text, "Hello");
    }
    let mut fork = vec![];
    let other = create("other")?;
    other.enable_replication()?;
    other.send_replica(None, &mut fork)?;
    assert!(a.apply_replica(&fork[..]).is_err());
    primary.prune_replication(&head)?;
    assert!(primary.send_replica(Some(&base), Vec::new()).is_err());
    drop(a);
    assert_eq!(
        Database::open_existing(d.path().join("east"))?.replication_cursor()?,
        head
    );
    Ok(())
}
