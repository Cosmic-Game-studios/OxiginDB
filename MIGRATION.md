# Import a database into OxiginDB Paged

OxiginBridge copies a read-only snapshot into a **new** local database. Use it for one-time transfers from MySQL, PostgreSQL or a versioned offline bundle. Plan a separate cutover if applications still write to the source. Stop those writes before the final transfer if you need every change through cutover.

## Review and import

1. Configure one source in the environment of the process doing the import. For Web this is the server process. Keep credentials out of commands, plan files and browser requests.
2. Save a preview and review every table, type, primary key, secondary index and warning.
3. Keep the same source configured. Select a new destination in an existing, trusted directory with space for the Paged database, index pages, replication history and a temporary copy of the typed rows.
4. Import with the reviewed plan. Open the new file and check application queries against the source before switching traffic.

For a local bundle on Windows, run these commands from the directory containing OxiginBridge.

```powershell
$env:OXIGIN_IMPORT_BUNDLE = (Resolve-Path .\source.jsonl).Path
.\OxiginBridge.exe preview bundle --out .\review.json
Get-Content -Raw -Encoding utf8 .\review.json
.\OxiginBridge.exe migrate bundle --plan .\review.json --out .\imported.oxdb --json
```

Both output paths must be new. The CLI writes a UTF-8 plan with `--out`. With `--json`, standard output contains a compact JSON plan or a report such as `{"tables":1,"rows":2,"indexes":1}`. The index total counts secondary indexes. A primary key belongs to the table schema.

Replace `bundle` with `mysql` or `postgres` in both commands for a live source. Set the matching variable before launching the program.

| Source | Environment variable | Scope |
| --- | --- | --- |
| `mysql` | `OXIGIN_MIGRATE_MYSQL_URL` | Oracle MySQL 8.0.16 or later, InnoDB tables in the selected database |
| `postgres` | `OXIGIN_MIGRATE_POSTGRES_URL` | PostgreSQL 12 or later, tables in the selected database's `public` schema |
| `bundle` | `OXIGIN_IMPORT_BUNDLE` | One completed, immutable, local UTF-8 JSON Lines file |

Use `mysql://user:password@host:3306/database`, `postgres://user:password@host:5432/database` or `postgresql://user:password@host:5432/database`. Percent-encode credentials. Ports are optional. Omit query parameters and fragments. Remote connections verify TLS certificates and hostnames against system trust. Loopback connections to `localhost`, `127.0.0.1` or `::1` use plaintext. Remove `PGOPTIONS`, `PGSSLCERT`, `PGSSLKEY` and `PGSSLROOTCERT` from the process environment for PostgreSQL.

Give the source account read access to all intended rows and visibility into the complete catalog, including triggers and constraints. Check for objects hidden by permissions. Keep the schema stable throughout both steps. Each live operation opens its own read-only, repeatable-read transaction. The transfer reads each table and checks its streamed row count against `COUNT(*)` in that transaction.

**The plan describes the destination schema and warnings.** It does not bind a server address, a particular database instance or individual row values. Rows may change between preview and import. A change to the source kind, ordered destination schema, index definitions or warnings requires another preview. Verify the configured source identity separately.

## Type and schema mapping

| Source value | OxiginDB representation |
| --- | --- |
| Signed integer types and MySQL unsigned types up to INT | Signed 64-bit INTEGER. MySQL TINYINT(1) stays an integer. |
| MySQL BIGINT UNSIGNED, DECIMAL and PostgreSQL NUMERIC | Server-rendered TEXT to preserve digits |
| Finite FLOAT, DOUBLE, PostgreSQL float4 and float8 | Binary64 REAL. Single-precision inputs are decoded as binary32 before widening. |
| PostgreSQL boolean | BOOLEAN |
| VARCHAR and supported TEXT types | UTF-8 TEXT |
| Date, time, timestamp, MySQL DATETIME, PostgreSQL UUID and supported JSON types | Server-rendered TEXT in a UTC session |
| SQL NULL | NULL in nullable columns, distinct from an empty string |

Text conversions change ordering and comparison semantics. OxiginDB compares exact UTF-8 values. Source collations, numeric precision rules, type widths and timezone behavior may differ. The preview flags column conversions, collation changes and defaults. Existing values of identity, serial, auto-increment and defaulted columns transfer. Generators and defaults need separate application handling.

The adapters support one non-null single-column primary key per table and complete, ascending, single-column B-tree secondary indexes, including unique indexes. They reject unsupported objects such as views, partitions, generated columns, foreign keys, checks, triggers, row-level security, compound or expression indexes and types such as padded CHAR. Prepare a compatible staging database if needed. Other schemas, routines, grants, standalone sequences and server storage settings are outside this transfer.

