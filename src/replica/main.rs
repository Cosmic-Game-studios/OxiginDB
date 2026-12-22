//! One-shot replication between Paged files. Transport and authentication
//! belong to the caller. Never mix progress messages into the data stream.
use oxigindb::{Database, RELEASE, private_file};
use std::{
    env,
    ffi::{OsStr, OsString},
    fs::File,
    io::{self, BufReader, BufWriter, IsTerminal, Write},
    path::Path,
    process::ExitCode,
};

const HELP: &str = r#"
  OxiginReplica enable PATH
  OxiginReplica cursor PATH
  OxiginReplica send PATH [--after CURSOR] [--output FILE]
  OxiginReplica apply PATH [--input FILE]
  OxiginReplica prune PATH CURSOR

Use an existing Paged database. Enable change tracking on one primary.
Send a full snapshot to an empty Paged database to make a read-only
follower. For later transfers, pass that follower's cursor to --after.
Prune removes history through CURSOR. Wait for every follower to apply it.

Send writes binary data to stdout or a new file and the cursor to stderr.
Apply reads binary data from stdin or a file. Enable, cursor, apply and
prune print one cursor on stdout. Only accept data from a trusted primary.
Use authenticated SSH pipes or protected files. See REPLICATION.md."#;

const USAGE: &str = "Invalid arguments. Run OxiginReplica --help for usage.";

fn path(arg: &OsStr) -> Result<&Path, String> {
    if arg.is_empty() || arg.as_encoded_bytes().starts_with(b"-") {
        return Err("Expected a file path. Prefix names starting with '-' with ./".into());
    }
    Ok(Path::new(arg))
}

fn cursor(arg: &OsStr) -> Result<&str, String> {
    // Validate format, ID and position together in the database transaction.
    arg.to_str()
        .filter(|s| !s.is_empty() && !s.starts_with('-'))
        .ok_or_else(|| "Expected a cursor from OxiginReplica cursor PATH.".into())
}

fn send_file(db: &Database, after: Option<&str>, file: &Path) -> Result<String, String> {
    if file.symlink_metadata().is_ok() {
        return Err("Output already exists. Choose a new file.".into());
    }
    let dir = file
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let temp = private_file::tempfile_in(dir)
        .map_err(|e| format!("Cannot create a temporary output file ({e})"))?;
    let end = db.send_replica(after, BufWriter::new(temp.as_file()))?;
    temp.as_file()
        .sync_all()
        .map_err(|e| format!("Cannot sync transfer ({e})"))?;
    // Publish only a complete export. The earlier existence check is just a shortcut.
    temp.persist_noclobber(file)
        .map_err(|e| format!("Cannot save transfer to a new file ({})", e.error))?;
    Ok(end)
}

fn run(args: &[OsString]) -> Result<(), String> {
    let print = |s: &str| {
        writeln!(io::stdout().lock(), "{s}")
            .map_err(|e| format!("Cannot write status. Check the cursor before retrying ({e})"))
    };
    if let [option] = args {
        match option.to_str() {
            Some("--help" | "-h") => return print(&format!("OxiginReplica {RELEASE}\n{HELP}")),
            Some("--version" | "-V") => return print(&format!("OxiginReplica {RELEASE}")),
            _ => {}
        }
    }
    let [verb, database, options @ ..] = args else {
        return Err(USAGE.into());
    };
    // Require Paged explicitly. A typo must never create a new database or
    // trigger recovery of a Classic file.
    let open = || Database::open_paged(path(database)?, 16 * 1024 * 1024);
    let status = match (verb.to_str(), options) {
        (Some("enable"), []) => open()?.enable_replication()?,
        (Some("cursor"), []) => open()?.replication_cursor()?,
        (Some("prune"), [value]) => {
            let through = cursor(value)?;
            open()?.prune_replication(through)?;
            through.to_owned()
        }
        (Some("send"), mut flags) => {
            let (mut after, mut output) = (None, None);
            while let [flag, value, rest @ ..] = flags {
                match flag.to_str() {
                    Some("--after") if after.is_none() => after = Some(cursor(value)?),
                    Some("--output") if output.is_none() => output = Some(path(value)?),
                    _ => return Err(USAGE.into()),
                }
                flags = rest;
            }
            if !flags.is_empty() {
                return Err(USAGE.into());
            }
            let end = match output {
                Some(file) => send_file(&open()?, after, file)?,
                None if io::stdout().is_terminal() => {
                    return Err("Pipe the binary transfer to apply or use --output FILE.".into());
                }
                None => open()?.send_replica(after, BufWriter::new(io::stdout().lock()))?,
            };
            let _ = writeln!(io::stderr().lock(), "{end}");
            return Ok(());
        }
        (Some("apply"), [flag, input]) if flag == "--input" => {
            let file = File::open(path(input)?)
                .map_err(|e| format!("Cannot open the transfer file ({e})"))?;
            open()?.apply_replica(BufReader::new(file))?
        }
        (Some("apply"), []) if io::stdin().is_terminal() => {
            return Err("Pipe a binary transfer to apply or use --input FILE.".into());
        }
        (Some("apply"), []) => open()?.apply_replica(io::stdin().lock())?,
        _ => return Err(USAGE.into()),
    };
    print(&status)
}

fn main() -> ExitCode {
    #[cfg(all(feature = "updates", windows, target_arch = "x86_64", not(test)))]
    oxigindb::updates::start();
    match run(&env::args_os().skip(1).collect::<Vec<_>>()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let _ = writeln!(
                io::stderr().lock(),
                "OxiginReplica: {}",
                error.escape_debug()
            );
            ExitCode::FAILURE
        }
    }
}
