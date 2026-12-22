//! End-to-end tests through the public database API, including real file locks.
use oxigindb::{Database, Value::*};
use std::{fs, sync::Barrier, thread};

const SETUP: &str = "
    CREATE TABLE users (id INTEGER PRIMARY KEY, name TEXT NOT NULL, score REAL);
    INSERT INTO users VALUES (1, 'Jörg', 0.12345678901234567), (2, 'O''Neil', NULL);
    CREATE UNIQUE INDEX names ON users(name);
";

#[test]
fn committed_data_and_indexes_survive_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("Überprüfung.oxdb");
    let db = Database::open(&file).unwrap();
    assert!(Database::open(&file).is_err());
    db.execute(SETUP).unwrap();
    let before = db.schema().unwrap().bytes;
    let committed = db
        .execute(
            "
        BEGIN;
        DELETE FROM users WHERE name = 'O''Neil';
        UPDATE users SET id=3 WHERE id=1;
        INSERT INTO users (id,name) VALUES (1,'O''Neil');
        SELECT * FROM users ORDER BY id;
        COMMIT;
    ",
        )
        .unwrap();
    assert_eq!(
        committed.rows,
        vec![
            vec![Int(1), Text("O'Neil".into()), Null],
            vec![
                Int(3),
                Text("Jörg".into()),
                Real(0.12345678901234567.into())
            ],
        ]
    );
    let bytes = db.schema().unwrap().bytes;
    assert!(bytes > before);
    drop(db);
    assert_eq!(fs::metadata(&file).unwrap().len(), bytes);

    let db = Database::open(&file).unwrap();
    assert_eq!(
        db.execute("SELECT * FROM users ORDER BY id").unwrap(),
        committed
    );
    let query = db
        .execute("SELECT id FROM users WHERE name = 'Jörg'")
        .unwrap();
    assert!(query.plan.contains("Index"));
    assert_eq!(query.rows, vec![vec![Int(3)]]);
    let schema = db.schema().unwrap();
    assert_eq!(schema.bytes, bytes);
    assert_eq!(schema.tables[0].rows, 2);
    assert_eq!(
        schema.tables[0].indexes,
        vec![("names".into(), "name".into(), true)]
    );
    assert!(
        db.execute("INSERT INTO users (id,name) VALUES (4,'Jörg')")
            .is_err()
    );
    assert_eq!(db.schema().unwrap().bytes, bytes);
}

#[test]
fn errors_and_explicit_rollback_restore_schema_data_and_indexes() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("undo.oxdb");
    let db = Database::open(&file).unwrap();
    db.execute(SETUP).unwrap();
    let bytes = db.schema().unwrap().bytes;
    let queries = [
        "SHOW TABLES",
        "DESCRIBE users",
        "SELECT * FROM users ORDER BY id",
        "SELECT * FROM users WHERE name='Jörg'",
        "SELECT name FROM users WHERE id=2",
    ];
    let expected = queries.map(|q| db.execute(q).unwrap());
    let unchanged = |db: &Database| {
        assert_eq!(queries.map(|q| db.execute(q).unwrap()), expected);
        assert_eq!(db.schema().unwrap().bytes, bytes);
    };
    for sql in [
        "CREATE TABLE tmp (x INT);
         DELETE FROM users WHERE id=2;
         INSERT INTO users (id,name) VALUES (2,'New'),(3,'New')",
        "BEGIN;
         DROP INDEX names;
         UPDATE users SET name='same';
         CREATE UNIQUE INDEX names ON users(name);
         COMMIT",
        "UPDATE users SET id=8 WHERE id=2;
         DROP TABLE users;
         CREATE TABLE users (id INT);
         SELECT name FROM users",
        "INSERT INTO users (id,name) VALUES (5,'X');
         DELETE FROM users;
         UPDATE users SET missing = 'Y'",
    ] {
        assert!(db.execute(sql).is_err(), "{sql}");
        unchanged(&db);
    }
    db.execute(
        "
        BEGIN;
        UPDATE users SET name='other' WHERE id=1;
        DROP INDEX names;
        DELETE FROM users;
        DROP TABLE users;
        CREATE TABLE users (new_col BOOLEAN);
        INSERT INTO users VALUES (TRUE);
        ROLLBACK;
    ",
    )
    .unwrap();
    unchanged(&db);
    drop(db);
    unchanged(&Database::open(file).unwrap());
}

