# OxiginBridge for MySQL

OxiginBridge inspects one existing MySQL database from the command line. **The default is a read-only report.** It checks the selected database and client encoding, then reads table and index metadata from `INFORMATION_SCHEMA`. It reads no application rows, imports no data into OxiginDB and schedules no background jobs.

## Connect and inspect

Use an account that can see the tables you need. Start with read-only privileges. Supply the connection URL through the process environment variable `OXIGIN_MYSQL_URL` only. Its format is `mysql://user:password@host:3306/database`. Percent-encode reserved characters in credentials, including `@`, `/`, `#` and `?`. Omit query parameters and fragments. The database name is required.

In PowerShell 7, enter the URL at a masked prompt. The example assumes you are in the folder containing the executable.

~~~powershell
$env:OXIGIN_MYSQL_URL = Read-Host 'MySQL connection URL' -MaskInput
.\OxiginBridge.exe
.\OxiginBridge.exe --table orders
.\OxiginBridge.exe --table orders --operation analyze
.\OxiginBridge.exe --table orders --operation optimize
~~~

All four commands are previews. The URL remains in your shell environment until you remove it. Other programs launched from the same shell can inherit it. Avoid putting the URL in command arguments, scripts, screenshots or shell history. Remove it when finished.

~~~powershell
Remove-Item Env:OXIGIN_MYSQL_URL
~~~

For remote connections the client requires TLS and verifies both certificate trust and host identity. Use the certificate's host name in the URL. If needed, add `--ca .\trusted-ca.pem` to **each** command to trust a private CA. With no CA option, literal loopback addresses use preferred TLS and may connect unencrypted. In that case `localhost` is pinned to `127.0.0.1`. Providing `--ca` requires verified TLS even locally.

## Interpret the report

The inventory shows up to 1,000 visible base tables. Use `--table` to select one table by exact name and case. Views and system schemas are excluded. Supported identifiers contain up to 64 letters, digits, internal spaces, underscores, hyphens, dollar signs or backticks. The bridge quotes schema and table names separately.

- Row counts and sizes can be cached or estimated. InnoDB free space can belong to a shared tablespace. The report flags 64 MiB or more of reported free space for review. That threshold is a heuristic. It does not predict recoverable disk space. See the [MySQL TABLES reference](https://dev.mysql.com/doc/refman/8.4/en/information-schema-tables-table.html).
- A missing visible primary key merits a review of uniqueness requirements. The bridge never creates indexes or changes the schema automatically.
- For InnoDB and MyISAM, the report shows quoted maintenance SQL. Check query plans and workload measurements before choosing an operation. Neither operation guarantees a speedup.

## Apply one operation at your own risk

Verify the server, schema and exact table before proceeding. Check a restorable backup, space for a rebuild and the impact on replicas. Choose a maintenance window. MySQL requires `SELECT` and `INSERT` privileges on the target table for these operations.

| Operation | When to consider it | Risks |
|---|---|---|
| [ANALYZE TABLE](https://dev.mysql.com/doc/refman/8.4/en/analyze-table.html) | Optimizer statistics may be stale after significant changes | Locks, resource use and changed query plans |
| [OPTIMIZE TABLE](https://dev.mysql.com/doc/refman/8.4/en/optimize-table.html) | You have confirmed that reorganizing this table is justified | A rebuild may require temporary disk space, block traffic and cause downtime or replication lag |

Both statements can cause [implicit commits](https://dev.mysql.com/doc/refman/8.4/en/implicit-commit.html). There is no rollback command in the bridge. The following example **executes** one statistics refresh on the named MySQL table. It assumes the environment variable is still set.

~~~powershell
.\OxiginBridge.exe --table orders --operation analyze --apply --i-accept-the-risk
~~~

For a separately reviewed rebuild, change `analyze` to `optimize`. Both execution flags, one table and an explicit operation are mandatory. The client never retries a maintenance statement. It checks MySQL's returned status rows and treats a warning, error or missing success status as an unconfirmed outcome.

Connection attempts have a 10-second limit, each metadata query 30 seconds and the maintenance response 10 minutes. **A client timeout does not establish whether the server completed the operation.** Check server-side diagnostics before deciding what to do next. Errors return a nonzero exit code and omit raw server messages and credentials.

## Build and test

~~~powershell
cargo build --release --locked --no-default-features --features mysql --bin OxiginBridge
cargo test --locked --no-default-features --features mysql --bin OxiginBridge
~~~

The [CLI tests](src/bridge/main.rs) and [loopback fixture](src/bridge/fixture.rs) use synthetic data. They exercise dry runs and confirmed operations through SQLx without connecting to a user database. Validate against your MySQL version and TLS setup in a disposable environment before relying on this pre-preview.
