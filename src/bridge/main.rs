//! Keep reviewed imports separate from the opt-in MySQL maintenance path.

#[cfg(test)]
mod fixture;
mod migration;

use sqlx::{
    AssertSqlSafe, ConnectOptions, Row,
    mysql::{MySqlConnectOptions, MySqlConnection, MySqlSslMode},
};
use std::{
    env,
    io::{self, Write},
    net::IpAddr,
    path::{Path, PathBuf},
    process::ExitCode,
    time::Duration,
};
use tokio::time::timeout;

const HELP: &str = "OxiginBridge [--table NAME] [--operation analyze|optimize] [--ca PATH]
             [--apply --i-accept-the-risk]

Set OXIGIN_MYSQL_URL to a MySQL URL that names one database.
Default: read-only metadata report with maintenance suggestions.
--table NAME            Inspect one base table, with exact spelling and case.
--operation OP          Preview one operation for that table.
--ca PATH               Trust a PEM CA and require verified TLS even locally.
--apply                 Execute the selected operation exactly once.
--i-accept-the-risk     Required with --apply, --operation and --table.

Maintenance can cause locks, downtime, implicit commits, disk exhaustion,
replication lag and changed query plans. Verify backups before applying.
See MYSQL.md for maintenance details.

OxiginBridge preview mysql|postgres|bundle [--json] [--out NEW_PLAN.json]
OxiginBridge migrate mysql|postgres|bundle --plan REVIEWED_PLAN.json --out NEW.oxdb [--json]

Set OXIGIN_MIGRATE_MYSQL_URL, OXIGIN_MIGRATE_POSTGRES_URL or OXIGIN_IMPORT_BUNDLE.
Review the preview before migrating. Imports read the source and create a
new Paged database. Existing output files are never replaced.
Use --version for the release or see MIGRATION.md for import details.";
const URL_ERROR: &str = "Set OXIGIN_MYSQL_URL to mysql://user:password@host:port/database. Percent-encode credentials and omit URL options.";
const UNKNOWN: &str =
    "Maintenance outcome unknown. Check the server before retrying. No automatic retry.";
const RISK: &str = "Risk: locks, downtime, implicit commits and replication lag. Query plans can change. A rebuild may require substantial extra disk space.";
const CONNECT: Duration = Duration::from_secs(10);
const READ: Duration = Duration::from_secs(30);
const APPLY: Duration = Duration::from_secs(600);
type Result<T> = std::result::Result<T, &'static str>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Operation {
    Analyze,
    Optimize,
}
impl Operation {
    fn keyword(self) -> &'static str {
        match self {
            Self::Analyze => "ANALYZE",
            Self::Optimize => "OPTIMIZE",
        }
    }
}

#[derive(Default)]
struct Options {
    table: Option<String>,
    operation: Option<Operation>,
    ca: Option<PathBuf>,
    apply: bool,
}

fn parse(mut args: impl Iterator<Item = String>) -> Result<Options> {
    let mut opts = Options::default();
    let mut accepted = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--table" if opts.table.is_none() => {
                let name = args.next().ok_or("Missing table name.")?;
                identifier(&name)?;
                opts.table = Some(name);
            }
            "--operation" if opts.operation.is_none() => {
                opts.operation = Some(match args.next().as_deref() {
                    Some("analyze") => Operation::Analyze,
                    Some("optimize") => Operation::Optimize,
                    _ => return Err("Choose --operation analyze or --operation optimize."),
                });
            }
            "--ca" if opts.ca.is_none() => {
                let file = args
                    .next()
                    .filter(|s| !s.is_empty() && !s.starts_with("--"))
                    .ok_or("Missing CA path.")?;
                opts.ca = Some(file.into());
            }
            "--apply" if !opts.apply => opts.apply = true,
            "--i-accept-the-risk" if !accepted => accepted = true,
            _ => return Err("Unknown or repeated option. See OxiginBridge --help."),
        }
    }
    if opts.apply != accepted || (opts.apply && opts.operation.is_none()) {
        return Err(
            "Maintenance requires --table, --operation, --apply and --i-accept-the-risk together.",
        );
    }
    if opts.operation.is_some() && opts.table.is_none() {
        return Err("Specify exactly one --table with --operation.");
    }
    Ok(opts)
}

// Permit common names, including spaces, non-ASCII letters and embedded
// backticks. Refuse qualifiers, delimiters and terminal control characters.
fn identifier(name: &str) -> Result<String> {
    if name.is_empty()
        || name.trim() != name
        || name.chars().count() > 64
        || name.starts_with("--")
        || !name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '$' | ' ' | '`'))
    {
        return Err(
            "Unsupported identifier. Use one database or table name of at most 64 letters, digits, spaces, underscores, hyphens, dollar signs or backticks.",
        );
    }
    Ok(format!("`{}`", name.replace('`', "``")))
}

