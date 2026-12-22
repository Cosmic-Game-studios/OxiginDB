//! Child processes isolate each fixture's source configuration from other tests.
use oxigindb::migration::{Plan, Source, migrate, preview};
use oxigindb::{Database, Value};
use serde_json::json;
use std::{fs, process::Command};

fn header() -> serde_json::Value {
    json!({"version":1,"tables":[
        {"name":"Samples","columns":[
            {"name":"id","ty":"Int","nullable":false,"primary":true},
            {"name":"score","ty":"Real","nullable":false,"primary":false},
            {"name":"text","ty":"Text","nullable":true,"primary":false},
            {"name":"ok","ty":"Bool","nullable":false,"primary":false}
        ],"indexes":[["text_unique","text",true],["scores","score",false]]},
        {"name":"empty","columns":[
            {"name":"a","ty":"Text","nullable":true,"primary":false}
        ],"indexes":[]}
    ]})
}

fn fixture() -> String {
    let mut body = header().to_string() + "\n";
    for batch in 0..3 {
        let rows = (0..400)
            .map(|offset| {
                let n = batch * 400 + offset;
                let text = match n {
                    0 => Value::Text("Ω\0'; DROP TABLE empty; --\n".repeat(512)),
                    2 => Value::Text(String::new()),
                    n if n % 5 == 0 => Value::Null,
                    _ => Value::Text(format!("record-{n}")),
                };
                let id = i64::MAX - i64::from(n);
                let score = [-0.0, f64::MAX, f64::from_bits(1)][n as usize % 3];
                vec![
                    Value::Int(id),
                    Value::Real(score.into()),
                    text,
                    Value::Bool(n % 2 == 0),
                ]
            })
            .collect::<Vec<_>>();
        body.push_str(&json!({"table":"Samples","rows":rows}).to_string());
        body.push('\n');
    }
    body + r#"{"end":true,"counts":[1200,0]}"#
}

fn child(case: &str, body: &str) {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input.jsonl");
    fs::write(&input, body).unwrap();
    let result = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "typed_bundle_survives_reopen_and_never_clobbers",
            "--nocapture",
        ])
        .env("OXIGIN_FIXTURE_CASE", case)
        .env("OXIGIN_IMPORT_BUNDLE", &input)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "Fixture {case}: {}\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(fs::read_to_string(input).unwrap(), body);
}

#[test]
fn typed_bundle_survives_reopen_and_never_clobbers() -> Result<(), String> {
    let Ok(case) = std::env::var("OXIGIN_FIXTURE_CASE") else {
        child("success", &fixture());
        return Ok(());
    };
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("result.oxdb");
    if case == "reject" {
        let error = preview(Source::Bundle).unwrap_err();
        assert!(!error.contains("PRIVATE"));
        return Ok(());
    }
    let plan = preview(Source::Bundle)?;
    let encoded = serde_json::to_string(&plan).unwrap();
    let reviewed: Plan = serde_json::from_str(&encoded).unwrap();
    assert_eq!(plan, reviewed);
    if case == "conflict" {
        assert!(migrate(Source::Bundle, &reviewed, &out).is_err());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
        return Ok(());
    }
    let mut changed = reviewed.clone();
    changed.tables[0].columns[1].nullable = true;
    assert!(migrate(Source::Bundle, &changed, &out).is_err());
    changed = reviewed.clone();
    changed.warnings.push("unreviewed".into());
    assert!(migrate(Source::Bundle, &changed, &out).is_err());
    assert!(migrate(Source::MySql, &reviewed, &out).is_err());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    let gate = std::sync::Barrier::new(2);
    let (a, b) = std::thread::scope(|s| {
        let run = || {
            gate.wait();
            migrate(Source::Bundle, &reviewed, &out)
        };
        let task = s.spawn(run);
        (run(), task.join().unwrap())
    });
    assert_ne!(a.is_ok(), b.is_ok());
    let report = a.or(b)?;
    assert_eq!((report.tables, report.indexes, report.rows), (2, 2, 1200));
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    let bytes = fs::read(&out).unwrap();
    assert!(migrate(Source::Bundle, &reviewed, &out).is_err());
    assert_eq!(bytes, fs::read(&out).unwrap());
    let db = Database::open_existing(out)?;
    assert_eq!(db.cache_bytes(), Some(8 * 1024 * 1024));
    let row = db
        .execute("SELECT * FROM \"Samples\" WHERE id = 9223372036854775807")?
        .rows
        .remove(0);
    assert_eq!(
        row[2],
        Value::Text("Ω\0'; DROP TABLE empty; --\n".repeat(512))
    );
    assert_eq!(row[1].to_string(), "-0");
    assert_eq!(row[3], Value::Bool(true));
    assert!(db.execute("SELECT * FROM empty")?.rows.is_empty());
    assert_eq!(
        db.execute("SELECT COUNT(*) FROM \"Samples\" WHERE score=0")?
            .rows[0][0],
        Value::Int(400)
    );
    assert_eq!(
        db.execute("SELECT COUNT(*) FROM \"Samples\" WHERE text IS NULL")?
            .rows[0][0],
        Value::Int(239)
    );
    assert!(
        db.execute("INSERT INTO \"Samples\" VALUES(1,1.0,'record-1',TRUE)")
            .is_err()
    );
    Ok(())
}

