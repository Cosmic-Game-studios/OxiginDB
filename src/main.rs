//! Console and standalone client. All database work goes through the library.
mod net;

use oxigindb::{Database, QueryResult, RELEASE, Value, model::Statement, parser, vault};
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;
use std::{
    env, fs,
    io::{self, IsTerminal, Read, Write},
    process::ExitCode,
    time::Instant,
};
use zeroize::Zeroizing;

const HELP: &str = r#"

  oxigindb create FILE [--json]       Create an empty Classic database
  oxigindb create-paged FILE [CACHE_MIB] [--json]
  oxigindb migrate-paged SOURCE DEST [CACHE_MIB] [--json]
  oxigindb info FILE [--cache-mib N] [--json]   Alias: status
  oxigindb verify FILE [--json]        Check an existing, closed database
  oxigindb backup SOURCE.oxdb NEW.oxbak [--json]
  oxigindb verify-backup SOURCE.oxbak [--json]
  oxigindb restore SOURCE.oxbak NEW.oxdb [--json]
  oxigindb [--db FILE [--cache-mib N] | --memory] [--sql SQL | --file FILE] [--json]
  oxigindb serve [--db FILE [--cache-mib N]] [--port PORT]
  oxigindb connect [--port PORT] [--sql SQL | --file FILE] [--json]
  oxigindb --generate-token [--json]   Print a new secret for local TCP access
  oxigindb --version                  Show the release (short form -V)
  oxigindb --help                     Show this help (short form -h)

Without --sql or --file, the console reads standard input.
End interactive statements with a semicolon.
  .tables    List tables       .reset    Clear input
  .version   Show release      .help     Show help
  .exit      Quit
Local console only
  .create FILE         Create and switch to a new Classic database
  .create-paged FILE   Create and switch to a new Paged database
  .open FILE           Switch to an existing database
  .info                Show storage, cache and table counts

Creation and migration require a new destination. migrate-paged copies
an existing Classic database to a separate Paged file. Cache sizes are
whole MiB from 1 to 1024 (default 16). Use --cache-mib for Paged only.

Backups are encrypted. Restore creates a new, unencrypted database.
Use the hidden passphrase prompt or supply OXIGIN_BACKUP_PASSPHRASE
through a secret manager. Never put a passphrase in command arguments.

The default database is oxigin.oxdb in the working directory.
The server listens on 127.0.0.1. The default port is 7432.
Set OXIGIN_TCP_READ_TOKEN before serve. Optionally add a distinct
OXIGIN_TCP_WRITE_TOKEN. Set OXIGIN_TOKEN for connect to the intended token.

  oxigindb create shop.oxdb
  oxigindb --db shop.oxdb --sql "SHOW TABLES"
  oxigindb --memory --file examples/quickstart.sql --json"#;

const CREATE_USAGE: &str = "Specify one new database file. Usage: oxigindb create FILE [--json]";
const MIB: usize = 1024 * 1024;
const DEFAULT_CACHE: usize = 16 * MIB;

fn cache_size(s: &str) -> Result<usize, String> {
    s.parse::<usize>()
        .ok()
        .filter(|n| (1..=1024).contains(n))
        .map(|n| n * MIB)
        .ok_or_else(|| "Choose a whole cache size from 1 to 1024 MiB.".into())
}

#[derive(Debug, PartialEq)]
enum Mode {
    Local,
    Create,
    CreatePaged,
    MigratePaged,
    Backup,
    Restore,
    VerifyBackup,
    Verify,
    Info,
    Serve,
    Connect,
}

fn command(name: &str) -> Option<Mode> {
    match name {
        "create" => Some(Mode::Create),
        "create-paged" => Some(Mode::CreatePaged),
        "migrate-paged" => Some(Mode::MigratePaged),
        "backup" => Some(Mode::Backup),
        "restore" => Some(Mode::Restore),
        "verify-backup" => Some(Mode::VerifyBackup),
        "verify" => Some(Mode::Verify),
        "info" | "status" => Some(Mode::Info),
        "serve" => Some(Mode::Serve),
        "connect" => Some(Mode::Connect),
        _ => None,
    }
}