#[test]
fn transaction_boundaries_are_checked_before_any_writes() {
    let db = Database::memory();
    for sql in [
        "BEGIN; CREATE TABLE t (id INT)",
        "CREATE TABLE t (id INT); COMMIT",
        "CREATE TABLE t (id INT); ROLLBACK",
        "BEGIN; CREATE TABLE t (id INT); COMMIT; SHOW TABLES",
        "BEGIN; BEGIN; CREATE TABLE t (id INT); COMMIT; COMMIT",
        "CREATE TABLE t (id INT); BEGIN; ROLLBACK",
    ] {
        assert!(db.execute(sql).is_err(), "{sql}");
        assert!(db.schema().unwrap().tables.is_empty());
    }
    db.execute("BEGIN; CREATE TABLE t (id INT); COMMIT")
        .unwrap();
    assert_eq!(db.schema().unwrap().tables.len(), 1);
}

#[test]
fn readers_see_only_complete_commits() {
    const READERS: usize = 4;
    let db = Database::memory();
    db.execute(
        "
        CREATE TABLE versions (slot INT PRIMARY KEY, rev INT NOT NULL);
        INSERT INTO versions VALUES (1,0),(2,0);
    ",
    )
    .unwrap();
    let gate = Barrier::new(READERS + 1);
    thread::scope(|scope| {
        for _ in 0..READERS {
            scope.spawn(|| {
                gate.wait();
                let mut last = 0;
                for _ in 0..256 {
                    let result = db
                        .execute("SELECT rev FROM versions ORDER BY slot")
                        .unwrap();
                    let [a, b] = result.rows.as_slice() else {
                        panic!("missing row")
                    };
                    assert_eq!(a, b);
                    let Int(epoch) = a[0] else {
                        panic!("wrong type")
                    };
                    assert!((last..=128).contains(&epoch));
                    last = epoch;
                    thread::yield_now();
                }
            });
        }
        gate.wait();
        for epoch in 1..=128 {
            db.execute(&format!(
                "
                UPDATE versions SET rev={epoch} WHERE slot=1;
                UPDATE versions SET rev={epoch} WHERE slot=2;
            "
            ))
            .unwrap();
            assert!(
                db.execute(
                    "
                UPDATE versions SET rev=-1;
                INSERT INTO versions VALUES (1,-1)
            "
                )
                .is_err()
            );
            thread::yield_now();
        }
    });
    assert_eq!(
        db.execute("SELECT rev FROM versions").unwrap().rows,
        vec![vec![Int(128)]; 2]
    );
}

#[test]
fn competing_writers_persist_exactly_one_winner_and_its_audit_row() {
    const WRITERS: i64 = 8;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("contended.oxdb");
    let db = Database::open(&path).unwrap();
    db.execute(
        "
        CREATE TABLE audit (writer INT);
        CREATE TABLE claims (writer INT, item TEXT NOT NULL);
        CREATE UNIQUE INDEX claimed ON claims(item);
    ",
    )
    .unwrap();
    let gate = Barrier::new(WRITERS as usize);
    let winners = thread::scope(|scope| {
        let clients = (0..WRITERS)
            .map(|writer| {
                let (gate, db) = (&gate, &db);
                scope.spawn(move || {
                    gate.wait();
                    let sql = format!(
                        "
                    INSERT INTO audit VALUES ({writer});
                    INSERT INTO claims VALUES ({writer},'only');
                "
                    );
                    db.execute(&sql).ok().map(|_| writer)
                })
            })
            .collect::<Vec<_>>();
        clients
            .into_iter()
            .filter_map(|c| c.join().unwrap())
            .collect::<Vec<_>>()
    });
    assert_eq!(winners.len(), 1);
    let verify = |db: &Database| {
        for table in ["audit", "claims"] {
            let result = db.execute(&format!("SELECT writer FROM {table}")).unwrap();
            assert_eq!(result.rows, vec![vec![Int(winners[0])]]);
        }
    };
    verify(&db);
    drop(db);
    verify(&Database::open(path).unwrap());
}