#[test]
fn batch_limits_and_table_order_are_strict() {
    let header = header().to_string();
    let empty = json!({"table":"empty","rows":[["Null"]]});
    let samples = json!({"table":"Samples","rows":[[{"Int":1},{"Real":2.5},"Null",{"Bool":true}]]});
    child(
        "reject",
        &format!(
            "{header}\n{empty}\n{samples}\n{}",
            r#"{"end":true,"counts":[1,1]}"#
        ),
    );
    let rows = vec![vec![Value::Null]; 1025];
    let too_many = json!({"table":"empty","rows":rows});
    child(
        "reject",
        &format!(
            "{header}\n{too_many}\n{}",
            r#"{"end":true,"counts":[0,1025]}"#
        ),
    );
    let mut positional = crate::header();
    positional["tables"][1]["columns"][0] = json!(["a", "Text", true, false]);
    child(
        "reject",
        &format!("{positional}\n{}", r#"{"end":true,"counts":[0,0]}"#),
    );
}

#[test]
fn late_constraint_failures_leave_no_files() {
    let fixture = fixture();
    child("conflict", &fixture.replace("record-1199", "record-1"));
    child(
        "conflict",
        &fixture.replace("9223372036854774608", "9223372036854775807"),
    );
}

#[test]
fn rejects_truncated_malformed_and_lossy_bundles() {
    let header = header().to_string();
    let body = format!(
        "{header}\n{}\n{}",
        r#"{"table":"Samples","rows":[[{"Int":1},{"Real":2.5},"Null",{"Bool":true}]]}"#,
        r#"{"end":true,"counts":[1,0]}"#
    );
    for invalid in [
        body.replace("\"version\":1", "\"version\":2"),
        body.replace("Samples", "__oxigin_vectors_v1"),
        body.replace("\"primary\":true", "\"primary\":true,\"unknown\":0"),
        body.replace("\"Int\":1", "\"Text\":\"PRIVATE\""),
        body.replace("{\"Int\":1}", "\"Null\""),
        body.replace("\"Real\":2.5", "\"Int\":2"),
        body.replace("\"Real\":2.5", "\"Real\":9007199254740993"),
        body.replace("\"Real\":2.5", "\"Real\":18446744073709551617"),
        body.replace("\"Real\":2.5", "\"Real\":1e-500"),
        body.replace("\"Real\":2.5", "\"Real\":1e999"),
        body.replace("\"scores\"", "\"text_unique\""),
        body.replace("[1,0]", "[2,0]"),
        body.replace("\"end\":true", "\"end\":true,\"extra\":false"),
        body.clone() + "\n{}",
        body[..body.rfind('\n').unwrap()].to_owned(),
        header,
    ] {
        child("reject", &invalid);
    }
}