## Offline bundle version 1

Use the optional [SQLite adapter](tools/sqlite_bundle.py) with a trusted, closed, standalone SQLite backup. Keep the database free of WAL, shared-memory and journal sidecars throughout export. See [adapter requirements](tools/README.md) for its restricted SQL grammar.

```text
python tools/sqlite_bundle.py source.sqlite NEW.jsonl
```

Other adapters can write the same format. Use one JSON object per line, UTF-8 without a BOM, no comments or blank lines. Finish writing and close the file before preview. Keep the source immutable until import completes. The reader takes a shared file lock and checks file length and modification time. On systems with advisory locks, writers must cooperate.

```jsonl
{"version":1,"tables":[{"name":"people","columns":[{"name":"id","ty":"Int","primary":true,"nullable":false},{"name":"name","ty":"Text","primary":false,"nullable":true}],"indexes":[["by_name","name",false]]}]}
{"table":"people","rows":[[{"Int":1},{"Text":"Zoë"}],[{"Int":2},"Null"]]}
{"end":true,"counts":[2]}
```

- The header declares all tables in transfer order. Each column requires `name`, `ty`, `primary` and `nullable`. Each secondary index is an array containing its name, its column name and a boolean uniqueness flag. Use `[]` for no secondary indexes.
- Each batch belongs to one table. Emit all batches for a table together in header order. Omit batches for empty tables. Each row is an array in column order. Cells use `{"Int":42}`, `{"Real":1.25}`, `{"Bool":true}`, `{"Text":"example"}` or the JSON string `"Null"`. Preserve the exact tag. Use signed 64-bit integers and finite binary64 values encoded as round-tripping JSON numbers. Real literals use binary64 parsing. Use TEXT for exact decimal strings.
- Finish with exactly one footer. Supply an unsigned row count for every table in header order, including zeros. Generate counts independently from a consistent source snapshot. Missing footers, inconsistent counts and extra records fail validation.
- Use 1–4096 tables, 1–4096 columns and up to 4096 secondary indexes per table. Names are case-sensitive, nonblank and at most 255 UTF-8 bytes. Dots, asterisks and control characters are unsupported. The table prefix `__oxigin_` is reserved. Index names must be globally unique. Use double-quoted SQL identifiers to preserve mixed case after migration.
- The compact plan is limited to 16 MiB. A bundle line, including its terminator, is limited to 32 MiB. Send 1–1024 rows per batch and charge 32 bytes per cell plus UTF-8 bytes for each text payload against a 16 MiB batch budget. Paged also limits each encoded replication frame to 32 MiB. Reduce batch sizes when text contains many escaped characters.

## What verification establishes

1. Preview reads metadata from a live source or validates the complete bundle stream. Import independently repeats source inspection and compares the entire plan, including warnings. Both reject unsupported schemas. Primary keys are enforced during insertion. Secondary indexes are built after the data load, so a unique-index conflict can still fail at this stage.
2. Import validates each typed row, checks the affected count per batch and writes a separate temporary verification stream. The stream records table ordinal, row ordinal, field count and a distinct tag for each type. Integers and REAL bits are fixed-width. Text has a byte count and exact UTF-8 bytes. This encoding distinguishes NULL, empty text, repeated rows and the signs of floating-point zero.
3. OxiginDB closes and reopens the private Paged database. One read snapshot checks the complete schema and scans every row in insertion order. Each re-encoded byte must match the independent stream, with both streams ending together. The scan count must equal the transferred count and the catalog count for each table.
4. Every primary and secondary index entry must resolve to a stored row. Reconstructing the posting from that row, index and row ID must reproduce the exact key. Distinct B-tree entries therefore map to distinct row IDs in the same index. Matching the table's row count then proves coverage of every row, including nullable keys. Unique indexes also reject equal adjacent non-null keys.
5. Publication uses a no-replace operation on the destination filesystem. A competing creator wins without being overwritten. Ordinary failures before publication discard temporary files. After an interrupted process, inspect any private migration directory before cleanup. An error syncing the directory after publication means the file may already be visible.

The comparison establishes equality with the typed stream supplied by the adapter. It cannot prove a third-party exporter's completeness, authenticate the bundle, detect a source account's invisible objects or preserve behavior outside the reviewed mapping. Protect the bundle and verification workspace as sensitive data. The spool takes disk space proportional to the transferred values. Memory use depends on the schema, batch and largest record, with an 8 MiB destination page cache.

## Rust API

`oxigindb::migration::preview(Source)` returns a `Plan`. After review, call `migrate(source, &plan, new_path)` for a `Report`. Both calls block and belong on worker threads. Bundle support is always available in the library. The `mysql` Cargo feature enables both live SQLx adapters and the OxiginBridge executable.
