//! One source connection and one read-only transaction per preview or copy.
//! Never propagate driver diagnostics: they can include credentials, source
//! values or filesystem paths. All row values stay on the data path.
#[path = "connector/catalog.rs"]
mod catalog;
#[path = "connector/dialect.rs"]
mod dialect;
#[cfg(test)]
#[path = "connector/tests.rs"]
mod tests;

use super::{
    MAX_BATCH as MAX_ROWS, MAX_BYTES as MAX_BATCH, MAX_ITEMS, Plan, Sink, Source, TablePlan,
    identifier,
};
use crate::{Column, DataType, Row, Value};
use futures_util::TryStreamExt;
use sqlx::{
    AssertSqlSafe, ConnectOptions, Row as _,
    mysql::{MySqlConnectOptions, MySqlConnection, MySqlSslMode},
    postgres::{PgConnectOptions, PgConnection, PgSslMode},
};
use std::{env, time::Duration};
use tokio::time::timeout;

type Result<T> = std::result::Result<T, String>;
type Cells<'a> = &'a [Option<&'a str>];
const URL_ERROR: &str = "Use a source URL with user, password, host and database. Percent-encode credentials. Omit query parameters and fragments.";
const WAIT: Duration = Duration::from_secs(60);

pub(super) fn snapshot(source: Source, sink: &mut dyn Sink) -> Result<()> {
    let variable = match source {
        Source::MySql => "OXIGIN_MIGRATE_MYSQL_URL",
        Source::Postgres => "OXIGIN_MIGRATE_POSTGRES_URL",
        Source::Bundle => return Err("Use the bundle reader for local migrations.".into()),
    };
    let url = env::var(variable)
        .map_err(|_| format!("Set {variable} in the server process environment."))?;
    // A scoped worker allows both synchronous callers and callers already
    // inside Tokio. The borrowed sink cannot outlive this snapshot.
    let run = || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| "Cannot start the migration runtime.")?
            .block_on(transfer(source, &url, sink))
    };
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .spawn_scoped(scope, run)
            .map_err(|_| "Cannot start the source worker.")?
            .join()
            .map_err(|_| "Source worker stopped unexpectedly.")?
    })
}

enum Settings {
    MySql(MySqlConnectOptions),
    Postgres(PgConnectOptions),
}

