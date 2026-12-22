# OxiginBridge

**The default is a read-only MySQL report.** Running OxiginBridge without a subcommand checks the selected database and client encoding, then reads table and index metadata from `INFORMATION_SCHEMA`. This report reads no application rows and schedules no background jobs.

## Import a reviewed snapshot

The `preview` and `migrate` subcommands use separate read-only source settings. They never run MySQL maintenance operations. See the [migration guide](MIGRATION.md) for type mappings, restrictions and verification.

| Source argument | Process environment variable |
|---|---|
| `mysql` | `OXIGIN_MIGRATE_MYSQL_URL` |
| `postgres` | `OXIGIN_MIGRATE_POSTGRES_URL` |
| `bundle` | `OXIGIN_IMPORT_BUNDLE` pointing to an OxiginDB JSONL bundle |

Use a private working directory and an account restricted to reading the intended source. Include a user, password, host, port and database in live source URLs. Omit options and fragments. The maintenance setting `OXIGIN_MYSQL_URL` does not select an import source. An [optional SQLite exporter](tools/README.md) creates bundles from a restricted set of offline databases.

Remote imports require verified TLS using system trust. Local imports over literal loopback or `localhost` use plaintext. For PostgreSQL use a process without inherited `PGOPTIONS`, `PGSSLCERT`, `PGSSLKEY` or `PGSSLROOTCERT`. The bridge rejects those settings.

In PowerShell 7, preview the proposed schema and save a new UTF-8 plan. Change the source argument and variable together for a different source.

~~~powershell
$env:OXIGIN_MIGRATE_MYSQL_URL = Read-Host 'Read-only MySQL URL' -MaskInput
.\OxiginBridge.exe preview mysql --json --out reviewed-plan.json
if ($LASTEXITCODE -ne 0) { throw 'Preview failed' }
Get-Content -Raw -Encoding utf8 reviewed-plan.json | ConvertFrom-Json | ConvertTo-Json -Depth 20
~~~

Review the tables, column types, nullability, keys, indexes and warnings. Confirm the configured source again before starting the copy. A plan describes the source kind and schema. It contains neither connection details nor row data. Row values can change between preview and import.

~~~powershell
.\OxiginBridge.exe migrate mysql --plan reviewed-plan.json --out fresh.oxdb --json
if ($LASTEXITCODE -ne 0) { throw 'Import failed. Check the error before retrying.' }
.\oxigindb.exe info fresh.oxdb
Remove-Item Env:OXIGIN_MIGRATE_MYSQL_URL
~~~

The import checks the current schema and warnings against the saved plan. A mismatch requires a new preview and review. It builds and verifies a new Paged database. Existing output paths are never replaced. Protect plan and database files and remove the source variable from the shell when finished, including after a failure.

### Automation

- `preview SOURCE [--out NEW_PLAN.json] [--json]` prints a plan with `source`, `tables` and `warnings`. The optional file contains the same plan. Prefer `--out` over shell redirection to preserve UTF-8 and avoid overwriting a file.
- `migrate SOURCE --plan REVIEWED_PLAN.json --out NEW.oxdb [--json]` requires the full plan. It reports counts for `tables`, `rows` and secondary `indexes`.
- With `--json`, success writes one compact JSON object to stdout. On failure check exit code 1 and read the `error` field of the JSON object on stderr. Check whether an output was published before retrying a failed command.

## Connect and inspect MySQL for maintenance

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
