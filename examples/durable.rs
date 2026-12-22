//! Drive independent concurrent commits and verify all rows on disk.
//! Run with: cargo run --release --no-default-features --example durable
use oxigindb::{Database, Value};
use std::sync::Barrier;
use std::time::Instant;

fn main() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    for writers in [1, 2, 4, 8, 16] {
        let file = dir.path().join(format!("writers-{writers}.oxdb"));
        let db = Database::create(&file)?;
        db.execute("CREATE TABLE journal(id INTEGER PRIMARY KEY,worker INTEGER NOT NULL)")?;
        let initial = db.commit_stats()?;
        let gate = Barrier::new(writers + 1);
        let count = 128;
        let elapsed = std::thread::scope(|s| -> Result<_, String> {
            let jobs = (0..writers)
                .map(|w| {
                    let (db, gate) = (&db, &gate);
                    s.spawn(move || -> Result<(), String> {
                        let insert = db.prepare("INSERT INTO journal VALUES (?,?)")?;
                        gate.wait();
                        for i in 0..count {
                            let id = Value::Int((i * writers + w) as i64);
                            let worker = Value::Int(w as i64);
                            assert_eq!(insert.execute(db, &[id, worker])?.affected, 1)
                        }
                        Ok(())
                    })
                })
                .collect::<Vec<_>>();
            let start = Instant::now();
            gate.wait();
            for job in jobs {
                job.join().unwrap()?
            }
            Ok(start.elapsed())
        })?;
        let stats = db.commit_stats()?;
        let syncs = stats.syncs - initial.syncs;
        let transactions = stats.transactions - initial.transactions;
        assert_eq!(transactions, (writers * count) as u64);
        assert!(syncs > 0 && syncs <= transactions);
        drop(db);
        let rows = Database::open_existing(file)?
            .execute("SELECT id,worker FROM journal ORDER BY id")?
            .rows;
        assert_eq!(rows.len(), writers * count);
        for (i, row) in rows.iter().enumerate() {
            assert_eq!(
                row.as_slice(),
                [Value::Int(i as i64), Value::Int((i % writers) as i64)]
            );
        }
        println!(
            "{writers:>2} writers · {transactions} transactions · {syncs} syncs · {} grouped · largest group {} · {:.0} commits/s · verified after reopen",
            stats.grouped_syncs,
            stats.largest_group,
            transactions as f64 / elapsed.as_secs_f64()
        );
    }
    Ok(())
}