fn settings(source: Source, url: &str) -> Result<Settings> {
    let address = match source {
        Source::MySql => url.strip_prefix("mysql://"),
        Source::Postgres => url
            .strip_prefix("postgres://")
            .or_else(|| url.strip_prefix("postgresql://")),
        Source::Bundle => None,
    }
    .ok_or(URL_ERROR)?;
    let (authority, database) = address.split_once('/').ok_or(URL_ERROR)?;
    let (login, endpoint) = authority.rsplit_once('@').ok_or(URL_ERROR)?;
    let (user, password) = login.split_once(':').ok_or(URL_ERROR)?;
    // Explicit login and password prevent SQLx from falling back to pgpass or
    // inherited credentials. Encoded socket names must not bypass TLS.
    if user.is_empty()
        || password.is_empty()
        || login.contains('@')
        || endpoint.is_empty()
        || endpoint.starts_with(':')
        || endpoint.ends_with(':')
        || endpoint.contains('%')
        || database.is_empty()
        || database.contains('/')
        || matches!(
            database.to_ascii_lowercase().replace("%2e", ".").as_str(),
            "." | ".."
        )
        || url.contains(['?', '#', '\\'])
        || url.contains("%00")
        || url.chars().any(|c| c.is_control() || c.is_whitespace())
        || url.as_bytes().iter().enumerate().any(|(i, b)| {
            *b == b'%'
                && !url
                    .as_bytes()
                    .get(i + 1..i + 3)
                    .is_some_and(|p| p.iter().all(u8::is_ascii_hexdigit))
        })
    {
        return Err(URL_ERROR.into());
    }
    let host_port = |raw: &str, default: u16| -> Result<(String, u16, bool)> {
        let host = raw.trim_start_matches('[').trim_end_matches(']');
        let host = if host.eq_ignore_ascii_case("localhost") {
            "127.0.0.1"
        } else {
            host
        };
        let local = matches!(host, "127.0.0.1" | "::1");
        let port = if endpoint.ends_with(']') || !endpoint.contains(':') {
            default
        } else {
            endpoint
                .rsplit_once(':')
                .ok_or(URL_ERROR)?
                .1
                .parse::<u16>()
                .map_err(|_| URL_ERROR)?
        };
        if host.is_empty() || port == 0 {
            return Err(URL_ERROR.into());
        }
        Ok((host.to_owned(), port, local))
    };
    match source {
        Source::MySql => {
            let opts = url.parse::<MySqlConnectOptions>().map_err(|_| URL_ERROR)?;
            let selected = opts.get_database().ok_or(URL_ERROR)?;
            if matches!(
                selected.to_ascii_lowercase().as_str(),
                "mysql" | "information_schema" | "performance_schema" | "sys"
            ) {
                return Err(
                    "Select an application database instead of a MySQL system schema.".into(),
                );
            }
            let (host, port, local) = host_port(opts.get_host(), 3306)?;
            Ok(Settings::MySql(
                opts.host(&host)
                    .port(port)
                    .ssl_mode(if local {
                        MySqlSslMode::Disabled
                    } else {
                        MySqlSslMode::VerifyIdentity
                    })
                    .charset("utf8mb4")
                    .set_names(true)
                    .timezone(Some("+00:00".to_owned()))
                    .pipes_as_concat(false)
                    .no_engine_substitution(false)
                    .disable_statement_logging(),
            ))
        }
        Source::Postgres => {
            if ["PGOPTIONS", "PGSSLCERT", "PGSSLKEY", "PGSSLROOTCERT"]
                .iter()
                .any(|k| env::var_os(k).is_some())
            {
                return Err("Remove PGOPTIONS, PGSSLCERT, PGSSLKEY and PGSSLROOTCERT from the migration process environment. Remote TLS uses system trust.".into());
            }
            let opts = url.parse::<PgConnectOptions>().map_err(|_| URL_ERROR)?;
            if opts.get_socket().is_some() || opts.get_database().is_none() {
                return Err(URL_ERROR.into());
            }
            let (host, port, local) = host_port(opts.get_host(), 5432)?;
            Ok(Settings::Postgres(
                opts.host(&host)
                    .port(port)
                    .ssl_mode(if local {
                        PgSslMode::Disable
                    } else {
                        PgSslMode::VerifyFull
                    })
                    .application_name("OxiginDB migration")
                    .extra_float_digits(3)
                    .disable_statement_logging(),
            ))
        }
        Source::Bundle => Err(URL_ERROR.into()),
    }
}

enum Connection {
    MySql(MySqlConnection),
    Postgres(PgConnection),
}

impl Settings {
    async fn connect(&self) -> Result<Connection> {
        let connection = timeout(Duration::from_secs(10), async {
            match self {
                Self::MySql(opts) => opts.connect().await.map(Connection::MySql),
                Self::Postgres(opts) => opts.connect().await.map(Connection::Postgres),
            }
        })
        .await
        .map_err(|_| "Source connection timed out after 10 seconds.")?;
        connection.map_err(|error| match error {
            sqlx::Error::Tls(_) => {
                "Source TLS verification failed. Check host name, certificate and system trust."
                    .into()
            }
            _ => "Cannot connect to the source. Check the URL, credentials, permissions and TLS."
                .into(),
        })
    }

    fn database(&self) -> Result<&str> {
        match self {
            Self::MySql(opts) => opts.get_database(),
            Self::Postgres(opts) => opts.get_database(),
        }
        .ok_or_else(|| URL_ERROR.into())
    }
}

