//! All credentials and files in this suite are synthetic. The CLI children
//! never inherit the developer's backup passphrase.
use oxigindb::{Database, Value, vault};
use std::{
    fs,
    path::Path,
    process::{Command, Stdio},
};

const SECRET: &str = "test fixture / März 012345";
const OTHER: &str = "unrelated test fixture 987";

#[test]
fn token_command_outputs_only_the_requested_secret_and_opens_no_database() {
    let temp = tempfile::tempdir().unwrap();
    let generate = |json| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_oxigindb"));
        command
            .current_dir(temp.path())
            .arg("--generate-token")
            .stdin(Stdio::null())
            .env_remove("OXIGIN_BACKUP_PASSPHRASE");
        if json {
            command.arg("--json");
        }
        let output = command.output().unwrap();
        assert!(output.status.success() && output.stderr.is_empty());
        let line = String::from_utf8(output.stdout).unwrap();
        let token = if json {
            let result: serde_json::Value = serde_json::from_str(&line).unwrap();
            assert_eq!(result.as_object().unwrap().len(), 1);
            result["token"].as_str().unwrap().to_owned()
        } else {
            line.trim_end().to_owned()
        };
        assert!(token.len() == 64 && token.bytes().all(|c| c.is_ascii_hexdigit()));
        token
    };
    assert!(generate(true) != generate(false));
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 0);
}

fn console(dir: &Path, args: &[&str], secret: Option<&str>, success: bool) -> serde_json::Value {
    let mut command = Command::new(env!("CARGO_BIN_EXE_oxigindb"));
    command
        .current_dir(dir)
        .args(args)
        .arg("--json")
        .stdin(Stdio::null())
        .env_remove("OXIGIN_BACKUP_PASSPHRASE");
    if let Some(value) = secret {
        command.env("OXIGIN_BACKUP_PASSPHRASE", value);
    }
    let out = command.output().unwrap();
    for data in [&out.stdout, &out.stderr] {
        let text = String::from_utf8_lossy(data);
        assert!(!text.contains(SECRET) && !text.contains(OTHER));
    }
    assert_eq!(out.status.success(), success, "{args:?} {out:?}");
    let result = if success {
        assert!(out.stderr.is_empty(), "{out:?}");
        out.stdout
    } else {
        assert!(out.stdout.is_empty(), "{out:?}");
        out.stderr
    };
    serde_json::from_slice(&result).unwrap()
}

#[test]
fn cli_creates_and_verifies_a_classic_archive_without_disclosing_secrets() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let db = Database::create(dir.join("live.oxdb")).unwrap();
    db.execute(
        "CREATE TABLE t(id INT PRIMARY KEY, label TEXT);
                CREATE UNIQUE INDEX uq ON t(label);
                INSERT INTO t VALUES(3,'unique-private-sample'),(5,NULL)",
    )
    .unwrap();
    drop(db);
    let backup = ["backup", "live.oxdb", "March copy.oxbak"];
    let restore = ["restore", "March copy.oxbak", "recovered.oxdb"];
    console(dir, &backup, None, false);
    console(dir, &backup, Some("short"), false);
    assert!(!dir.join("March copy.oxbak").exists());
    assert_eq!(
        console(dir, &backup, Some(SECRET), true)["created"],
        backup[2]
    );
    let original = fs::read(dir.join(backup[2])).unwrap();
    assert!(!String::from_utf8_lossy(&original).contains("unique-private-sample"));
    console(dir, &backup, Some(SECRET), false);
    assert_eq!(fs::read(dir.join(backup[2])).unwrap(), original);
    assert_eq!(
        console(dir, &["verify-backup", backup[2]], Some(SECRET), true)["verified"],
        backup[2]
    );
    console(dir, &restore, Some(OTHER), false);
    assert!(!dir.join(restore[2]).exists());
    assert_eq!(
        console(dir, &restore, Some(SECRET), true)["created"],
        restore[2]
    );
    console(dir, &restore, Some(SECRET), false);
    assert_eq!(
        console(dir, &["verify", restore[2]], None, true)["verified"],
        restore[2]
    );
    let restored = Database::open_existing(dir.join(restore[2])).unwrap();
    assert!(!restored.is_paged());
    assert_eq!(
        restored
            .execute("SELECT id FROM t ORDER BY id")
            .unwrap()
            .rows,
        [[Value::Int(3)], [Value::Int(5)]]
    );
    assert!(
        restored
            .execute("INSERT INTO t VALUES(8,'unique-private-sample')")
            .is_err()
    );
    assert_eq!(fs::read_dir(dir).unwrap().count(), 3);
}

#[test]
fn paged_backup_is_consistent_and_late_authentication_failure_never_publishes() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let db = Database::create_paged(dir.join("source.oxdb"), 1 << 20).unwrap();
    db.execute("CREATE TABLE t(id INT PRIMARY KEY, payload TEXT)")
        .unwrap();
    let payload = "paged-snapshot-".repeat(90_000);
    db.execute(&format!("INSERT INTO t VALUES(5,'{payload}')"))
        .unwrap();
    let archive = dir.join("copy.oxbak");
    let output = dir.join("result.oxdb");
    vault::backup(&db, &archive, SECRET.as_bytes()).unwrap();
    db.execute("DELETE FROM t").unwrap();
    let mut data = fs::read(&archive).unwrap();
    assert!(data.len() > 1 << 20);
    *data.last_mut().unwrap() ^= 1;
    let damaged = dir.join("damaged.oxbak");
    fs::write(&damaged, &data).unwrap();
    assert!(vault::restore(&damaged, &output, SECRET.as_bytes()).is_err());
    assert!(!output.exists());
    assert_eq!(fs::read_dir(dir).unwrap().count(), 3);
    vault::restore(&archive, &output, SECRET.as_bytes()).unwrap();
    let copy = Database::open_existing(&output).unwrap();
    assert!(copy.is_paged());
    assert_eq!(copy.cache_bytes(), Some(1 << 20));
    assert_eq!(
        copy.execute("SELECT payload FROM t WHERE id=5")
            .unwrap()
            .rows,
        [[Value::Text(payload)]]
    );
    assert!(db.execute("SELECT id FROM t").unwrap().rows.is_empty());
}

#[test]
fn invalid_paths_and_torn_classic_sources_are_never_repaired_by_backup() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let backup = ["backup", "bad.oxdb", "copy.oxbak"];
    let path = dir.join("bad.oxdb");
    console(dir, &backup, Some(SECRET), false);
    assert!(!path.exists());
    let db = Database::create(&path).unwrap();
    db.execute("CREATE TABLE t(id INT)").unwrap();
    drop(db);
    let mut bytes = fs::read(&path).unwrap();
    bytes.pop();
    fs::write(&path, &bytes).unwrap();
    console(dir, &["verify", "bad.oxdb"], None, false);
    console(dir, &backup, Some(SECRET), false);
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert_eq!(fs::read_dir(dir).unwrap().count(), 1);
}
