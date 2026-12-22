# OxiginDB console

Open PowerShell in the folder containing `oxigindb.exe`. Use `--version` or `-V` to check the release. The interactive console and local server also display the release at startup.

## Create your first database

The `create` command creates an empty Classic database and exits. For a database with a configurable disk page cache, use [`create-paged`](#paged-storage). Both commands refuse to overwrite an existing file, even an empty one.

```powershell
.\oxigindb.exe --version
.\oxigindb.exe create cinema.oxdb
.\oxigindb.exe --db cinema.oxdb
```

To experiment without saving anything, start an in-memory database instead. Its contents disappear when you quit.

```powershell
.\oxigindb.exe --memory
```

Paste the following SQL into the console. A semicolon ends each entry. After `BEGIN;`, the console waits for `COMMIT;` or `ROLLBACK;` before sending the whole transaction.

```sql
BEGIN;
CREATE TABLE movies (id INTEGER PRIMARY KEY, title TEXT NOT NULL, year INTEGER);
INSERT INTO movies VALUES (1, 'Northern Lights', 2025), (2, 'North Sea', 2026);
COMMIT;

SELECT title, year FROM movies ORDER BY year DESC;
EXPLAIN SELECT * FROM movies WHERE id = 1;
```

### Console commands

Type these commands at the interactive prompt without a semicolon.

| Command | Effect |
|---|---|
| `.version` | Show the console release. |
| `.tables` | List the tables in the current database. |
| `.create "my shop.oxdb"` | Create a Classic database and switch to it. |
| `.create-paged "my catalog.oxdb"` | Create a Paged database with a 16 MiB page cache and switch to it. |
| `.open cinema.oxdb` | Switch to an existing Classic or Paged database. A missing file stays missing. |
| `.info` or `.status` | Show the active storage type, cache size where applicable, table count and total rows. |
| `.reset` | Discard pending input. |
| `.help` | Display command help. |
| `.exit` | Close the console. |

Storage and file commands work in a local console with no pending SQL. If a switch fails, the current database stays open. If an in-memory database contains any tables, use a separate console for the new file to keep your in-memory work.

## Working with files

Set the database path with `--db`. OxiginDB recognizes the format of an existing file. A missing file is created in Classic format unless you specify a page cache override, which requires an existing Paged file. The default is `oxigin.oxdb` in the working directory. Close the example database in the interactive console, Studio or Web before running the following commands.

```powershell
.\oxigindb.exe --db cinema.oxdb --sql "CREATE TABLE IF NOT EXISTS movies (id INTEGER PRIMARY KEY, title TEXT NOT NULL, year INTEGER)"
.\oxigindb.exe --db cinema.oxdb --sql "SHOW TABLES" --json
"DESCRIBE movies" | .\oxigindb.exe --db cinema.oxdb
```

Use `--file script.sql` to run a UTF-8 script. Without `--sql` or `--file`, the console reads piped input until EOF. Each script, pipe or single `--sql` invocation runs as one transaction. If a SQL statement fails, OxiginDB rolls back the entire batch. The console displays the last result.

Table output truncates fields over 64 characters. Use `--json` to write the complete result as one JSON line to standard output. Scripts and piped queries run without startup banners. Errors go to standard error. A failed non-interactive invocation exits with code 1.

For automation, `create shop.oxdb --json` returns the new path in `created` and the release in `release`. Use `--version --json` to read `product` and `release` without opening a database.

## Check a database and make an encrypted backup

Close the database in other applications first. Use `verify` to check a closed Classic or Paged file without running recovery. Choose new names for the archive and restored database.

```powershell
.\oxigindb.exe verify cinema.oxdb
.\oxigindb.exe backup cinema.oxdb cinema-01.oxbak
.\oxigindb.exe verify-backup cinema-01.oxbak
.\oxigindb.exe restore cinema-01.oxbak restored.oxdb
.\oxigindb.exe info restored.oxdb
```

Enter the passphrase at the hidden prompt. For automation, supply `OXIGIN_BACKUP_PASSPHRASE` from a secret manager. The two check commands support `--json` and return `verified` with the file name. Backup and restore return `created`. A restored database is **unencrypted**. Read [Encrypted backups](docs/EncryptedBackups.md) for staging space, passphrase handling and restore checks.

Opening a Classic database normally can recover an incomplete final transaction. The interactive console reports where it saved the incomplete tail. If you suspect damage, preserve the original file and check it with `verify` before opening it.

## Paged storage

Classic rebuilds its in-memory tables from a transaction log on open. Paged stores data in disk pages and lets you choose a cache size. The page cache budget covers cached pages only. Queries, results and other process allocations can consume additional memory.

Create a separate file with a 32 MiB cache, then check its storage configuration.

```powershell
.\oxigindb.exe create-paged catalog.oxdb 32
.\oxigindb.exe info catalog.oxdb
.\oxigindb.exe --db catalog.oxdb --sql "SHOW TABLES"
```

Cache sizes are whole numbers from 1 to 1024 MiB. Creation and migration save the supplied cache size as the default. Omit it for 16 MiB. Use `--cache-mib` to override the saved value for one open handle. The following commands report 8 MiB, then 32 MiB.

```powershell
.\oxigindb.exe info catalog.oxdb --cache-mib 8
.\oxigindb.exe status catalog.oxdb --json
```

`info FILE` and `status FILE` open an existing database and exit. They do not create missing files. JSON output includes `release`, `path`, `storage`, `file_bytes`, `cache_bytes`, `tables` and `rows`. Counts cover the full schema, including internal tables. Classic reports `null` for `cache_bytes`.

For a local query, use `--db catalog.oxdb --cache-mib 8 --sql "SHOW TABLES"`. For a shared console server, start `serve --db catalog.oxdb --cache-mib 64`. Set the cache on the server. Individual `connect` clients cannot change it.

### Copy Classic data to Paged

Back up the Classic database and close its active clients. Choose a new destination with room for a second copy. Migration opens the source normally, including recovery if needed, and copies its current data into a separate Paged database. The source remains available. The files are independent after the copy.

```powershell
.\oxigindb.exe info cinema.oxdb
.\oxigindb.exe migrate-paged cinema.oxdb cinema-paged.oxdb 32 --json
.\oxigindb.exe info cinema-paged.oxdb
.\oxigindb.exe --db cinema-paged.oxdb --sql "SELECT title, year FROM movies ORDER BY year DESC"
```

Check the destination before switching applications to the new path. Migration rejects an existing destination, a missing source or a source already in Paged format. With `--json`, creation and migration return `created`, `storage`, `cache_bytes` and `release`. Migration also returns `source`.

## Additional commands

Use [OxiginWeb](API.md) to host the keyed REST API, [OxiginMCP](MCP.md) for coding agents and [OxiginBridge](MYSQL.md) to inspect an existing MySQL database. The console token below is specific to its TCP server.

## Local server for multiple clients

Start with read-only access. This PowerShell example assigns a fresh token without displaying it and starts the server in a separate window. The server inherits the read token at launch.

```powershell
$env:OXIGIN_TCP_READ_TOKEN = .\oxigindb.exe --generate-token
Remove-Item Env:OXIGIN_TCP_WRITE_TOKEN -ErrorAction SilentlyContinue
Start-Process -FilePath .\oxigindb.exe -ArgumentList 'serve','--db','cinema.oxdb','--port','7432'
$env:OXIGIN_TOKEN = $env:OXIGIN_TCP_READ_TOKEN
Remove-Item Env:OXIGIN_TCP_READ_TOKEN
```

Wait for the server to display its listening address. Run the client in your original window.

```powershell
.\oxigindb.exe connect --port 7432 --sql "SHOW TABLES" --json
.\oxigindb.exe connect --port 7432
```

To allow writes, replace the second line of the startup example with `$env:OXIGIN_TCP_WRITE_TOKEN = .\oxigindb.exe --generate-token`. Give the write token only to clients that need it through their `OXIGIN_TOKEN` environment variable. A batch that includes any writes requires the write token. The read token is always required on the server.

Both tokens must be independent 64-character hexadecimal strings. The server rejects repeated halves and tokens identical apart from case. Clients must use the exact token. `--generate-token` emits a secret on standard output, including in its `--json` form. Keep it out of logs. Server startup never displays these credentials.

Press Ctrl+C in the server window to stop it. To rotate credentials, restart with newly generated tokens. Clear the client variable with `Remove-Item Env:OXIGIN_TOKEN` and any write token with `Remove-Item Env:OXIGIN_TCP_WRITE_TOKEN`.

The server listens on `127.0.0.1` only. Its local protocol sends tokens and data in cleartext and has no TLS or server identity verification. Use it only on a trusted machine, avoid port forwarding and check the server address before connecting.

## Client protocol

Send one UTF-8 JSON line ending in LF per TCP connection. Encode a line break **inside the SQL string** as `\n`. Replace the placeholder with the selected read or write token.

```json
{"token":"<session token>","sql":"SHOW TABLES"}
```

The server returns one line and closes the connection. An empty database produces this response.

```json
{"columns":["table_name","rows","columns","indexes"],"rows":[],"affected":0,"plan":"SHOW TABLES"}
```

Each entry in `rows` is an array in column order. SQL values become JSON numbers, strings, booleans or `null`. If the last statement changed data, `affected` gives the number of records it changed. Errors produce an object with an `error` string.

| Limit | Value |
|---|---|
| Concurrent connections | 16 |
| Concurrent SQL workers | 4 |
| Request including LF | 4 MiB |
| SQL per request | 128 KiB and at most 128 statements |
| Result | 10,000 rows and 512 columns |
| Response including LF | 16 MiB |
| Server request including authentication | 10 seconds total |
| Server response write | 10 seconds total |
| Client connection and request write | 10 seconds each |
| Client response read | 60 seconds total |

Transfer deadlines do not cancel SQL execution. Use `LIMIT` to keep large results manageable. If the connection drops, a timeout occurs or a response exceeds a result limit, changes may already be committed. Check the data before retrying.