fn settings(url: &str, ca: Option<&Path>) -> Result<MySqlConnectOptions> {
    // Never pass user-controlled URL options (session SQL, charset, socket,
    // TLS mode) to the driver. Require an explicit user and database.
    let address = url.strip_prefix("mysql://").ok_or(URL_ERROR)?;
    let (authority, path) = address.split_once('/').ok_or(URL_ERROR)?;
    let (login, hostport) = authority.rsplit_once('@').ok_or(URL_ERROR)?;
    if login.is_empty()
        || login.starts_with(':')
        || hostport.is_empty()
        || hostport.starts_with(':')
        || path.is_empty()
        || path.contains('/')
        || url.contains(['?', '#', '\\'])
        || url.contains("%00")
        || url.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(URL_ERROR);
    }
    let mut opts = url.parse::<MySqlConnectOptions>().map_err(|_| URL_ERROR)?;
    let database = opts.get_database().ok_or(URL_ERROR)?;
    identifier(database)?;
    if matches!(
        database.to_ascii_lowercase().as_str(),
        "mysql" | "sys" | "information_schema" | "performance_schema"
    ) {
        return Err("Select an application database. System schemas are excluded.");
    }
    let host = opts
        .get_host()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_string();
    let local = host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback());
    if ca.is_none() && host.eq_ignore_ascii_case("localhost") {
        // Do not rely on DNS when allowing the loopback transport exception.
        opts = opts.host("127.0.0.1").ssl_mode(MySqlSslMode::Preferred);
    } else {
        let mode = if local && ca.is_none() {
            MySqlSslMode::Preferred
        } else {
            MySqlSslMode::VerifyIdentity
        };
        opts = opts.host(&host).ssl_mode(mode);
    }
    if let Some(path) = ca {
        opts = opts.ssl_ca(path);
    }
    Ok(opts
        .pipes_as_concat(false)
        .no_engine_substitution(false)
        .timezone(None)
        .set_names(false)
        .disable_statement_logging())
}

// Numeric metadata can be signed, unsigned or NULL depending on server and
// storage engine. Read decimal text, then validate before printing it.
type Metadata = (
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    String,
);
const METADATA: &str = "
    SELECT t.TABLE_NAME, t.ENGINE, CAST(t.TABLE_ROWS AS CHAR),
           CAST(t.DATA_LENGTH AS CHAR), CAST(t.INDEX_LENGTH AS CHAR),
           CAST(t.DATA_FREE AS CHAR),
           CAST(EXISTS (SELECT 1 FROM INFORMATION_SCHEMA.STATISTICS s
             WHERE s.TABLE_SCHEMA = t.TABLE_SCHEMA AND s.TABLE_NAME = t.TABLE_NAME
               AND CAST(s.TABLE_SCHEMA AS BINARY) = CAST(t.TABLE_SCHEMA AS BINARY)
               AND CAST(s.TABLE_NAME AS BINARY) = CAST(t.TABLE_NAME AS BINARY)
               AND s.INDEX_NAME = 'PRIMARY') AS CHAR)
    FROM INFORMATION_SCHEMA.TABLES t
    WHERE t.TABLE_SCHEMA = DATABASE()
      AND CAST(t.TABLE_SCHEMA AS BINARY) = CAST(DATABASE() AS BINARY)
      AND t.TABLE_TYPE = 'BASE TABLE'
      AND (? = '' OR CAST(t.TABLE_NAME AS BINARY) = CAST(? AS BINARY))
    ORDER BY t.TABLE_NAME LIMIT 1001";

fn number(s: &Option<String>) -> Option<u64> {
    s.as_ref()?.parse().ok()
}
fn size(bytes: Option<u64>) -> String {
    bytes.map_or_else(
        || "unknown".into(),
        |n| format!("{:.1} MiB", n as f64 / 1048576.0),
    )
}

fn maintenance_sql(database: &str, table: &str, op: Operation) -> Result<String> {
    Ok(format!(
        "{} TABLE {}.{}",
        op.keyword(),
        identifier(database)?,
        identifier(table)?
    ))
}