#[derive(Debug)]
enum Input {
    Sql(String),
    File(String),
}

#[derive(Debug)]
struct Options {
    mode: Mode,
    path: Option<String>,
    source: Option<String>,
    cache: Option<usize>,
    port: u16,
    input: Option<Input>,
    json: bool,
}

fn options(args: Vec<String>) -> Result<Options, String> {
    let mut args = args.into_iter().peekable();
    let mode = if let Some(mode) = args.peek().and_then(|s| command(s)) {
        args.next();
        mode
    } else {
        Mode::Local
    };
    let mut input = None;
    let mut db = None;
    let mut source = None;
    let mut cache = None;
    let usage = match mode {
        Mode::Create => Some(CREATE_USAGE),
        Mode::CreatePaged => Some("Usage: oxigindb create-paged FILE [CACHE_MIB] [--json]"),
        Mode::MigratePaged => {
            Some("Usage: oxigindb migrate-paged SOURCE DEST [CACHE_MIB] [--json]")
        }
        Mode::Info => Some("Usage: oxigindb info FILE [--cache-mib N] [--json]"),
        Mode::Backup => Some("Usage: oxigindb backup SOURCE.oxdb NEW.oxbak [--json]"),
        Mode::Restore => Some("Usage: oxigindb restore SOURCE.oxbak NEW.oxdb [--json]"),
        Mode::VerifyBackup => Some("Usage: oxigindb verify-backup SOURCE.oxbak [--json]"),
        Mode::Verify => Some("Usage: oxigindb verify FILE [--json]"),
        _ => None,
    };
    let mut port = None;
    let mut json = false;
    while let Some(flag) = args.next() {
        let mut next = || {
            args.next()
                .filter(|v| {
                    !matches!(
                        v.as_str(),
                        "--db"
                            | "--memory"
                            | "--cache-mib"
                            | "--port"
                            | "--sql"
                            | "--file"
                            | "--json"
                            | "--version"
                            | "-V"
                            | "--help"
                            | "-h"
                    )
                })
                .ok_or_else(|| format!("Missing value for {flag}."))
        };
        match flag.as_str() {
            "--json" if mode != Mode::Serve => json = true,
            "--cache-mib"
                if cache.is_none()
                    && matches!(
                        mode,
                        Mode::CreatePaged
                            | Mode::MigratePaged
                            | Mode::Local
                            | Mode::Serve
                            | Mode::Info
                    ) =>
            {
                cache = Some(cache_size(&next()?)?);
            }
            "--db" if db.is_none() && matches!(mode, Mode::Local | Mode::Serve) => {
                db = Some(Some(next()?))
            }
            "--memory" if db.is_none() && mode == Mode::Local => db = Some(None),
            "--port" if matches!(mode, Mode::Connect | Mode::Serve) && port.is_none() => {
                port = Some(
                    next()?
                        .parse::<u16>()
                        .ok()
                        .filter(|n| *n > 0)
                        .ok_or("Choose a port between 1 and 65535.")?,
                );
            }
            "--sql" if input.is_none() && matches!(mode, Mode::Local | Mode::Connect) => {
                input = Some(Input::Sql(next()?))
            }
            "--file" if input.is_none() && matches!(mode, Mode::Local | Mode::Connect) => {
                input = Some(Input::File(next()?))
            }
            path => {
                let Some(usage) = usage else {
                    return Err(format!("Unknown or misplaced option {flag}. See --help."));
                };
                if path.trim().is_empty() || path.starts_with('-') {
                    return Err(usage.into());
                }
                if matches!(mode, Mode::MigratePaged | Mode::Backup | Mode::Restore)
                    && source.is_none()
                {
                    source = Some(path.to_owned());
                } else if db.is_none() {
                    db = Some(Some(path.to_owned()));
                } else if matches!(mode, Mode::CreatePaged | Mode::MigratePaged) && cache.is_none()
                {
                    cache = Some(cache_size(path)?);
                } else {
                    return Err(usage.into());
                }
            }
        }
    }
    if let Some(usage) = usage
        && db.is_none()
    {
        return Err(usage.into());
    }
    if cache.is_some() && db == Some(None) {
        return Err("--cache-mib requires a Paged database file.".into());
    }
    Ok(Options {
        mode,
        path: db.unwrap_or_else(|| Some("oxigin.oxdb".to_owned())),
        source,
        cache,
        port: port.unwrap_or(7432),
        input,
        json,
    })
}

