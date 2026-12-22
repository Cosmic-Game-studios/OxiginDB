//! Eight threads reading identical keys, either from one pinned Paged
//! snapshot or with a fresh view for each prepared statement.
//! Run with cargo run --release --no-default-features --example read_snapshot
use oxigindb::{Database, Prepared, Value::Int};
use std::fmt::Write as _;
use std::sync::Barrier;
use std::time::{Duration, Instant};

const READERS: usize = 8;
const ROWS: usize = 16_384;
const PER_READER: usize = 8_192;
type Result<T> = std::result::Result<T, String>;

fn read(db: &Database, query: &Prepared, shared: bool, per_reader: usize) -> Result<Duration> {
    // Pin one committed state before timing, then lend it to all eight
    // scoped threads. No snapshot survives the end of this function.
    let pinned = shared.then(|| db.read_snapshot()).transpose()?;
    let view = pinned.as_ref();
    let gate = Barrier::new(READERS + 1);
    std::thread::scope(|scope| {
        let workers = (0..READERS)
            .map(|client| {
                let gate = &gate;
                scope.spawn(move || -> Result<_> {
                    gate.wait();
                    gate.wait();
                    for i in 0..per_reader {
                        let id = (((i * READERS + client) * 4051 + 31) % ROWS) as i64;
                        let params = [Int(id)];
                        let row = match view {
                            Some(snapshot) => snapshot.query(query, &params)?,
                            None => query.execute(db, &params)?,
                        };
                        assert_eq!(row.rows.len(), 1);
                        assert_eq!(row.rows[0][0], Int(id % 257));
                    }
                    Ok(Instant::now())
                })
            })
            .collect::<Vec<_>>();
        gate.wait();
        let start = Instant::now();
        gate.wait();
        let mut end = start;
        for job in workers {
            end = end.max(job.join().unwrap()?);
        }
        Ok(end - start)
    })
}

fn main() -> Result<()> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let db = Database::create_paged(dir.path().join("items.oxdb"), 16 << 20)?;
    db.execute("CREATE TABLE items(id INT PRIMARY KEY, qty INT)")?;
    let mut sql = String::from("INSERT INTO items VALUES ");
    for id in 0..ROWS {
        if id > 0 {
            sql.push(',');
        }
        write!(sql, "({id},{})", id % 257).unwrap();
    }
    assert_eq!(db.execute(&sql)?.affected, ROWS);
    let query = db.prepare("SELECT qty FROM items WHERE id = ?")?;
    for shared in [false, true] {
        read(&db, &query, shared, 256)?;
    }
    println!("pair,position,view,readers,requests,elapsed_ns,ops_per_s");
    for pair in 1..=6 {
        let first = pair % 2 == 0;
        for (i, shared) in [first, !first].into_iter().enumerate() {
            let elapsed = read(&db, &query, shared, PER_READER)?;
            let mode = if shared { "shared" } else { "fresh" };
            let requests = READERS * PER_READER;
            println!(
                "{pair},{},{mode},{READERS},{requests},{},{:.2}",
                i + 1,
                elapsed.as_nanos(),
                requests as f64 / elapsed.as_secs_f64()
            );
        }
    }
    // A snapshot intentionally cannot see a later commit. Keep its lifetime
    // short so the database can reclaim old pages once readers finish.
    let snapshot = db.read_snapshot()?;
    let key = [Int(17)];
    assert_eq!(
        db.execute("UPDATE items SET qty = 900 WHERE id = 17")?
            .affected,
        1
    );
    assert_eq!(snapshot.query(&query, &key)?.rows, [vec![Int(17)]]);
    assert_eq!(query.execute(&db, &key)?.rows, [vec![Int(900)]]);
    Ok(())
}
