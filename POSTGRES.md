# OxiginPG

Use an existing Classic or Paged OxiginDB database through the PostgreSQL 3.0 wire protocol. Send simple queries or prepare a single-table `SELECT` with typed parameters. OxiginPG opens the file with `Database::open_existing` and runs the SQL through OxiginDB's own parser and storage engine. No PostgreSQL installation is needed on the server.

**Use only on a trusted machine.** The server binds to `127.0.0.1` and declines TLS and GSS encryption. The password, SQL and data cross the loopback connection in cleartext. Never forward the port, reuse a real PostgreSQL password or put a password in an argument, URL or checked-in file. A process impersonating the server could collect the password. Verify the server started before connecting. See PostgreSQL's [password authentication documentation](https://www.postgresql.org/docs/current/auth-password.html).

## Run a local example

Build from the project directory with `cargo build --release --locked --no-default-features --features pg --bin OxiginPG --bin oxigindb`. The binaries go in `target/release` with Cargo's default target directory. You can also use the packaged executables.

From the folder containing the executables, run the following in PowerShell. Use a new file name and stop if creation fails. Keep other OxiginDB processes, including Studio and Web, closed on this file while the server owns it.

```powershell
.\oxigindb.exe create pg-demo.oxdb
if ($LASTEXITCODE -ne 0) { throw 'Choose a new file name.' }
.\oxigindb.exe --db pg-demo.oxdb --sql "CREATE TABLE notes (id INTEGER PRIMARY KEY, title TEXT)"
.\oxigindb.exe --db pg-demo.oxdb --sql "INSERT INTO notes VALUES (1, 'Hello')"
$env:OXIGIN_PG_VIEWER_PASSWORD = .\OxiginPG.exe --generate-password
$env:OXIGIN_PG_WRITER_PASSWORD = $null
$server = Start-Process .\OxiginPG.exe -ArgumentList '--db','pg-demo.oxdb' -PassThru -WindowStyle Hidden
if ($server.WaitForExit(1000)) { throw 'Server exited. Check the file, credentials and port.' }
```

Each invocation of `--generate-password` generates 32 random bytes from the operating system and prints 64 hex characters. The example captures them in the current shell. The server rejects passwords with two identical halves, but cannot verify that a supplied password was randomly generated. Only start trusted child processes while the password is in the environment.

| Connection setting | Value |
|---|---|
| Host | `127.0.0.1` |
| Port | `7434` by default. Override with `--port NUMBER`. Port `0` chooses an available port and prints it at startup. |
| Database | `oxigindb` regardless of the file name |
| User | `viewer` or `writer` |
| Encoding | UTF8 |
| Transport | Simple queries in text format or prepared SELECTs in text or binary format. TLS disabled. |

The required `OXIGIN_PG_VIEWER_PASSWORD` enables `viewer` for `SELECT`, `EXPLAIN SELECT`, `SHOW TABLES` and `DESCRIBE`. Leave `OXIGIN_PG_WRITER_PASSWORD` unset for a read-only endpoint. To enable `writer`, generate a separate password before startup. A writer can read, insert, update, delete, create and drop tables and indexes. Both roles cover the entire database, including internal tables. Use a separate database if the client should see only a subset of the data.

Remove the writer password from the client shell after launching the server if the client only needs to read. Do not reuse the console service's TCP tokens. The startup banner identifies the enabled roles without printing credentials. To rotate passwords, stop the server, generate new values and restart. An empty writer password or a password matching the viewer password even after changing letter case prevents startup.

## Try a client

For a client with `psql` installed, use the same shell and send a single query. Some clients issue PostgreSQL-specific catalog queries automatically. Choose a client with explicit simple-query support if those commands fail.

```powershell
$env:PGPASSWORD = $env:OXIGIN_PG_VIEWER_PASSWORD
try {
    psql -X "host=127.0.0.1 port=7434 user=viewer dbname=oxigindb sslmode=disable client_encoding=UTF8" -c "SELECT id, title FROM notes ORDER BY id"
} finally {
    $env:PGPASSWORD = $null
}
```

For a reproducible Rust driver check, create a separate binary crate with `cargo new pg-check` before generating passwords. Add these entries under its `[dependencies]` and build once to install dependencies.

```toml
sqlx = { version = "0.9", default-features = false, features = ["postgres", "runtime-tokio"] }
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }
```

Put this in `pg-check/src/main.rs`. With the example server running, use `cargo run --offline --manifest-path pg-check/Cargo.toml` in the same shell. The program binds an integer and a string, checks the typed result, verifies the read-only error and reuses the connection.