// Keep duplicate column labels and native SQL scalar types in JSON.
#[derive(Debug, Serialize, Deserialize)]
struct Output {
    columns: Vec<String>,
    rows: Vec<Vec<Json>>,
    affected: usize,
    plan: String,
}

impl From<QueryResult> for Output {
    fn from(result: QueryResult) -> Self {
        let rows = result
            .rows
            .into_iter()
            .map(|row| {
                row.into_iter()
                    .map(|v| match v {
                        Value::Null => Json::Null,
                        Value::Bool(b) => b.into(),
                        Value::Int(n) => n.into(),
                        Value::Real(x) => x.0.into(),
                        Value::Text(s) => Json::String(s),
                    })
                    .collect()
            })
            .collect();
        Self {
            columns: result.columns,
            rows,
            affected: result.affected,
            plan: result.plan,
        }
    }
}

fn printable(s: &str) -> String {
    let mut text = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_control() {
            text.extend(c.escape_default());
        } else {
            text.push(c);
        }
    }
    text
}

fn preview(s: &str, shortened: &mut bool) -> String {
    const MAX: usize = 64;
    let prefix = s
        .char_indices()
        .nth(MAX + 1)
        .map_or(s, |(end, _)| &s[..end]);
    let mut text = printable(prefix);
    if text.chars().count() > MAX {
        *shortened = true;
        text = text.chars().take(MAX - 1).collect();
        text.push('…');
    }
    text
}

fn cell(value: &Json, shortened: &mut bool) -> String {
    match value {
        Json::Null => "NULL".to_owned(),
        Json::String(s) => preview(s, shortened),
        v => v.to_string(),
    }
}

fn table(result: &Output, out: &mut impl Write) -> io::Result<()> {
    let mut shortened = false;
    let headers: Vec<_> = result
        .columns
        .iter()
        .map(|h| preview(h, &mut shortened))
        .collect();
    let mut widths: Vec<_> = headers.iter().map(|s| s.chars().count()).collect();
    for row in &result.rows {
        for (width, value) in widths.iter_mut().zip(row) {
            *width = (*width).max(cell(value, &mut shortened).chars().count());
        }
    }
    for (header, width) in headers.iter().zip(&widths) {
        write!(out, "  {header:<width$}")?;
    }
    writeln!(out)?;
    for width in &widths {
        write!(out, "  {}", "─".repeat(*width))?;
    }
    writeln!(out)?;
    for row in &result.rows {
        for (width, value) in widths.iter().zip(row) {
            let s = cell(value, &mut shortened);
            if value.is_number() {
                write!(out, "  {s:>width$}")?;
            } else {
                write!(out, "  {s:<width$}")?;
            }
        }
        writeln!(out)?;
    }
    if shortened {
        writeln!(
            out,
            "  Long fields are truncated. Use --json to see full values."
        )?;
    }
    Ok(())
}

fn display(result: Output, json: bool, ms: f64) -> io::Result<()> {
    let mut out = io::BufWriter::new(io::stdout().lock());
    if json {
        serde_json::to_writer(&mut out, &result)?;
        writeln!(out)?;
    } else {
        let count = if result.columns.is_empty() {
            match result.affected {
                1 => "1 row affected".to_owned(),
                n => format!("{n} rows affected"),
            }
        } else {
            table(&result, &mut out)?;
            match result.rows.len() {
                1 => "1 row".to_owned(),
                n => format!("{n} rows"),
            }
        };
        writeln!(
            out,
            "  {count}  ·  {ms:.3} ms  ·  {}",
            printable(&result.plan)
        )?;
    }
    out.flush()
}

