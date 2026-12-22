//! Paged storage must coordinate independent processes and independent handles.
//! Each CLI request gets its own OS process, database handle and page cache.
use oxigindb::{Database, Value::Int};
use serde_json::{Value as Json, json};
use std::{
    fs::{File, TryLockError},
    path::Path,
    process::{Command, Stdio},
    sync::{Barrier, mpsc::sync_channel},
    thread,
};

const WRITERS: i64 = 6;
const CACHE: usize = 2 * 1024 * 1024;

fn wave(path: &Path, requests: &[String]) -> Vec<Result<Json, String>> {
    let start = Barrier::new(requests.len());
    thread::scope(|scope| {
        let clients = requests
            .iter()
            .map(|sql| {
                let start = &start;
                scope.spawn(move || {
                    let mut cmd = Command::new(env!("CARGO_BIN_EXE_oxigindb"));
                    cmd.current_dir(path.parent().unwrap())
                        .stdin(Stdio::null())
                        .arg("--db")
                        .arg(path)
                        .args(["--sql", sql, "--json"]);
                    start.wait();
                    let out = cmd.output().unwrap();
                    if out.status.success() {
                        assert!(out.stderr.is_empty(), "{sql}: {out:?}");
                        let result: Json = serde_json::from_slice(&out.stdout).unwrap();
                        assert!(result["rows"].is_array(), "{sql}: {result}");
                        Ok(result)
                    } else {
                        assert!(out.stdout.is_empty(), "{sql}: {out:?}");
                        let result: Json = serde_json::from_slice(&out.stderr)
                            .unwrap_or_else(|_| panic!("{sql}: {out:?}"));
                        Err(result["error"].as_str().unwrap().to_owned())
                    }
                })
            })
            .collect::<Vec<_>>();
        clients.into_iter().map(|c| c.join().unwrap()).collect()
    })
}

#[test]
fn cli_transactions_have_one_serial_order_and_no_missing_rows() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shared ledger.oxdb");
    let live = Database::create_paged(&path, CACHE).unwrap();
    live.execute("CREATE TABLE ledger (entry INT PRIMARY KEY, writer INT, amount INT)")
        .unwrap();
    let mut requests = (1..=WRITERS)
        .map(|id| {
            format!(
                "BEGIN; \
                 INSERT INTO ledger VALUES ({}, {id}, {id}); \
                 INSERT INTO ledger VALUES ({}, {id}, -{id}); \
                 SELECT COUNT(*), SUM(amount) FROM ledger; \
                 COMMIT;",
                id * 2,
                id * 2 + 1
            )
        })
        .collect::<Vec<_>>();
    // The observer can start anywhere in the commit order, even before
    // the first writer. Each visible writer must have both entries.
    requests.push("SELECT writer, COUNT(*), SUM(amount) FROM ledger GROUP BY writer".into());
    let mut results = wave(&path, &requests);
    let reader = results.pop().unwrap().unwrap();
    for row in reader["rows"].as_array().unwrap() {
        let id = row[0].as_i64().unwrap();
        assert!((1..=WRITERS).contains(&id));
        assert_eq!(row, &json!([id, 2, 0]));
    }

    // Every successful transaction sees its own writes and all earlier
    // commits. The identity of the next writer is deliberately unspecified.
    let mut counts = results
        .into_iter()
        .enumerate()
        .map(|(i, reply)| {
            let reply = reply.unwrap_or_else(|e| panic!("Writer {} failed with {e}", i + 1));
            let count = reply["rows"][0][0].as_i64().unwrap();
            assert_eq!(reply["rows"], json!([[count, 0]]));
            count
        })
        .collect::<Vec<_>>();
    counts.sort_unstable();
    assert_eq!(counts, (1..=WRITERS).map(|n| 2 * n).collect::<Vec<_>>());
    let expected = (1..=WRITERS)
        .flat_map(|id| {
            [
                vec![Int(id * 2), Int(id), Int(id)],
                vec![Int(id * 2 + 1), Int(id), Int(-id)],
            ]
        })
        .collect::<Vec<_>>();
    let check = |db: &Database| {
        assert!(db.is_paged());
        assert_eq!(db.schema().unwrap().tables[0].rows, expected.len());
        assert_eq!(
            db.execute("SELECT entry, writer, amount FROM ledger ORDER BY entry")
                .unwrap()
                .rows,
            expected
        );
    };
    check(&live);
    drop(live);
    check(&Database::open_existing(&path).unwrap());
}

