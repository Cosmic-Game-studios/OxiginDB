//! CLI for the shared source adapters. Plans contain metadata, never SQL to run.
use oxigindb::migration::{Plan, Source, migrate, preview};
use oxigindb::private_file;
use std::{
    fs::File,
    io::{self, Read, Write},
    path::Path,
};

const LIMIT: usize = 32 * 1024 * 1024;
const USAGE: &str = "Check migration arguments with OxiginBridge --help.";
const INVALID: &str = "Invalid plan. Use the complete UTF-8 JSON from preview --out.";

#[derive(Debug)]
enum Action<'a> {
    Preview { out: Option<&'a Path> },
    Migrate { plan: &'a Path, out: &'a Path },
}

fn parse(args: &[String]) -> Result<(Source, Action<'_>, bool), String> {
    let [cmd, kind, flags @ ..] = args else {
        return Err(USAGE.into());
    };
    let source = match kind.as_str() {
        "mysql" => Source::MySql,
        "postgres" => Source::Postgres,
        "bundle" => Source::Bundle,
        _ => return Err("Choose a migration source of mysql, postgres or bundle.".into()),
    };
    let (mut plan, mut out, mut json) = (None, None, false);
    let mut flags = flags.iter();
    while let Some(flag) = flags.next() {
        let mut path = || {
            flags
                .next()
                .filter(|s| !s.is_empty() && !s.starts_with('-') && !s.contains("://"))
                .map(Path::new)
                .ok_or(USAGE)
        };
        match flag.as_str() {
            "--json" if !json => json = true,
            "--out" if out.is_none() => out = Some(path()?),
            "--plan" if plan.is_none() => plan = Some(path()?),
            _ => return Err(USAGE.into()),
        }
    }
    let action = match (cmd.as_str(), plan, out) {
        ("preview", None, out) => Action::Preview { out },
        ("migrate", Some(plan), Some(out)) => Action::Migrate { plan, out },
        ("migrate", _, _) => {
            return Err("Specify both --plan REVIEWED_PLAN.json and --out NEW.oxdb.".into());
        }
        _ => return Err(USAGE.into()),
    };
    Ok((source, action, json))
}

fn read_plan(path: &Path, source: Source) -> Result<Plan, String> {
    let file = File::open(path).map_err(|_| "Cannot open the reviewed plan.")?;
    if !file.metadata().is_ok_and(|m| m.is_file()) {
        return Err("The reviewed plan must be a regular file.".into());
    }
    let mut data = Vec::new();
    file.take(LIMIT as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|_| "Cannot read the reviewed plan.")?;
    if data.len() > LIMIT {
        return Err("Plan exceeds 32 MiB.".into());
    }
    let bytes = data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&data);
    // Typed deserialization rejects duplicate fields. Round-trip through JSON
    // as well to reject unknown fields, including those nested inside columns.
    let plan: Plan = serde_json::from_slice(bytes).map_err(|_| INVALID)?;
    let actual: serde_json::Value = serde_json::from_slice(bytes).map_err(|_| INVALID)?;
    if actual != serde_json::to_value(&plan).map_err(|_| INVALID)? {
        return Err(INVALID.into());
    }
    if plan.source != source {
        return Err("Source differs from the reviewed plan. Run preview again.".into());
    }
    Ok(plan)
}

fn save_plan(path: &Path, json: &str) -> Result<(), String> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut tmp = private_file::tempfile_in(dir).map_err(|_| "Cannot create a temporary plan.")?;
    writeln!(tmp, "{json}")
        .and_then(|_| tmp.as_file().sync_all())
        .map_err(|_| "Cannot write the plan.")?;
    tmp.persist_noclobber(path)
        .map_err(|_| "Cannot publish the plan. Choose a new file.")?;
    Ok(())
}

pub(super) fn run(args: &[String]) -> Result<(), String> {
    let (source, action, json) = parse(args)?;
    let dest = match &action {
        Action::Preview { out } => *out,
        Action::Migrate { out, .. } => Some(*out),
    };
    if dest.is_some_and(|p| p.symlink_metadata().is_ok()) {
        return Err("Output already exists. Choose a new file.".into());
    }
    let text = match action {
        Action::Preview { out } => {
            let plan = preview(source)?;
            let compact = serde_json::to_string(&plan).map_err(|_| INVALID)?;
            if compact.len() >= LIMIT {
                return Err("Plan exceeds 32 MiB.".into());
            }
            if let Some(path) = out {
                save_plan(path, &compact)?;
            }
            if json {
                compact
            } else {
                serde_json::to_string_pretty(&plan).map_err(|_| INVALID)?
            }
        }
        Action::Migrate { plan, out } => {
            let expected = read_plan(plan, source)?;
            // The adapter compares the reviewed plan with the live schema in
            // the same operation that streams the data to a new Paged file.
            let report = migrate(source, &expected, out)?;
            if json {
                serde_json::to_string(&report)
                    .map_err(|_| "Database created. Cannot encode the report.")?
            } else {
                format!(
                    "Created a Paged database with {} tables, {} rows and {} indexes.",
                    report.tables, report.rows, report.indexes
                )
            }
        }
    };
    writeln!(io::stdout().lock(), "{text}").map_err(|_| {
        "Cannot write stdout. Check for a completed output file before retrying.".into()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn args(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn migration_requires_explicit_review_and_target_and_never_takes_sql_or_urls() {
        for line in [
            "preview",
            "preview postgres --plan p",
            "preview mysql --json --json",
            "migrate bundle --out target",
            "migrate mysql --plan p",
            "migrate postgres --plan p --out x --apply",
            "migrate mysql --plan p --out x --out y",
            "preview mysql --sql DROP",
            "preview mysql://u:secret@host/db",
            "preview mysql --out mysql://u:secret@host/db",
        ] {
            let error = parse(&args(line)).unwrap_err();
            assert!(!error.contains("secret"));
        }
        assert!(matches!(
            parse(&args("preview bundle --out p --json")),
            Ok((Source::Bundle, Action::Preview { out: Some(_) }, true))
        ));
        assert!(matches!(
            parse(&args("migrate postgres --json --out x --plan p")),
            Ok((Source::Postgres, Action::Migrate { .. }, true))
        ));
    }

    #[test]
    fn reject_unknown_duplicate_or_wrong_source_fields_and_keep_existing_output() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("review.json");
        let sample = r#"{"source":"bundle","tables":[{"name":"books","columns":[{"name":"id","ty":"Int","primary":true,"nullable":false}],"indexes":[]}],"warnings":[]}"#;
        save_plan(&path, sample).unwrap();
        assert!(save_plan(&path, "other").is_err());
        read_plan(&path, Source::Bundle).unwrap();
        assert!(read_plan(&path, Source::MySql).is_err());
        for bad in [
            sample.replace("\"ty\"", "\"secret\":1,\"ty\""),
            sample.replace("\"ty\"", "\"ty\":\"Text\",\"ty\""),
            sample.replace("Int", "secret"),
            format!("{sample} {{}}"),
        ] {
            fs::write(&path, bad).unwrap();
            assert!(
                !read_plan(&path, Source::Bundle)
                    .unwrap_err()
                    .contains("secret")
            );
        }
    }
}