// Ignore terminators in comments and in literals, including doubled delimiters.
fn complete(sql: &str) -> bool {
    let mut chars = sql.chars().peekable();
    let mut ended = false;
    while let Some(c) = chars.next() {
        match c {
            '-' if chars.next_if_eq(&'-').is_some() => {
                chars.by_ref().take_while(|c| *c != '\n').for_each(drop);
            }
            '/' if chars.next_if_eq(&'*').is_some() => loop {
                if !chars.by_ref().any(|c| c == '*') {
                    return false;
                }
                if chars.next_if_eq(&'/').is_some() {
                    break;
                }
            },
            '\'' | '"' | '`' => {
                ended = false;
                loop {
                    if !chars.by_ref().any(|ch| ch == c) {
                        return false;
                    }
                    if chars.next_if_eq(&c).is_none() {
                        break;
                    }
                }
            }
            c if c.is_whitespace() => {}
            _ => ended = c == ';',
        }
    }
    if !ended {
        return false;
    }
    // Keep an explicit transaction in one request. Parse errors still go to
    // execute so the user gets a diagnostic instead of another prompt.
    !parser::parse(sql).is_ok_and(|stmts| {
        matches!(stmts.first(), Some(Statement::Begin))
            && !stmts
                .iter()
                .any(|s| matches!(s, Statement::Commit | Statement::Rollback))
    })
}

enum Target {
    Local {
        db: Box<Database>,
        path: Option<String>,
    },
    Server(net::Client),
}

fn info(db: &Database, path: Option<&str>, json: bool) -> Result<(), String> {
    let storage = if path.is_none() {
        "Memory"
    } else if db.is_paged() {
        "Paged"
    } else {
        "Classic"
    };
    let cache = db.cache_bytes();
    let schema = db.schema()?;
    let file_bytes = path.map(|_| schema.bytes);
    let tables = schema.tables.len();
    let rows = schema.tables.iter().map(|t| t.rows as u64).sum::<u64>();
    if json {
        println!(
            "{}",
            serde_json::json!({
                "release": RELEASE, "path": path, "storage": storage,
                "file_bytes": file_bytes, "cache_bytes": cache, "tables": tables, "rows": rows,
            })
        );
    } else {
        println!("OxiginDB {RELEASE}  ·  {storage}");
        if let Some(path) = path {
            println!("File         {}", printable(path));
            println!("File size    {} bytes", schema.bytes);
        }
        if let Some(bytes) = cache {
            if bytes.is_multiple_of(MIB) {
                println!("Page cache   {} MiB", bytes / MIB);
            } else {
                println!("Page cache   {bytes} bytes");
            }
        }
        println!("Tables       {tables}\nRows         {rows}");
    }
    Ok(())
}

impl Target {
    fn info(&self, json: bool) -> Result<(), String> {
        match self {
            Self::Local { db, path } => info(db, path.as_deref(), json),
            Self::Server(_) => {
                Err("Storage information is available only in the local console.".into())
            }
        }
    }

    fn execute(&self, sql: &str, json: bool) -> Result<(), String> {
        let sql = sql.trim_start_matches('\u{feff}');
        let start = Instant::now();
        let result = match self {
            Self::Local { db, .. } => Output::from(db.execute(sql)?),
            Self::Server(client) => client.query(sql)?,
        };
        display(result, json, start.elapsed().as_secs_f64() * 1000.).map_err(|e| e.to_string())
    }