#[test]
fn unique_index_contention_rolls_back_every_losing_process() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("claims.oxdb");
    let live = Database::create_paged(&path, CACHE).unwrap();
    live.execute(
        "CREATE TABLE audit (writer INT PRIMARY KEY); \
         CREATE TABLE claims (writer INT PRIMARY KEY, item TEXT NOT NULL); \
         CREATE UNIQUE INDEX uq_item ON claims(item)",
    )
    .unwrap();
    let requests = (1..=WRITERS)
        .map(|id| {
            format!(
                "INSERT INTO audit VALUES ({id}); \
                 INSERT INTO claims VALUES ({id}, 'only'); \
                 SELECT writer FROM claims WHERE item = 'only';"
            )
        })
        .collect::<Vec<_>>();
    let mut winners = Vec::new();
    for (id, reply) in (1..=WRITERS).zip(wave(&path, &requests)) {
        match reply {
            Ok(result) => {
                assert_eq!(result["rows"], json!([[id]]));
                winners.push(id);
            }
            // A lock or startup failure is never a valid contention outcome.
            Err(error) => assert!(error.contains("unique index 'uq_item'"), "{error}"),
        }
    }
    assert_eq!(winners.len(), 1);
    let check = |db: &Database| {
        for sql in [
            "SELECT writer FROM audit",
            "SELECT writer FROM claims",
            "SELECT writer FROM claims WHERE item = 'only'",
        ] {
            assert_eq!(db.execute(sql).unwrap().rows, vec![vec![Int(winners[0])]]);
        }
    };
    check(&live);
    drop(live);
    check(&Database::open_existing(&path).unwrap());
}

#[test]
fn independent_reader_observes_whole_transactions_and_trash_waits_for_close() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("versions.oxdb");
    let reader = Database::create_paged(&path, CACHE).unwrap();
    reader
        .execute(
            "CREATE TABLE versions(slot INT PRIMARY KEY, revision INT); \
             INSERT INTO versions VALUES (1,0),(2,0)",
        )
        .unwrap();
    let writer = Database::open_existing(&path).unwrap();
    let trash = File::open(&path).unwrap();
    assert!(matches!(trash.try_lock(), Err(TryLockError::WouldBlock)));
    let read = |db: &Database| {
        let rows = db
            .execute("SELECT revision FROM versions ORDER BY slot")
            .unwrap()
            .rows;
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0], rows[1], "Torn read across two updates");
        let Int(n) = rows[0][0] else {
            panic!("Expected an integer revision")
        };
        n
    };
    const ROUNDS: i64 = 32;
    thread::scope(|scope| {
        // A rendezvous starts each race. Read once before accepting the
        // commit acknowledgement, then check freshness on the same handle.
        let (send, requests) = sync_channel(0);
        let (reply, commits) = sync_channel(0);
        scope.spawn(move || {
            for n in requests {
                writer
                    .execute(&format!(
                        "UPDATE versions SET revision={n} WHERE slot=1; \
                         UPDATE versions SET revision={n} WHERE slot=2;"
                    ))
                    .unwrap();
                reply.send(()).unwrap();
            }
        });
        for n in 1..=ROUNDS {
            send.send(n).unwrap();
            let seen = read(&reader);
            assert!(
                seen == n - 1 || seen == n,
                "Unexpected revision {seen} in round {n}"
            );
            commits.recv().unwrap();
            assert_eq!(read(&reader), n);
        }
    });
    assert!(matches!(trash.try_lock(), Err(TryLockError::WouldBlock)));
    drop(reader);
    trash.try_lock().unwrap();
    drop(trash);
    assert_eq!(read(&Database::open_existing(path).unwrap()), ROUNDS);
}
