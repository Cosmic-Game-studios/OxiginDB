use oxigindb::{Database, Value::Int};
use std::fs;

const CACHE: usize = 1 << 20;
const SETUP: &str = "CREATE TABLE t(id INT PRIMARY KEY, label TEXT, n INT);
    CREATE UNIQUE INDEX uq ON t(label);
    CREATE INDEX idx ON t(n);
    INSERT INTO t VALUES (1, 'integrity-marker-7j3g', 20), (2, NULL, NULL), (3, NULL, 42);
    UPDATE t SET n = -7 WHERE id = 1; DELETE FROM t WHERE id = 3;";

#[test]
fn offline_verification_never_creates_or_repairs_and_live_checks_keep_appending()
-> Result<(), String> {
    let dir = tempfile::tempdir().unwrap();
    for paged in [false, true] {
        let path = dir.path().join(if paged { "paged" } else { "classic" });
        assert!(Database::verify_file(&path).is_err());
        assert!(!path.exists());
        let db = if paged {
            Database::create_paged(&path, CACHE)?
        } else {
            Database::create(&path)?
        };
        db.execute(SETUP)?;
        db.execute("BEGIN; INSERT INTO t VALUES (8, NULL, 13); ROLLBACK;")?;
        if paged {
            db.enable_replication()?;
        }
        db.verify_integrity()?;
        db.execute("INSERT INTO t VALUES (4, NULL, 12)")?;
        db.verify_integrity()?;
        let copy = path.with_extension("copy");
        db.snapshot(&copy)?;
        Database::verify_file(&copy)?;
        drop(db);
        let raw = fs::read(&path).unwrap();
        Database::verify_file(&path)?;
        assert_eq!(fs::read(&path).unwrap(), raw);
        let db = Database::open_existing(&path)?;
        assert_eq!(db.execute("SELECT SUM(n) FROM t")?.rows, [vec![Int(5)]]);
        db.verify_integrity()?;
    }
    Ok(())
}

#[test]
fn classic_short_last_frame_is_preserved_exactly_before_recovery() -> Result<(), String> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("classic.oxdb");
    let db = Database::create(&path)?;
    db.execute(SETUP)?;
    let end = db.schema()?.bytes as usize;
    db.execute("DELETE FROM t; DROP TABLE t;")?;
    drop(db);
    let mut raw = fs::read(&path).unwrap();
    raw.pop();
    fs::write(&path, &raw).unwrap();
    assert!(
        Database::verify_file(&path)
            .unwrap_err()
            .contains("Incomplete")
    );
    assert_eq!(fs::read(&path).unwrap(), raw);
    assert_eq!(dir.path().read_dir().unwrap().count(), 1);
    let db = Database::open_existing(&path)?;
    let tail = db.recovered_tail()?.unwrap();
    assert_eq!(tail.parent().unwrap(), dir.path());
    assert_eq!(fs::read(&tail).unwrap(), &raw[end..]);
    assert_eq!(db.schema()?.bytes as usize, end);
    db.verify_integrity()?;
    db.execute("INSERT INTO t VALUES (5, NULL, 100)")?;
    drop(db);
    Database::verify_file(&path)?;
    let db = Database::open_existing(&path)?;
    assert!(db.recovered_tail()?.is_none());
    assert_eq!(db.schema()?.tables[0].rows, 3);
    assert_eq!(fs::read(tail).unwrap(), &raw[end..]);
    Ok(())
}

#[test]
fn malformed_transaction_prefix_is_never_treated_as_an_interrupted_append() -> Result<(), String> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("classic");
    let db = Database::create(&path)?;
    db.execute(SETUP)?;
    let end = db.schema()?.bytes as usize;
    db.execute("DELETE FROM t WHERE id = 1")?;
    drop(db);
    let mut raw = fs::read(&path).unwrap();
    raw.truncate(end + 16 + 12);
    raw[end + 16 + 4] = 0;
    fs::write(&path, &raw).unwrap();
    assert!(Database::open(&path).is_err());
    assert_eq!(fs::read(&path).unwrap(), raw);
    assert_eq!(dir.path().read_dir().unwrap().count(), 1);
    Ok(())
}

#[test]
fn physical_page_checks_reject_damaged_data_and_torn_page_lengths() -> Result<(), String> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("paged");
    Database::create_paged(&path, CACHE)?.execute(SETUP)?;
    let bytes = fs::read(&path).unwrap();
    let needle = b"integrity-marker-7j3g";
    let mut damaged = bytes.clone();
    let mut changed = 0;
    for (i, _) in bytes
        .windows(needle.len())
        .enumerate()
        .filter(|(_, s)| *s == needle)
    {
        damaged[i] ^= 1;
        changed += 1;
    }
    assert!(changed > 0);
    for data in [&damaged[..], &bytes[..bytes.len() - 1], &bytes[..4096]] {
        fs::write(&path, data).unwrap();
        assert!(Database::verify_file(&path).is_err());
        assert_eq!(fs::read(&path).unwrap(), data);
        assert!(Database::open_existing(&path).is_err());
        assert_eq!(fs::read(&path).unwrap(), data);
    }
    Ok(())
}