impl Connection {
    // SQLx raw_sql uses text protocol in both drivers. All statements are
    // constants or generated from fully quoted, validated catalog identifiers.
    // Decode wire text directly so decimal values never pass through f64.
    async fn stream(
        &mut self,
        sql: &str,
        stage: &str,
        mut visit: impl FnMut(Cells<'_>) -> Result<()>,
    ) -> Result<()> {
        macro_rules! read {
            ($conn:expr) => {{
                let mut stream = sqlx::raw_sql(AssertSqlSafe(sql.to_owned())).fetch($conn);
                while let Some(row) = timeout(WAIT, stream.try_next()).await
                    .map_err(|_| format!("{stage} timed out waiting for the source."))?
                    .map_err(|_| format!("{stage} failed. Check read permissions, source version and schema stability."))?
                {
                    if row.len() > MAX_ITEMS {
                        return Err("Source row exceeds 4096 columns.".into());
                    }
                    let mut cells = Vec::with_capacity(row.len());
                    for i in 0..row.len(){
                        let cell = row.try_get_unchecked::<Option<&str>, _>(i)
                            .map_err(|_| format!("{stage} returned invalid UTF-8 data."))?;
                        cells.push(cell);
                    }
                    visit(&cells)?;
                }
            }}
        }
        match self {
            Self::MySql(c) => read!(c),
            Self::Postgres(c) => read!(c),
        }
        Ok(())
    }

    async fn command(&mut self, sql: &str, stage: &str) -> Result<()> {
        self.stream(sql, stage, |_| {
            Err(format!("{stage} returned unexpected data."))
        })
        .await
    }

    async fn one(&mut self, sql: &str, stage: &str) -> Result<Vec<String>> {
        let mut result = None;
        self.stream(sql, stage, |cells| {
            if result.is_some() {
                return Err(format!("{stage} returned multiple rows."));
            }
            result = Some(
                cells
                    .iter()
                    .map(|s| {
                        s.map(str::to_owned)
                            .ok_or_else(|| format!("{stage} returned NULL."))
                    })
                    .collect::<Result<Vec<_>>>()?,
            );
            Ok(())
        })
        .await?;
        result.ok_or_else(|| format!("{stage} returned no data."))
    }
}

async fn transfer(source: Source, url: &str, sink: &mut dyn Sink) -> Result<()> {
    let config = settings(source, url)?;
    let mut conn = config.connect().await?;
    let queries = dialect::queries(source)?;
    for sql in queries.begin {
        conn.command(sql, "Starting the read-only snapshot").await?;
    }
    let check = conn.one(queries.verify, "Snapshot verification").await?;
    dialect::verify(source, &check, config.database()?)?;
    let mut catalog = catalog::Catalog::new(source);
    conn.stream(queries.tables, "Reading source tables", |row| {
        catalog.table(row)
    })
    .await?;
    // Open tables before describing them. This also checks table-level access
    // in the absence of a full view of MySQL's privilege-filtered catalog.
    for table in catalog.names() {
        let sql = format!("SELECT * FROM {} LIMIT 0", dialect::table(source, table)?);
        conn.command(&sql, &format!("Opening table '{table}'"))
            .await?;
    }
    conn.stream(queries.columns, "Reading source columns", |row| {
        catalog.column(row)
    })
    .await?;
    conn.stream(queries.indexes, "Reading source indexes", |row| {
        catalog.index(row)
    })
    .await?;
    let (plan, scans) = catalog.finish()?;
    if sink.plan(plan)? {
        for scan in scans {
            let mut rows = Vec::new();
            let mut bytes = 0;
            let mut count = 0u64;
            conn.stream(
                &scan.sql,
                &format!("Reading table '{}'", scan.table),
                |cells| {
                    let (row, size) = scan.decode(cells)?;
                    if rows.len() == MAX_ROWS || bytes + size > MAX_BATCH {
                        sink.rows(&scan.table, std::mem::take(&mut rows))?;
                        bytes = 0;
                    }
                    rows.push(row);
                    bytes += size;
                    count += 1;
                    Ok(())
                },
            )
            .await?;
            if !rows.is_empty() {
                sink.rows(&scan.table, rows)?;
            }
            let sql = format!(
                "SELECT COUNT(*) FROM {}",
                dialect::table(source, &scan.table)?
            );
            let check = conn.one(&sql, "Verifying source row count").await?;
            if check.len() != 1 || check[0].parse::<u64>() != Ok(count) {
                return Err(format!(
                    "Source row count mismatch in '{}'. Retry without concurrent schema changes.",
                    scan.table
                ));
            }
        }
    }
    // Early errors drop this non-pooled connection and its read-only transaction.
    conn.command("ROLLBACK", "Closing the read-only snapshot")
        .await
}
