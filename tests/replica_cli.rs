//! Exercise binary transfers across process boundaries in isolated directories.
use oxigindb::{Database, Value};
use std::{
    fs,
    io::Write,
    process::{Command, Output, Stdio},
};
use tempfile::TempDir;

fn run(dir: &TempDir, args: &[&str], input: &[u8], success: bool) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_OxiginReplica"))
        .current_dir(dir.path())
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let sent = child.stdin.take().unwrap().write_all(input);
    let out = child.wait_with_output().unwrap();
    assert_eq!(
        out.status.success(),
        success,
        "{args:?} {}",
        String::from_utf8_lossy(&out.stderr)
    );
    if success {
        sent.unwrap();
    } else {
        assert!(out.stdout.is_empty(), "{args:?}");
        assert!(!out.stderr.is_empty(), "{args:?}");
    }
    out
}

fn status(dir: &TempDir, args: &[&str]) -> String {
    let out = run(dir, args, &[], true);
    assert!(out.stderr.is_empty());
    let line = String::from_utf8(out.stdout).unwrap();
    assert_eq!(line.lines().count(), 1);
    line.trim_end().to_owned()
}

fn create(dir: &TempDir, name: &str) -> Database {
    Database::create_paged(dir.path().join(name), 1024 * 1024).unwrap()
}

fn open(dir: &TempDir, name: &str) -> Database {
    Database::open_existing(dir.path().join(name)).unwrap()
}

