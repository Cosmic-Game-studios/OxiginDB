use super::*;
use crate::Value::Int;
use std::{
    thread,
    time::{Duration, Instant},
};

fn setup() -> (tempfile::TempDir, Database) {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::create_paged(dir.path().join("concurrent.oxdb"), 1 << 20).unwrap();
    db.execute("CREATE TABLE t(id INT PRIMARY KEY, n INT, m INT); CREATE UNIQUE INDEX uq ON t(n); INSERT INTO t VALUES (1,11,101),(2,22,202)").unwrap();
    (dir, db)
}

// Hold the publication slot while every worker stages its request. Admit
// workers in a known order without guessing when a scheduler will run.
fn wave(db: &Database, statements: &[&str]) -> Vec<Db<QueryResult>> {
    let disk = db.disk.as_ref().unwrap();
    thread::scope(|s| {
        let w = disk.db.begin_write().unwrap();
        let mut handles = vec![];
        for (i, &stmt) in statements.iter().enumerate() {
            handles.push(s.spawn(move || db.execute(stmt)));
            let until = Instant::now() + Duration::from_secs(10);
            while disk.writers.pending.lock().unwrap().len() < i + 1 {
                assert!(Instant::now() < until, "writers did not join");
                thread::yield_now()
            }
        }
        assert!(handles.iter().all(|h| !h.is_finished()));
        assert_eq!(
            db.execute("SELECT COUNT(*) FROM t").unwrap().rows,
            vec![vec![Int(2)]]
        );
        w.abort().unwrap();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    })
}

#[test]
fn shared_snapshot_tracks_a_single_version_across_ddl() -> Db<()> {
    let (dir, db) = setup();
    let other = Database::open_existing(dir.path().join("concurrent.oxdb"))?;
    let snapshot = db.read_snapshot()?;
    let q = db.prepare("SELECT m FROM t WHERE n=? AND id>0 AND m>?")?;
    let args = [Int(11), Int(77)];
    let read = || {
        let r = snapshot.query(&q, &args).unwrap();
        assert_eq!(r.rows, vec![vec![Int(101)]]);
        assert!(r.plan.contains("Index Seek"));
    };
    thread::scope(|s| {
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(9));
        for _ in 0..8 {
            let b = barrier.clone();
            s.spawn(move || {
                b.wait();
                for _ in 0..32 {
                    read()
                }
            });
        }
        barrier.wait();
        other
            .execute("UPDATE t SET m=999 WHERE id=1; DROP INDEX uq")
            .unwrap();
    });
    read();
    let fresh = q.execute(&db, &args)?;
    assert_eq!(fresh.rows, vec![vec![Int(999)]]);
    assert!(!fresh.plan.contains("Index Seek"));
    assert!(snapshot.query(&q, &args[..1]).is_err());
    assert!(snapshot.execute("SELECT * FROM t;DELETE FROM t").is_err());
    assert!(
        snapshot
            .query(&db.prepare("DELETE FROM t WHERE id=?")?, &[Int(1)])
            .is_err()
    );
    assert_eq!(
        snapshot.execute("SELECT SUM(m) FROM t")?.rows,
        [vec![Int(303)]]
    );
    Ok(())
}