    fn switch(&mut self, command: &str, arg: &str) -> Result<(), String> {
        let Self::Local { db, path: current } = self else {
            return Err(format!("{command} is available only in the local console."));
        };
        let path = arg.trim();
        let path = if let Some(quote @ ('\'' | '"')) = path.chars().next() {
            path[1..]
                .strip_suffix(quote)
                .ok_or("Missing closing quote in file name.")?
        } else {
            path
        };
        if path.is_empty() {
            return Err(format!(
                "Specify a database file. Example: {command} shop.oxdb"
            ));
        }
        if current.is_none() && !db.schema()?.tables.is_empty() {
            return Err(
                "Switching would discard in-memory tables. Open the file in another console."
                    .into(),
            );
        }
        // Acquire the replacement first. On error the current database stays open.
        **db = match command {
            ".create" => Database::create(path)?,
            ".create-paged" => Database::create_paged(path, DEFAULT_CACHE)?,
            _ => Database::open_existing(path)?,
        };
        *current = Some(path.to_owned());
        report_recovery(db)?;
        eprintln!("Using {}. Type .tables to list tables.", printable(path));
        Ok(())
    }
}

fn repl(mut target: Target, json: bool) -> Result<(), String> {
    eprintln!("OxiginDB {RELEASE}    End SQL with ;    .help    .exit");
    let mut pending = String::new();
    loop {
        eprint!(
            "{}",
            if pending.is_empty() {
                "oxigin › "
            } else {
                "     … › "
            }
        );
        let mut line = String::new();
        if io::stdin()
            .read_line(&mut line)
            .map_err(|e| e.to_string())?
            == 0
        {
            return if pending.trim().is_empty() {
                Ok(())
            } else {
                Err("Incomplete input discarded.".into())
            };
        }
        let input = line.trim();
        let (command, arg) = input.split_once(char::is_whitespace).unwrap_or((input, ""));
        match input {
            ".exit" | ".quit" => return Ok(()),
            ".help" => {
                eprintln!("OxiginDB {RELEASE} · SQL console{HELP}");
                continue;
            }
            ".version" if pending.is_empty() => {
                eprintln!("OxiginDB {RELEASE}");
                continue;
            }
            ".info" | ".status" if pending.is_empty() => {
                if let Err(error) = target.info(json) {
                    report(&error, json);
                }
                continue;
            }
            _ if pending.is_empty() && matches!(command, ".create" | ".create-paged" | ".open") => {
                if let Err(error) = target.switch(command, arg) {
                    report(&error, json);
                }
                continue;
            }
            ".reset" => {
                pending.clear();
                continue;
            }
            ".tables" if pending.is_empty() => pending.push_str("SHOW TABLES;"),
            "" if pending.is_empty() => continue,
            _ => pending.push_str(&line),
        }
        if complete(&pending) {
            if let Err(error) = target.execute(&pending, json) {
                report(&error, json);
            }
            pending.clear();
        }
    }
}

fn report_recovery(db: &Database) -> Result<(), String> {
    if let Some(path) = db.recovered_tail()? {
        eprintln!(
            "Recovered the last complete transaction. The incomplete log tail was saved at '{}'.",
            printable(&path.display().to_string())
        );
    }
    Ok(())
}

fn backup_passphrase(confirm: bool) -> Result<Zeroizing<String>, String> {
    match env::var("OXIGIN_BACKUP_PASSPHRASE") {
        Ok(value) => {
            let value = Zeroizing::new(value);
            vault::check_passphrase(value.as_bytes())?;
            return Ok(value);
        }
        Err(env::VarError::NotUnicode(_)) => {
            return Err("OXIGIN_BACKUP_PASSPHRASE must be UTF-8.".into());
        }
        Err(env::VarError::NotPresent) => {}
    }
    if !io::stdin().is_terminal() || !io::stderr().is_terminal() {
        return Err("Use an interactive terminal or configure OXIGIN_BACKUP_PASSPHRASE through a secret manager.".into());
    }
    let prompt = |message: &str| {
        rpassword::prompt_password(message)
            .map(Zeroizing::new)
            .map_err(|_| "Could not read the backup passphrase securely.")
    };
    let value = prompt("Backup passphrase (hidden) > ")?;
    vault::check_passphrase(value.as_bytes())?;
    if confirm && prompt("Confirm passphrase (hidden) > ")? != value {
        return Err("Passphrases do not match.".into());
    }
    Ok(value)
}