fn report(database: &str, row: &Metadata, operation: Option<Operation>) -> Result<()> {
    let (name, engine, rows, data, index, free, pk) = row;
    let engine = match engine.as_deref() {
        Some("InnoDB") => "InnoDB",
        Some("MyISAM") => "MyISAM",
        _ => "other",
    };
    let estimate = number(rows).map_or_else(|| "unknown".into(), |n| n.to_string());
    println!(
        "\n{}  [{engine}]  estimated rows {estimate}",
        identifier(name)?
    );
    println!(
        "  Data {}   Indexes {}   Reported free {}",
        size(number(data)),
        size(number(index)),
        size(number(free))
    );
    if pk == "0" {
        println!("  No visible primary key. Review uniqueness and common lookup patterns.");
    }
    if engine == "other" {
        if operation.is_some() {
            return Err("Maintenance is limited to InnoDB and MyISAM base tables.");
        }
        println!("  Inventory only. Maintenance not supported for this engine.");
        return Ok(());
    }
    if operation != Some(Operation::Optimize) {
        println!("  If statistics are stale after large changes, review this statement.");
        println!(
            "    {};",
            maintenance_sql(database, name, Operation::Analyze)?
        );
    }
    if operation == Some(Operation::Optimize)
        || (operation.is_none() && number(free).is_some_and(|n| n >= 64 * 1024 * 1024))
    {
        println!("  Check tablespace ownership and available disk before considering a rebuild.");
        println!(
            "    {};",
            maintenance_sql(database, name, Operation::Optimize)?
        );
    }
    Ok(())
}

fn outcome<'a>(messages: impl IntoIterator<Item = (&'a str, &'a str)>) -> Result<()> {
    let mut ok = false;
    for (kind, text) in messages {
        if kind.eq_ignore_ascii_case("note") {
            continue;
        }
        if kind.eq_ignore_ascii_case("error") {
            return Err(
                "MySQL reported a maintenance error. Check server diagnostics before retrying.",
            );
        }
        if kind.eq_ignore_ascii_case("warning") {
            return Err(
                "MySQL returned a maintenance warning. Check the outcome on the server before retrying.",
            );
        }
        if !kind.eq_ignore_ascii_case("status")
            || !(text.eq_ignore_ascii_case("OK")
                || text.eq_ignore_ascii_case("Table is already up to date"))
        {
            return Err(UNKNOWN);
        }
        ok = true;
    }
    if ok { Ok(()) } else { Err(UNKNOWN) }
}

async fn apply(
    conn: &mut MySqlConnection,
    database: &str,
    table: &str,
    op: Operation,
) -> Result<()> {
    // SQL parameters cannot represent identifiers. Both are validated and
    // separately backtick-quoted. The verb comes from a closed enum.
    let statement = maintenance_sql(database, table, op)?;
    eprintln!("Sending one maintenance statement. {RISK}");
    let rows = timeout(
        APPLY,
        sqlx::raw_sql(AssertSqlSafe(statement)).fetch_all(conn),
    )
    .await
    .map_err(|_| UNKNOWN)?
    .map_err(|_| UNKNOWN)?;
    let messages = rows
        .iter()
        .map(|row| {
            let kind: &str = row.try_get(2).map_err(|_| UNKNOWN)?;
            let text: &str = row.try_get(3).map_err(|_| UNKNOWN)?;
            Ok((kind, text))
        })
        .collect::<Result<Vec<_>>>()?;
    outcome(messages)?;
    println!(
        "MySQL confirmed {} TABLE. Measure the effect on your workload.",
        op.keyword()
    );
    Ok(())
}

