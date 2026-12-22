//! Exercise file commands through the console in isolated, temporary folders.
use serde_json::{Value, json};
use std::{
    fs,
    process::{Command, Stdio},
};
use tempfile::TempDir;

const MIB: usize = 1024 * 1024;

fn console(dir: &TempDir, args: &[&str], success: bool) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_oxigindb"))
        .current_dir(dir.path())
        .stdin(Stdio::null())
        .args(args)
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(output.status.success(), success, "{args:?} {output:?}");
    if success {
        assert!(output.stderr.is_empty(), "{output:?}");
        serde_json::from_slice(&output.stdout).unwrap()
    } else {
        assert!(output.stdout.is_empty(), "{output:?}");
        let error: Value = serde_json::from_slice(&output.stderr).unwrap();
        assert!(error["error"].is_string());
        error
    }
}

#[test]
fn cache_is_persistent_but_overrides_are_per_open() {
    let dir = tempfile::tempdir().unwrap();
    let file = "my paged db.oxdb";
    let created = console(&dir, &["create-paged", file], true);
    assert_eq!(created["created"], file);
    assert_eq!(created["cache_bytes"], 16 * MIB);
    let db = console(&dir, &["info", file, "--cache-mib", "1"], true);
    assert_eq!(db["storage"], "Paged");
    assert!(db["file_bytes"].as_u64().unwrap() > 0);
    assert_eq!(db["cache_bytes"], MIB);
    assert_eq!(db["tables"], 0);
    console(
        &dir,
        &[
            "--db",
            file,
            "--cache-mib",
            "2",
            "--sql",
            "CREATE TABLE t(id INT PRIMARY KEY); INSERT INTO t VALUES (1)",
        ],
        true,
    );
    let again = console(&dir, &["status", file], true);
    assert_eq!(again["cache_bytes"], 16 * MIB);
    assert_eq!(again["rows"], 1);
    let result = console(&dir, &["--db", file, "--sql", "SELECT id FROM t"], true);
    assert_eq!(result["rows"], json!([[1]]));
}

#[test]
fn migrate_copies_live_rows_and_indexes_without_replacing_the_source() {
    let dir = tempfile::tempdir().unwrap();
    let src = "Classic source.oxdb";
    let dest = "Kopie März.oxdb";
    console(
        &dir,
        &[
            "--db",
            src,
            "--sql",
            "CREATE TABLE t(id INT PRIMARY KEY, label TEXT);
         INSERT INTO t VALUES (1,'old'), (5,'live'), (3,NULL);
         CREATE UNIQUE INDEX uq ON t(label);
         DELETE FROM t WHERE id=1;",
        ],
        true,
    );
    let before = fs::read(dir.path().join(src)).unwrap();
    let copy = console(&dir, &["migrate-paged", src, dest, "3"], true);
    assert_eq!(copy["source"], src);
    assert_eq!(copy["created"], dest);
    assert_eq!(fs::read(dir.path().join(src)).unwrap(), before);
    let classic = console(&dir, &["info", src], true);
    assert_eq!(classic["storage"], "Classic");
    assert!(classic["cache_bytes"].is_null());
    let paged = console(&dir, &["info", dest], true);
    assert_eq!(paged["storage"], "Paged");
    assert_eq!(paged["rows"], 2);
    assert_eq!(paged["cache_bytes"], 3 * MIB);
    let sql = "SELECT id,label FROM t ORDER BY id";
    let select = |file: &str| console(&dir, &["--db", file, "--sql", sql], true)["rows"].clone();
    assert_eq!(select(dest), json!([[3, null], [5, "live"]]));
    console(
        &dir,
        &["--db", dest, "--sql", "INSERT INTO t VALUES(6,'live')"],
        false,
    );
    console(
        &dir,
        &["--db", dest, "--sql", "DELETE FROM t WHERE id=5"],
        true,
    );
    assert_eq!(select(src), json!([[3, null], [5, "live"]]));
    assert_eq!(select(dest), json!([[3, null]]));
    console(&dir, &["migrate-paged", dest, "second.oxdb"], false);
    assert!(!dir.path().join("second.oxdb").exists());
}

#[test]
fn bad_cache_commands_and_missing_sources_never_create_files() {
    let dir = tempfile::tempdir().unwrap();
    for args in [
        "create-paged bad 0",
        "create-paged bad 1025",
        "create-paged bad 1.5",
        "create-paged bad --cache-mib 2 4",
        "create-paged bad --cache-mib --json",
        "migrate-paged absent out",
        "migrate-paged absent",
        "info absent",
        "info absent --cache-mib 4",
        "--db absent --cache-mib 16 --sql SHOW",
        "--memory --cache-mib 4",
        "create bad --cache-mib 2",
    ] {
        console(&dir, &args.split_whitespace().collect::<Vec<_>>(), false);
    }
    assert_eq!(dir.path().read_dir().unwrap().count(), 0);
}

#[test]
fn migration_and_creation_never_overwrite_an_existing_destination() {
    let dir = tempfile::tempdir().unwrap();
    console(&dir, &["create", "source"], true);
    console(&dir, &["info", "source", "--cache-mib", "4"], false);
    let target = dir.path().join("occupied");
    for bytes in [b"".as_slice(), b"unrelated data"] {
        fs::write(&target, bytes).unwrap();
        console(&dir, &["create-paged", "occupied"], false);
        assert_eq!(fs::read(&target).unwrap(), bytes);
        console(&dir, &["migrate-paged", "source", "occupied"], false);
        assert_eq!(fs::read(&target).unwrap(), bytes);
    }
    let source = dir.path().join("source");
    let before = fs::read(&source).unwrap();
    console(&dir, &["migrate-paged", "source", "source"], false);
    assert_eq!(fs::read(source).unwrap(), before);
}