fn maintenance(opts: Options) -> Result<(), String> {
    let path = opts.path.as_deref().ok_or("Missing file name.")?;
    let (key, description) = match opts.mode {
        Mode::Verify => {
            Database::verify_file(path)?;
            ("verified", "Verified database")
        }
        Mode::VerifyBackup => {
            let password = backup_passphrase(false)?;
            vault::verify(path, password.as_bytes())?;
            ("verified", "Verified encrypted backup and database")
        }
        Mode::Backup => {
            let source = opts.source.as_deref().ok_or("Missing source database.")?;
            let password = backup_passphrase(true)?;
            // A normal Classic open can recover a torn final transaction.
            // Require a clean source before opening it for a manual backup.
            Database::verify_file(source)?;
            let db = Database::open_existing(source)?;
            vault::backup(&db, path, password.as_bytes())?;
            ("created", "Created encrypted backup")
        }
        Mode::Restore => {
            let source = opts.source.as_deref().ok_or("Missing encrypted backup.")?;
            let password = backup_passphrase(false)?;
            vault::restore(source, path, password.as_bytes())?;
            ("created", "Restored verified, unencrypted database")
        }
        _ => unreachable!(),
    };
    if opts.json {
        println!("{}", serde_json::json!({(key):path, "release":RELEASE}));
    } else {
        println!(
            "OxiginDB {RELEASE}  ·  {description} '{}'.",
            printable(path)
        );
    }
    Ok(())
}

fn run(opts: Options) -> Result<(), String> {
    if matches!(
        opts.mode,
        Mode::Backup | Mode::Restore | Mode::Verify | Mode::VerifyBackup
    ) {
        return maintenance(opts);
    }
    if matches!(opts.mode, Mode::CreatePaged | Mode::MigratePaged) {
        let path = opts.path.as_deref().ok_or("Missing destination.")?;
        let cache = opts.cache.unwrap_or(DEFAULT_CACHE);
        if opts.mode == Mode::MigratePaged {
            let source = opts.source.as_deref().ok_or("Missing Classic database.")?;
            let db = Database::open_existing(source)?;
            if db.is_paged() {
                return Err("The source is already Paged. Choose a Classic database.".into());
            }
            db.copy_to_paged(path, cache)?;
        } else {
            drop(Database::create_paged(path, cache)?);
        }
        if opts.json {
            let mut result = serde_json::json!({
                "created": path, "release": RELEASE, "storage": "Paged", "cache_bytes": cache
            });
            if let Some(source) = opts.source {
                result["source"] = source.into();
            }
            println!("{result}");
        } else {
            let dest = printable(path);
            let mib = cache / MIB;
            if let Some(source) = opts.source {
                println!(
                    "OxiginDB {RELEASE}  ·  Copied '{}' to Paged database '{dest}' ({mib} MiB cache).",
                    printable(&source)
                );
            } else {
                println!(
                    "OxiginDB {RELEASE}  ·  Created empty Paged database '{dest}' ({mib} MiB cache)."
                );
            }
        }
        return Ok(());
    }
    if opts.mode == Mode::Create {
        let path = opts.path.as_deref().ok_or(CREATE_USAGE)?;
        drop(Database::create(path)?);
        if opts.json {
            println!(
                "{}",
                serde_json::json!({"created": path, "release": RELEASE})
            );
        } else {
            let file = printable(path);
            println!("OxiginDB {RELEASE}  ·  Created empty database '{file}'.");
            let cli = if cfg!(windows) {
                ".\\oxigindb.exe"
            } else {
                "oxigindb"
            };
            let quoted = if cfg!(windows) {
                file.replace('\'', "''")
            } else {
                file.replace('\'', "'\\''")
            };
            println!("Open the SQL console with {cli} --db '{quoted}'");
            println!("Then enter SHOW TABLES; or type .help for commands.");
        }
        return Ok(());
    }
    let open = || match (&opts.path, opts.cache) {
        (None, _) => Ok(Database::memory()),
        (Some(p), Some(cache)) => Database::open_paged(p, cache),
        (Some(p), None) if opts.mode == Mode::Info => Database::open_existing(p),
        (Some(p), None) => Database::open(p),
    };
    if opts.mode == Mode::Info {
        return info(&open()?, opts.path.as_deref(), opts.json);
    }
    if opts.mode == Mode::Serve {
        return net::serve(opts.port, open);
    }
    let input = match opts.input {
        Some(Input::Sql(s)) => Some(s),
        Some(Input::File(path)) => Some(
            fs::read_to_string(&path).map_err(|e| format!("Cannot read SQL file ‘{path}’. {e}"))?,
        ),
        None if io::stdin().is_terminal() => None,
        None => {
            let mut s = String::new();
            io::stdin()
                .read_to_string(&mut s)
                .map_err(|e| e.to_string())?;
            Some(s)
        }
    };
    let target = if opts.mode == Mode::Connect {
        Target::Server(net::Client::new(opts.port)?)
    } else {
        let db = open()?;
        if input.is_none() {
            report_recovery(&db)?;
        }
        Target::Local {
            db: Box::new(db),
            path: opts.path,
        }
    };
    match input {
        Some(sql) => target.execute(&sql, opts.json),
        None => repl(target, opts.json),
    }
}