async fn run(opts: Options, url: &str) -> Result<()> {
    let config = settings(url, opts.ca.as_deref())?;
    let database = config.get_database().ok_or(URL_ERROR)?;
    let mut conn = timeout(CONNECT, config.connect())
        .await
        .map_err(|_| "Connection timed out after 10 seconds.")?
        .map_err(|e| match e {
            sqlx::Error::Tls(_) => {
                "TLS verification failed. Check the certificate, host name and CA."
            }
            sqlx::Error::Database(_) => {
                "MySQL rejected the connection. Check credentials and database access."
            }
            _ => "Cannot connect to MySQL. Check the URL, network and TLS configuration.",
        })?;
    let (current, charset): (String, String) = timeout(
        READ,
        sqlx::query_as("SELECT CAST(DATABASE() AS CHAR), CAST(@@character_set_client AS CHAR)")
            .fetch_one(&mut conn),
    )
    .await
    .map_err(|_| "Database check timed out.")?
    .map_err(|_| "Could not verify the selected database and client encoding.")?;
    if current != database || !matches!(charset.as_str(), "utf8mb4" | "utf8mb3" | "utf8") {
        return Err(
            "Unexpected database name or client encoding. Check name casing and UTF-8 support.",
        );
    }
    let filter = opts.table.as_deref().unwrap_or("");
    let mut tables: Vec<Metadata> = timeout(
        READ,
        sqlx::query_as(METADATA)
            .bind(filter)
            .bind(filter)
            .fetch_all(&mut conn),
    )
    .await
    .map_err(|_| "Metadata query timed out. Narrow the request with --table.")?
    .map_err(|_| "Cannot read MySQL table metadata. Check permissions and server compatibility.")?;
    if opts.table.is_some() && !matches!(tables.as_slice(),[r] if r.0==filter) {
        return Err(
            "Expected one visible base table matching --table exactly. Check spelling, case and permissions.",
        );
    }
    if !opts.apply {
        println!("READ-ONLY DRY RUN   No maintenance will be executed.");
    }
    println!(
        "Database {}   {} visible base table(s){}",
        identifier(database)?,
        tables.len().min(1000),
        if tables.len() > 1000 {
            " shown (truncated, use --table)"
        } else {
            ""
        }
    );
    println!(
        "Metadata can be cached or estimated. Reported free space may be shared and is not guaranteed reclaimable."
    );
    tables.truncate(1000);
    for table in &tables {
        if opts.table.is_none() && identifier(&table.0).is_err() {
            println!("\nSkipped an unsupported table name.");
            continue;
        }
        report(database, table, opts.operation)?;
    }
    if opts.apply {
        let op = opts.operation.ok_or("Missing operation.")?;
        let name = opts.table.as_deref().ok_or("Missing table.")?;
        apply(&mut conn, database, name, op).await?;
    } else if !tables.is_empty() {
        println!("\n{RISK}");
    }
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn maintenance(args: Vec<String>) -> Result<()> {
    let opts = parse(args.into_iter())?;
    let url = env::var("OXIGIN_MYSQL_URL").map_err(|_| URL_ERROR)?;
    run(opts, &url).await
}

fn start(args: Vec<String>) -> std::result::Result<(), String> {
    if matches!(args.as_slice(),[a] if a=="--version" || a=="-V") {
        println!("OxiginBridge {}", oxigindb::RELEASE);
        return Ok(());
    }
    if matches!(args.as_slice(),[a] if a=="--help" || a=="-h") {
        println!("{HELP}");
        return Ok(());
    }
    // The synchronous migration API owns its own runtime for remote sources.
    if matches!(
        args.first().map(String::as_str),
        Some("preview" | "migrate")
    ) {
        return migration::run(&args);
    }
    maintenance(args).map_err(String::from)
}

fn main() -> ExitCode {
    #[cfg(all(feature = "updates", windows, target_arch = "x86_64", not(test)))]
    oxigindb::updates::start();
    let json = env::args_os().skip(1).any(|arg| arg == "--json");
    let args = env::args_os()
        .skip(1)
        .map(|arg| {
            arg.into_string()
                .map_err(|_| "Arguments must be valid Unicode.".to_string())
        })
        .collect::<std::result::Result<_, _>>();
    match args.and_then(start) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            let mut err = io::stderr().lock();
            if json {
                let _ = writeln!(err, "{}", serde_json::json!({"error": message}));
            } else {
                let _ = writeln!(err, "OxiginBridge: {}", message.escape_debug());
            }
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn cli(line: &str) -> Result<Options> {
        parse(line.split_whitespace().map(str::to_owned))
    }

    #[test]
    fn maintenance_requires_one_target_and_both_confirmations() {
        for line in ["", "--table orders", "--table orders --operation optimize"] {
            assert!(!cli(line).unwrap().apply);
        }
        for line in [
            "--table orders --operation analyze --apply",
            "--operation analyze --apply --i-accept-the-risk",
            "--table orders --operation analyze --i-accept-the-risk",
            "--table orders --apply --i-accept-the-risk",
            "--table orders --table other --operation analyze --apply --i-accept-the-risk",
            "--table orders --operation analyze --operation optimize --apply --i-accept-the-risk",
            "--table orders --operation rebuild --apply --i-accept-the-risk",
            "--table all --apply --i-accept-the-risk --operation analyze --apply",
        ] {
            assert!(cli(line).is_err(), "{line}");
        }
        let task = cli("--table orders --operation analyze --apply --i-accept-the-risk").unwrap();
        assert!(task.apply);
        assert_eq!(task.operation, Some(Operation::Analyze));
        assert_eq!(task.table.as_deref(), Some("orders"));
    }

    #[test]
    fn url_must_specify_an_application_database_and_cannot_override_transport() {
        for url in [
            "mysql://u:p@db",
            "postgres://u:p@db/orders",
            "mysql://db/orders",
            "mysql://u:p@/orders",
            "mysql://user:secret@db/orders/other",
            "mysql://u:p@db/orders?ssl-mode=disabled",
            "mysql://u:p@db/orders?socket=local",
            "mysql://u:p@db/orders?timezone=anything",
            "mysql://u:p@db/orders#fragment",
            "mysql://u:p@db/MySQL",
            "mysql://u:p@db/PERFORMANCE_SCHEMA",
            "mysql://u:p@db/information_schema",
            "mysql://u:p@db/sys",
            "mysql://u:p@db/shop%00",
        ] {
            assert!(settings(url, None).is_err());
        }
        let url = "mysql://u:secret%40encoded@db.example.invalid:3307/Test%20DB";
        let opts = settings(url, None).unwrap();
        assert!(matches!(opts.get_ssl_mode(), MySqlSslMode::VerifyIdentity));
        assert_eq!(opts.get_database(), Some("Test DB"));
        assert_eq!(opts.get_port(), 3307);
        assert!(!cli(url).err().unwrap().contains("secret"));
        assert!(
            !settings(&format!("{url}?p=x"), None)
                .err()
                .unwrap()
                .contains("secret")
        );
    }

    #[test]
    fn only_a_loopback_address_gets_the_local_tls_policy() {
        for host in ["localhost", "127.0.0.1", "[::1]"] {
            let url = format!("mysql://u:p@{host}/db");
            let local = settings(&url, None).unwrap();
            assert!(local.get_host().parse::<IpAddr>().unwrap().is_loopback());
            assert!(matches!(local.get_ssl_mode(), MySqlSslMode::Preferred));
            let verified = settings(&url, Some(Path::new("trusted.pem"))).unwrap();
            assert!(matches!(
                verified.get_ssl_mode(),
                MySqlSslMode::VerifyIdentity
            ));
        }
        for host in [
            "localhost.example.invalid",
            "127.0.0.1.example.invalid",
            "10.0.0.1",
        ] {
            let opts = settings(&format!("mysql://u:p@{host}/db"), None).unwrap();
            assert!(matches!(opts.get_ssl_mode(), MySqlSslMode::VerifyIdentity));
        }
    }

    #[test]
    fn quotes_each_identifier_and_blocks_unsafe_input() {
        assert_eq!(
            maintenance_sql("test`db", "März 2", Operation::Analyze).unwrap(),
            "ANALYZE TABLE `test``db`.`März 2`"
        );
        assert_eq!(
            maintenance_sql("demo", "order", Operation::Optimize).unwrap(),
            "OPTIMIZE TABLE `demo`.`order`"
        );
        for bad in [
            "",
            "a.b",
            "*",
            "a,b",
            "x; SELECT 1",
            "x\nz",
            "abc\x1b[2J",
            "foo\u{202e}bar",
            " foo",
            "--apply",
        ] {
            assert!(maintenance_sql("demo", bad, Operation::Analyze).is_err());
        }
        assert!(identifier(&"x".repeat(65)).is_err());
        let row: Metadata = (
            "orders".into(),
            Some("MEMORY".into()),
            None,
            None,
            None,
            None,
            "0".into(),
        );
        assert!(report("demo", &row, Some(Operation::Optimize)).is_err());
    }

    #[test]
    fn mysql_maintenance_requires_an_explicit_good_status() {
        assert!(outcome([("note", "recreate + analyze"), ("status", "OK")]).is_ok());
        assert!(outcome([("status", "Table is already up to date")]).is_ok());
        assert!(outcome([]).is_err());
        assert!(outcome([("note", "nothing else")]).is_err());
        assert!(outcome([("status", "Operation failed")]).is_err());
        assert!(outcome([("warning", "problem"), ("status", "OK")]).is_err());
        let error = outcome([("status", "OK"), ("error", "private server text")]).unwrap_err();
        assert!(!error.contains("private"));
    }

    #[tokio::test]
    async fn local_mock_rejects_handshake_without_leaking_server_text_or_retrying() {
        use tokio::{io::AsyncWriteExt, net::TcpListener};
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = server.local_addr().unwrap().port();
        let send = async {
            let (mut client, _) = server.accept().await.unwrap();
            let msg = b"\xff\x15\x04#28000private server text";
            client.write_all(&[msg.len() as u8, 0, 0, 0]).await.unwrap();
            client.write_all(msg).await.unwrap();
        };
        let url = format!("mysql://demo:test-secret@127.0.0.1:{port}/sandbox");
        let ((), result) = tokio::join!(send, run(Options::default(), &url));
        let err = result.unwrap_err();
        assert!(!err.contains("private") && !err.contains("test-secret"));
        assert!(
            timeout(Duration::from_millis(25), server.accept())
                .await
                .is_err()
        );
    }
}