#[test]
fn group_revalidates_earlier_writes_and_retains_each_replica_revision() -> Db<()> {
    let (dir, db) = setup();
    let receiver = Database::create_paged(dir.path().join("copy.oxdb"), 1 << 20)?;
    db.enable_replication()?;
    let mut baseline = vec![];
    let cursor = db.send_replica(None, &mut baseline)?;
    receiver.apply_replica(&baseline[..])?;
    let initial = db.commit_stats()?;
    let statements = [
        "UPDATE t SET n=12 WHERE id=1",
        "UPDATE t SET m=3 WHERE id=1",
        "DELETE FROM t WHERE n=22",
        "INSERT INTO t(m,id,n) VALUES (19,3,33)",
        "UPDATE t SET n=42 WHERE n=11",
    ];
    let result = wave(&db, &statements).into_iter().collect::<Db<Vec<_>>>()?;
    assert_eq!(
        result.iter().map(|r| r.affected).collect::<Vec<_>>(),
        [1, 1, 1, 1, 0]
    );
    let stats = db.commit_stats()?;
    assert_eq!(stats.transactions - initial.transactions, 5);
    assert_eq!(stats.syncs - initial.syncs, 1);
    assert_eq!(stats.largest_group, 5);
    assert_eq!(stats.grouped_syncs, 1);
    let mut delta = vec![];
    let cursor = db.send_replica(Some(&cursor), &mut delta)?;
    assert!(cursor.ends_with(":5"));
    assert_eq!(receiver.apply_replica(&delta[..])?, cursor);
    assert!(receiver.stage_write("DELETE FROM t WHERE id=1").is_err());
    drop(db);
    let db = Database::open_existing(dir.path().join("concurrent.oxdb"))?;
    for db in [&db, &receiver] {
        assert_eq!(
            db.execute("SELECT * FROM t ORDER BY id")?.rows,
            vec![
                vec![Int(1), Int(12), Int(3)],
                vec![Int(3), Int(33), Int(19)]
            ]
        );
        assert_eq!(
            db.execute("SELECT COUNT(*),SUM(n),SUM(m) FROM t")?.rows,
            [vec![Int(2), Int(45), Int(22)]]
        );
        let tx = db.disk.as_ref().unwrap().acquire()?;
        tx.verify_index("t", 0, None)?;
        tx.verify_index("t", 1, Some("uq"))?;
    }
    Ok(())
}

#[test]
fn failed_group_is_aborted_before_individual_retries() -> Db<()> {
    let (_dir, db) = setup();
    db.enable_replication()?;
    let result = wave(
        &db,
        &[
            "INSERT INTO t VALUES(3,33,303)",
            "UPDATE t SET n=33 WHERE id=2",
            "INSERT INTO t VALUES (4,44,404)",
        ],
    );
    assert!(result[0].is_ok() && result[2].is_ok());
    assert!(result[1].as_ref().unwrap_err().contains("Duplicate"));
    assert_eq!(db.commit_stats()?.grouped_syncs, 0);
    assert!(db.replication_cursor()?.ends_with(":2"));
    assert_eq!(
        db.execute("SELECT id FROM t WHERE n=22")?.rows,
        [vec![Int(2)]]
    );
    assert_eq!(db.execute("SELECT SUM(m) FROM t")?.rows, [vec![Int(1010)]]);
    Ok(())
}