fn report(error: &str, json: bool) {
    if json {
        eprintln!("{}", serde_json::json!({"error":error}));
    } else {
        eprintln!("Error: {}", printable(error));
    }
}

fn main() -> ExitCode {
    #[cfg(all(feature = "updates", windows, target_arch = "x86_64", not(test)))]
    oxigindb::updates::start();
    let args: Vec<_> = env::args().skip(1).collect();
    let json = args.iter().any(|s| s == "--json");
    if args
        .iter()
        .filter(|s| *s != "--json")
        .map(String::as_str)
        .eq(["--generate-token"])
        && args.len() <= 2
    {
        return match net::generate_token() {
            Ok(token) => {
                if json {
                    println!("{}", serde_json::json!({"token":token}));
                } else {
                    println!("{token}");
                }
                ExitCode::SUCCESS
            }
            Err(error) => {
                report(&error, json);
                ExitCode::FAILURE
            }
        };
    }
    let first = args.iter().find(|s| *s != "--json").map(String::as_str);
    let flag = match args.as_slice() {
        [cmd, opt] if command(cmd).is_some() => Some(opt.as_str()),
        _ => first,
    };
    match flag {
        Some("--help" | "-h") => {
            println!("OxiginDB {RELEASE} · SQL console{HELP}");
            return ExitCode::SUCCESS;
        }
        Some("--version" | "-V") => {
            if json {
                println!(
                    "{}",
                    serde_json::json!({"product":"OxiginDB", "release":RELEASE})
                );
            } else {
                println!("OxiginDB {RELEASE}");
            }
            return ExitCode::SUCCESS;
        }
        _ => {}
    }
    match options(args).and_then(run) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            report(&message, json);
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_handles_strings_comments_and_transactions() {
        assert!(complete("SELECT * FROM t; -- note\n /* ;x */"));
        assert!(complete("INSERT INTO t VALUES ('a'';b');\n"));
        assert!(!complete("INSERT INTO t VALUES ('a'';"));
        assert!(!complete("SELECT * FROM t; /* pending"));
        assert!(!complete("BEGIN;\nSHOW TABLES;"));
        assert!(complete("BEGIN;\nSHOW TABLES; COMMIT;"));
        assert!(complete("BEGIN; ROLLBACK;"));
    }

    #[test]
    fn flags_are_exclusive() {
        for args in [
            "--sql a --file b",
            "--db x --memory",
            "serve --port 0",
            "connect --db x",
            "serve --sql a",
            "--db --json",
            "create",
            "create --json",
            "create --db x",
            "create a b",
            "create a --memory",
            "create a --sql b",
            "create a --port 8080",
            "backup",
            "backup source",
            "backup source target unexpected",
            "backup source target --password value",
            "restore src target --cache-mib 1",
            "restore src target --sql query",
            "restore src --db dest",
            "verify-backup src --memory",
            "verify src target",
        ] {
            assert!(options(args.split_whitespace().map(str::to_owned).collect()).is_err());
        }
    }

    #[test]
    fn page_cache_arguments_are_bounded_and_local() {
        let parse = |args: &str| options(args.split_whitespace().map(str::to_owned).collect());
        for invalid in [
            "create-paged",
            "create-paged x 0",
            "create-paged x 1025",
            "create-paged x 2 --cache-mib 4",
            "migrate-paged a",
            "migrate-paged a b --port 4",
            "status a --sql b",
            "--memory --cache-mib 8",
            "serve --cache-mib 1 --cache-mib 2",
            "connect --cache-mib 8",
        ] {
            assert!(parse(invalid).is_err(), "{invalid}");
        }
        assert_eq!(
            parse("create-paged file 1024").unwrap().cache,
            Some(1024 * MIB)
        );
        assert_eq!(
            parse("serve --db file --cache-mib 1").unwrap().cache,
            Some(MIB)
        );
    }

    #[test]
    fn local_paged_switch_tracks_the_active_file_and_preserves_a_failed_switch() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("my catalog.oxdb");
        let file = file.to_str().unwrap();
        let mut target = Target::Local {
            db: Box::new(Database::memory()),
            path: None,
        };
        target
            .switch(".create-paged", &format!("\"{file}\""))
            .unwrap();
        assert!(target.switch(".create-paged", file).is_err());
        let Target::Local { db, path } = target else {
            unreachable!()
        };
        assert_eq!(path.as_deref(), Some(file));
        assert!(db.is_paged());
        assert_eq!(db.cache_bytes(), Some(DEFAULT_CACHE));
    }

    #[test]
    fn local_switch_requires_a_valid_replacement_and_preserves_memory() {
        let temp = tempfile::tempdir().unwrap();
        let first = temp.path().join("first db.oxdb");
        let first = first.to_str().unwrap();
        let second = temp.path().join("other.oxdb");
        let second = second.to_str().unwrap();
        let mut target = Target::Local {
            db: Box::new(Database::memory()),
            path: None,
        };
        assert!(target.switch(".open", second).is_err());
        assert!(!std::path::Path::new(second).exists());
        target.switch(".create", &format!("\"{first}\"")).unwrap();
        let Target::Local { db, .. } = &target else {
            unreachable!()
        };
        db.execute("CREATE TABLE items (id INT)").unwrap();
        target.switch(".create", second).unwrap();
        assert!(target.switch(".create", first).is_err());
        assert!(Database::open_existing(second).is_err());
        target.switch(".open", first).unwrap();
        let Target::Local { db, .. } = &target else {
            unreachable!()
        };
        assert_eq!(db.schema().unwrap().tables[0].name, "items");
        let mem = Database::memory();
        mem.execute("CREATE TABLE scratch (id INT)").unwrap();
        let mut active = Target::Local {
            db: Box::new(mem),
            path: None,
        };
        assert!(active.switch(".open", second).is_err());
        assert!(Database::open_existing(second).is_ok());
    }

    #[test]
    fn json_preserves_types_and_column_order() {
        let output = Output::from(QueryResult {
            columns: vec!["x".into(), "x".into(), "y".into(), "z".into()],
            rows: vec![vec![
                Value::Bool(true),
                Value::Null,
                Value::Int(123),
                Value::Text("hi\n".into()),
            ]],
            ..Default::default()
        });
        assert_eq!(
            serde_json::to_value(&output).unwrap()["rows"],
            serde_json::json!([[true, null, 123, "hi\n"]])
        );
        let mut buf = Vec::new();
        table(&output, &mut buf).unwrap();
        assert!(String::from_utf8(buf).unwrap().contains("hi\\n"));
    }
}