```rust
use sqlx::{Connection, Row, postgres::{PgConnection, PgConnectOptions, PgSslMode}};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let options = PgConnectOptions::new()
        .host("127.0.0.1").port(7434).database("oxigindb").statement_cache_capacity(16)
        .username("viewer").password(&std::env::var("OXIGIN_PG_VIEWER_PASSWORD")?)
        .ssl_mode(PgSslMode::Disable);
    let mut db = PgConnection::connect_with(&options).await?;
    let row = sqlx::query("SELECT id, title FROM notes WHERE id = $1 AND title = $2")
        .bind(1_i64).bind("Hello")
        .fetch_one(&mut db).await?;
    assert_eq!(row.try_get::<i64, _>("id")?, 1);
    assert_eq!(row.try_get::<String, _>("title")?, "Hello");
    let denied = sqlx::raw_sql("DELETE FROM notes WHERE id = -1")
        .execute(&mut db).await.unwrap_err();
    assert_eq!(denied.as_database_error().unwrap().code().as_deref(), Some("42501"));
    let tables = sqlx::raw_sql("SHOW TABLES").fetch_all(&mut db).await?;
    assert_eq!(tables.len(), 1);
    db.close().await?;
    Ok(())
}
```

Use `sqlx::query` with `.bind()` for parameterized reads. Keep `sqlx::raw_sql` statements constant. Never interpolate untrusted values. For parameterized mutations, use the native Rust library's prepared statements.

After closing the client and completing all writes, stop the example process and remove the temporary environment variables.

```powershell
if (!$server.HasExited) { Stop-Process -InputObject $server }
$env:OXIGIN_PG_VIEWER_PASSWORD = $null
$env:OXIGIN_PG_WRITER_PASSWORD = $null
```

## Prepared SELECTs

The extended protocol implements Parse, Bind, Describe, Execute, Close, Flush and Sync. Named statements can be reused on the same connection. A portal holds one binding. Execute with a positive row count can suspend and resume that result before Sync. Sync closes all portals, retains named statements and recovers after errors. Closing a statement also closes its portals.

Use contiguous placeholders starting with `$1` in predicate value positions. References may repeat and appear out of order. Values are decoded into OxiginDB types and bound with `Database::prepare`. Literal strings, comments and quoted identifiers remain unchanged. Bind NULL through the driver. Supply a type when it cannot be inferred from a comparison. The following types support both text and binary encoding.

| OxiginDB type | Accepted PostgreSQL input | Result and default inferred input |
|---|---|---|
| INTEGER | smallint, integer, bigint | bigint |
| REAL | real, double precision | double precision |
| BOOLEAN | boolean | boolean |
| TEXT | text, varchar | text |

Use one source table. Aliases, wildcards, aggregates, filters and constant limits follow the native SQL dialect. Bind variables in projections, casts, joins and prepared mutations are unavailable. Use the simple protocol for joins and constant writes. Prepared writes are rejected for both roles. Each execution is an independent read. Multiple commands before Sync do not share a snapshot. Reprepare after changing the schema.

Each connection allows 32 prepared statements, eight active portals and 4 MiB of suspended results. Names can use up to 128 bytes. Each Parse allows 32 KiB of SQL, 128 parameter references and 64 KiB of result metadata. Bind messages have the same size ceiling as simple query messages. Repeated text parameters can occupy up to 1 MiB after expansion. A cache capacity of 16 leaves space to prepare new statements before evicting older ones.

## Compatibility and bounds

- Each simple query accepts one native statement. Each successful write commits individually. Multiple statements and transaction control return `0A000` before execution. If the connection drops during a write, verify the result before retrying.
- PostgreSQL catalogs, PostgreSQL-specific SQL, session settings, COPY, cancellation, replication and notifications are unavailable. Drivers that require these features or a PostgreSQL version string may reject the connection.
- Simple query results use text encoding with type IDs for bigint, double precision, boolean and text. Empty, entirely null or mixed-type simple results use text metadata. Prepared SELECTs derive metadata from the table schema, including for empty results. SQL NULL stays distinct from a string. Zero bytes in text are rejected.
- There are 16 connection slots and four concurrent SQL workers. The 10-second authentication deadline starts when the server accepts the connection and includes encryption probes, startup and password exchange. At most one SSL and one GSS probe are allowed. Each startup parameter can appear once. The startup packet limit is 8 KiB.
- Each incoming command has 120 seconds including idle time, and each response write has 15 seconds. Simple query SQL is limited to 128 KiB. The server validates message sizes before reading the body.
- Plan to reconnect within one hour. Each connection allows up to 100,000 incoming messages and 256 MiB of combined request and response traffic after login. These totals include message headers, control frames and messages skipped during error recovery. Before dispatching each command the server requires at least 4 MiB left for a complete response. Reaching a session limit closes the connection with SQLSTATE `54000`. Reconnect and prepare statements again. A statement already running can finish after the hour elapses.
- Results above 10,000 rows, 512 columns or 4 MiB return `54000` without sending partial rows. Page with `ORDER BY`, `LIMIT` and `OFFSET`. These limits protect the wire response. The engine can still use substantial memory for intermediate data, joins, sorting and large values. There is no execution time limit. Grant access only to trusted clients.

Protocol references include the [message flow](https://www.postgresql.org/docs/current/protocol-flow.html) and [message formats](https://www.postgresql.org/docs/current/protocol-message-formats.html).