#[test]
fn live_pipe_carries_more_than_a_buffer_without_text_conversion() {
    let dir = tempfile::tempdir().unwrap();
    let text = "Grüße\n東京".repeat(8192);
    create(&dir, "source")
        .execute(&format!(
            "CREATE TABLE t(s TEXT); INSERT INTO t VALUES ('{text}')"
        ))
        .unwrap();
    create(&dir, "target");
    let current = status(&dir, &["enable", "source"]);
    let mut sender = Command::new(env!("CARGO_BIN_EXE_OxiginReplica"))
        .current_dir(dir.path())
        .args(["send", "source"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let received = Command::new(env!("CARGO_BIN_EXE_OxiginReplica"))
        .current_dir(dir.path())
        .args(["apply", "target"])
        .stdin(sender.stdout.take().unwrap())
        .output()
        .unwrap();
    let sent = sender.wait_with_output().unwrap();
    assert!(sent.status.success(), "{sent:?}");
    assert!(received.status.success(), "{received:?}");
    assert_eq!(sent.stderr, received.stdout);
    assert_eq!(status(&dir, &["cursor", "target"]), current);
    let rows = open(&dir, "target")
        .execute("SELECT s FROM t")
        .unwrap()
        .rows;
    assert_eq!(rows, vec![vec![Value::Text(text)]]);
}

#[test]
fn binary_snapshot_and_delta_are_atomic_and_resume_at_the_applied_cursor() {
    let dir = tempfile::tempdir().unwrap();
    let initial = "CREATE TABLE t(id INT PRIMARY KEY, label TEXT);
                   INSERT INTO t VALUES (1, 'März'), (2, 'old')";
    create(&dir, "source").execute(initial).unwrap();
    create(&dir, "copy");
    let start = status(&dir, &["enable", "source"]);
    assert_eq!(start, status(&dir, &["cursor", "source"]));
    let snapshot = run(&dir, &["send", "source"], &[], true);
    assert_eq!(snapshot.stderr, format!("{start}\n").as_bytes());
    let applied = run(&dir, &["apply", "copy"], &snapshot.stdout, true);
    assert_eq!(applied.stdout, snapshot.stderr);
    assert!(applied.stderr.is_empty());
    assert!(open(&dir, "copy").execute("DELETE FROM t").is_err());
    open(&dir, "source")
        .execute("DELETE FROM t WHERE id=2; INSERT INTO t VALUES (3,'new')")
        .unwrap();
    let end = status(&dir, &["cursor", "source"]);
    assert_ne!(end, start);
    let delta = run(&dir, &["send", "source", "--after", &start], &[], true);
    assert_eq!(delta.stderr, format!("{end}\n").as_bytes());
    let partial = &delta.stdout[..delta.stdout.len() - 1];
    run(&dir, &["apply", "copy"], partial, false);
    assert_eq!(status(&dir, &["cursor", "copy"]), start);
    let labels = || {
        open(&dir, "copy")
            .execute("SELECT label FROM t ORDER BY id")
            .unwrap()
            .rows
    };
    let expected = |s: &str| {
        vec![
            vec![Value::Text("März".into())],
            vec![Value::Text(s.into())],
        ]
    };
    assert_eq!(labels(), expected("old"));
    let applied = run(&dir, &["apply", "copy"], &delta.stdout, true);
    assert_eq!(applied.stdout, delta.stderr);
    run(&dir, &["apply", "copy"], &delta.stdout, false);
    run(&dir, &["apply", "copy"], &snapshot.stdout, false);
    assert_eq!(status(&dir, &["cursor", "copy"]), end);
    assert_eq!(labels(), expected("new"));
}

#[test]
fn files_never_overwrite_and_old_followers_can_restart_after_pruning() {
    let dir = tempfile::tempdir().unwrap();
    let name = "first copy.bin";
    let export = ["send", "primary", "--output", name];
    create(&dir, "primary")
        .execute("CREATE TABLE t(id INT)")
        .unwrap();
    for follower in ["east", "west", "new west"] {
        create(&dir, follower);
    }
    let old = status(&dir, &["enable", "primary"]);
    let snapshot = run(&dir, &export, &[], true);
    assert!(snapshot.stdout.is_empty());
    let bytes = fs::read(dir.path().join(name)).unwrap();
    assert!(!bytes.is_empty());
    for follower in ["east", "west"] {
        assert_eq!(status(&dir, &["apply", follower, "--input", name]), old);
    }
    open(&dir, "primary")
        .execute("INSERT INTO t VALUES (1)")
        .unwrap();
    run(&dir, &export, &[], false);
    assert_eq!(fs::read(dir.path().join(name)).unwrap(), bytes);
    let next = ["send", "primary", "--output", "next", "--after", &old];
    run(&dir, &next, &[], true);
    let new = status(&dir, &["apply", "east", "--input", "next"]);
    assert_ne!(old, new);
    assert_eq!(status(&dir, &["prune", "primary", &new]), new);
    let stale = ["send", "primary", "--after", &old, "--output", "stale"];
    run(&dir, &stale, &[], false);
    assert!(!dir.path().join("stale").exists());
    let full = run(&dir, &["send", "primary"], &[], true);
    run(&dir, &["apply", "west"], &full.stdout, false);
    run(&dir, &["apply", "new west"], &full.stdout, true);
    assert_eq!(status(&dir, &["cursor", "west"]), old);
    assert_eq!(status(&dir, &["cursor", "new west"]), new);
}

#[test]
fn invalid_arguments_and_targets_fail_without_creating_or_replacing_files() {
    let dir = tempfile::tempdir().unwrap();
    let classic = dir.path().join("classic");
    Database::create(&classic).unwrap();
    let before = fs::read(&classic).unwrap();
    create(&dir, "db");
    let current = status(&dir, &["enable", "db"]);
    for args in [
        "enable absent",
        "enable classic",
        "apply absent",
        "cursor absent",
        "send db --after garbage --output out",
        "send db --after",
        "send db --output out --output dup",
        "send db --output --after",
        "prune db",
        "prune db invalid",
        "apply db --output out",
    ] {
        run(
            &dir,
            &args.split_whitespace().collect::<Vec<_>>(),
            &[],
            false,
        );
    }
    assert_eq!(status(&dir, &["cursor", "db"]), current);
    assert_eq!(dir.path().read_dir().unwrap().count(), 2);
    assert_eq!(fs::read(classic).unwrap(), before);
}