#[test]
fn indexed_real_keys_reject_lossy_writes_and_keep_exact_integer_lookups() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("precision.oxdb");
    let db = Database::create(&path).unwrap();
    db.execute(
        "
        CREATE TABLE prices (id REAL PRIMARY KEY, code REAL NOT NULL);
        CREATE UNIQUE INDEX uq ON prices(code);
        INSERT INTO prices VALUES (9007199254740994,-9223372036854775808);
    ",
    )
    .unwrap();
    let bytes = db.schema().unwrap().bytes;
    for sql in [
        "INSERT INTO prices VALUES (7,8),(9007199254740993,9)",
        "INSERT INTO prices VALUES (7,8),(9,-9007199254740993)",
        "UPDATE prices SET id=9223372036854775807",
        "DELETE FROM prices; INSERT INTO prices VALUES(1,9007199254740993)",
    ] {
        assert!(db.execute(sql).unwrap_err().contains("exactly"), "{sql}");
    }
    let update = db.prepare("UPDATE prices SET code=? WHERE id=?").unwrap();
    assert!(
        update
            .execute(&db, &[Int(i64::MAX), Int(9007199254740994)])
            .is_err()
    );
    let verify = |db: &Database| {
        assert_eq!(db.schema().unwrap().bytes, bytes);
        assert_eq!(db.schema().unwrap().tables[0].rows, 1);
        for filter in ["id=9007199254740994", "code=-9223372036854775808"] {
            let result = db
                .execute(&format!("SELECT * FROM prices WHERE {filter}"))
                .unwrap();
            assert!(result.plan.contains("Index"));
            assert_eq!(
                result.rows,
                vec![vec![
                    Real(9007199254740994.0.into()),
                    Real((i64::MIN as f64).into())
                ]]
            );
        }
    };
    verify(&db);
    drop(db);
    verify(&Database::open_existing(path).unwrap());
}

#[test]
fn legacy_log_preserves_rounded_reals_without_relaxing_new_writes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("legacy.oxdb");
    // v0.1.0 stored integer operands in the log even when the target REAL
    // column silently rounded them. Recreate those committed operations.
    let mut wal = oxigindb::wal::Wal::open(&path, |_| unreachable!()).unwrap();
    for batch in [
        "CREATE TABLE t (id REAL PRIMARY KEY, amount REAL);
         INSERT INTO t VALUES (9007199254740993,1), (2,3);
         CREATE INDEX temp_key ON t(amount)",
        "UPDATE t SET amount=-9007199254740993 WHERE id=9007199254740992;
         DELETE FROM t WHERE amount=3;
         DROP INDEX temp_key;
         CREATE UNIQUE INDEX final_key ON t(amount);
         CREATE TABLE tmp (x INT);
         DROP TABLE tmp",
    ] {
        wal.append(&oxigindb::parser::parse(batch).unwrap())
            .unwrap();
    }
    drop(wal);
    let db = Database::open_existing(&path).unwrap();
    let query = "SELECT id FROM t WHERE amount=-9007199254740992";
    let result = db.execute(query).unwrap();
    assert_eq!(result.rows, vec![vec![Real(9007199254740992.0.into())]]);
    assert_eq!(db.schema().unwrap().tables[0].rows, 1);
    assert!(db.execute("UPDATE t SET amount=9007199254740993").is_err());
    db.execute("INSERT INTO t VALUES (2,3)").unwrap();
    drop(db);
    let db = Database::open_existing(path).unwrap();
    assert_eq!(db.schema().unwrap().tables[0].rows, 2);
    assert_eq!(db.execute(query).unwrap().rows, result.rows);
}

#[test]
fn a_torn_final_commit_is_discarded_before_appending_again() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("torn.oxdb");
    let db = Database::open(&path).unwrap();
    db.execute(SETUP).unwrap();
    let before = db.schema().unwrap().bytes;
    db.execute("DELETE FROM users; DROP TABLE users;").unwrap();
    let end = db.schema().unwrap().bytes;
    drop(db);
    let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
    file.set_len(end - 1).unwrap();
    drop(file);
    let db = Database::open(&path).unwrap();
    assert_eq!(db.schema().unwrap().bytes, before);
    assert_eq!(
        db.execute("DELETE FROM users WHERE name='Jörg'")
            .unwrap()
            .affected,
        1
    );
    drop(db);
    let db = Database::open(path).unwrap();
    assert_eq!(
        db.execute("SELECT id FROM users").unwrap().rows,
        vec![vec![Int(2)]]
    );
}