#[test]
fn busy_can_retry_but_stale_consumed_and_aba_cannot() -> Db<()> {
    let (dir, db) = setup();
    let w = db.disk.as_ref().unwrap().db.begin_write().map_err(err)?;
    let mut intent = db.stage_write("UPDATE t SET m=7 WHERE id=1")?;
    assert!(intent.try_commit()?.is_none());
    w.abort().map_err(err)?;
    assert_eq!(intent.try_commit()?.unwrap().affected, 1);
    assert!(intent.try_commit().is_err());
    let other = Database::open_existing(dir.path().join("concurrent.oxdb"))?;
    let mut change = db.stage_write("UPDATE t SET m=8 WHERE id=1")?;
    other.execute("UPDATE t SET n=13 WHERE id=1")?;
    assert_eq!(change.try_commit().unwrap_err(), STALE);
    let mut aba = db.stage_write("DELETE FROM t WHERE id=2")?;
    other.execute("DELETE FROM t WHERE id=2;INSERT INTO t VALUES (2,22,202)")?;
    assert_eq!(aba.try_commit().unwrap_err(), STALE);
    let mut insert = db.stage_write("INSERT INTO t VALUES (3,33,303)")?;
    other.execute("DROP INDEX uq; CREATE UNIQUE INDEX uq ON t(n)")?;
    assert_eq!(insert.try_commit().unwrap_err(), STALE);
    assert!(db.stage_write("DELETE FROM t WHERE m=7").is_err());
    assert!(db.stage_write("UPDATE t SET m=4 WHERE id=77").is_err());
    assert!(
        db.stage_write("INSERT INTO t VALUES (5,22,300)")?
            .try_commit()
            .is_err()
    );
    assert_eq!(db.execute("SELECT SUM(m) FROM t")?.rows, [vec![Int(209)]]);
    Ok(())
}
// Exhaust the ordered triples of this alphabet (repetitions allowed).
// Each operation sees the same initial staged snapshot. Check the real
// storage mutation paths against serial in-memory SQL after every prefix.
#[test]
fn all_512_overlapping_triples_match_the_serial_machine() -> Db<()> {
    let (_dir, db) = setup();
    let disk = db.disk.as_ref().unwrap();
    let alphabet = [
        "UPDATE t SET n=13 WHERE id=1",
        "UPDATE t SET m=42 WHERE id=1",
        "UPDATE t SET m=NULL WHERE n=11",
        "DELETE FROM t WHERE id=1",
        "DELETE FROM t WHERE n=22",
        "UPDATE t SET m=-5 WHERE id=2",
        "UPDATE t SET id=3 WHERE id=1",
        "UPDATE t SET n=25 WHERE id=2",
    ];
    let initial = disk.acquire()?;
    let parsed = alphabet
        .iter()
        .map(|sql| SqlBatch::parse(sql))
        .collect::<Db<Vec<_>>>()?;
    let drafts = parsed
        .iter()
        .map(|q| initial.stage(&q.statements()[0]))
        .collect::<Db<Vec<_>>>()?;
    let rows = SqlBatch::parse("SELECT * FROM t ORDER BY id")?;
    let sums = SqlBatch::parse("SELECT COUNT(*),COUNT(m),SUM(m),SUM(n),SUM(id) FROM t")?;
    let mut cases = 0;
    for i in 0..8 {
        for j in 0..8 {
            for k in 0..8 {
                let oracle = Database::memory();
                oracle.execute("CREATE TABLE t(id INT PRIMARY KEY, n INT, m INT); CREATE UNIQUE INDEX uq ON t(n); INSERT INTO t VALUES (1,11,101),(2,22,202)")?;
                let w = disk.db.begin_write().map_err(err)?;
                let mut tx = Tx::new(Map::Writer(w.open_table(DATA).map_err(err)?))?;
                for n in [i, j, k] {
                    let batch = parsed[n].statements();
                    let expected = parsed[n].execute(&oracle)?;
                    let result = if tx.current(&drafts[n])? {
                        tx.apply_draft(&batch[0], &drafts[n])?
                    } else {
                        tx.execute(batch)?
                    };
                    assert_eq!(result.affected, expected.affected);
                    for query in [&rows, &sums] {
                        assert_eq!(
                            tx.execute(query.statements())?.rows,
                            query.execute(&oracle)?.rows,
                            "{i},{j},{k} at {n}"
                        );
                    }
                    tx.verify_index("t", 0, None)?;
                    tx.verify_index("t", 1, Some("uq"))?;
                }
                drop(tx);
                w.abort().map_err(err)?;
                cases += 1;
            }
        }
    }
    assert_eq!(cases, 512);
    Ok(())
}
#[test]
fn fresh_reads_never_reuse_a_view_from_a_prior_round() -> Db<()> {
    let (dir, db) = setup();
    let writer = Database::open_existing(dir.path().join("concurrent.oxdb"))?;
    let select = db.prepare("SELECT n,m FROM t WHERE id=?")?;
    let sync = std::sync::Barrier::new(9);
    thread::scope(|s| {
        for worker in 0..8 {
            let (db, select, sync) = (&db, &select, &sync);
            s.spawn(move || {
                let mut results = vec![];
                for _ in 1..=16 {
                    sync.wait();
                    let got = if worker % 2 == 0 {
                        select.execute(db, &[Int(1)])
                    } else {
                        db.execute("SELECT n,m FROM t WHERE id=1")
                    };
                    // Release the writer before checking the owned result.
                    sync.wait();
                    results.push(got);
                }
                for (version, got) in (1..=16).zip(results) {
                    assert_eq!(got.unwrap().rows, [vec![Int(version), Int(-version)]]);
                }
            });
        }
        for version in 1..=16 {
            writer
                .execute(&format!(
                    "UPDATE t SET n={version}, m=-{version} WHERE id=1"
                ))
                .unwrap();
            sync.wait();
            sync.wait();
        }
    });
    Ok(())
}
