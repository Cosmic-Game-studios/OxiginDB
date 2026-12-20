//! Check the actual console binary, including exit status and output channels.
use oxigindb::{Database, RELEASE};
use serde_json::{Value, json};
use std::io::Write;
use std::process::{Command, Stdio};

fn console(dir: &tempfile::TempDir) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_oxigindb"));
    cmd.current_dir(dir.path()).stdin(Stdio::null());
    cmd
}

#[test]
fn release_and_help_do_not_touch_the_database() {
    let dir = tempfile::tempdir().unwrap();
    for flag in ["--version", "-V", "--help", "-h"] {
        let out = console(&dir).arg(flag).output().unwrap();
        assert!(out.status.success());
        assert!(out.stderr.is_empty());
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(text.contains(RELEASE));
        if flag.ends_with('h') || flag == "--help" {
            assert!(text.contains("create FILE") && text.contains(".version"));
        }
    }
    assert_eq!(dir.path().read_dir().unwrap().count(), 0);
}

#[test]
fn create_opens_an_empty_file_and_refuses_every_existing_destination() {
    let dir = tempfile::tempdir().unwrap();
    let file = "my shop.oxdb";
    let path = dir.path().join(file);
    let out = console(&dir).args(["create", file]).output().unwrap();
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains(RELEASE) && text.contains("--db") && text.contains(file));
    {
        let db = Database::open_existing(&path).unwrap();
        assert!(db.schema().unwrap().tables.is_empty());
        db.execute("CREATE TABLE inventory (id INT)").unwrap();
    }
    let before = std::fs::read(&path).unwrap();
    for bytes in [&before[..], b"unrelated file", b""] {
        std::fs::write(&path, bytes).unwrap();
        let out = console(&dir)
            .args(["create", file, "--json"])
            .output()
            .unwrap();
        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
        assert!(serde_json::from_slice::<Value>(&out.stderr).unwrap()["error"].is_string());
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }
    assert!(!dir.path().join("oxigin.oxdb").exists());
}

#[test]
fn piped_queries_and_machine_output_have_no_startup_banner() {
    let dir = tempfile::tempdir().unwrap();
    let out = console(&dir)
        .args(["create", "shop.oxdb", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success() && out.stderr.is_empty());
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap(),
        json!({"created":"shop.oxdb","release":RELEASE})
    );
    let mut child = console(&dir)
        .args(["--db", "shop.oxdb", "--json"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"SHOW TABLES;")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success() && out.stderr.is_empty());
    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["plan"], "SHOW TABLES");
    assert_eq!(json["rows"], json!([]));
    assert!(json.get("release").is_none());
    let out = console(&dir)
        .args(["--db", "new.oxdb", "--sql", "SHOW TABLES"])
        .output()
        .unwrap();
    assert!(out.status.success() && out.stderr.is_empty());
    assert!(!String::from_utf8(out.stdout).unwrap().contains(RELEASE));
    assert!(Database::open_existing(dir.path().join("new.oxdb")).is_ok());
}
