# Export a SQLite backup for OxiginBridge

The optional [exporter](sqlite_bundle.py) runs separately from OxiginDB. It uses Python 3.11 or newer with the standard library's SQLite module. The Rust database and bridge have no Python runtime dependency.

Start with a **trusted, closed, standalone SQLite backup** in a private directory. The exporter opens it read-only in immutable mode. It refuses backups with attached journal, WAL or shared-memory files. If these exist, make a standalone backup using your SQLite application. Do not remove the files or use a live database. Immutable mode relies on the file staying unchanged throughout the export.

## Export, review and import

From the project directory, place the executables on your command search path. In PowerShell, run one step at a time and stop on error.

~~~powershell
python tools/sqlite_bundle.py source.sqlite export.jsonl
$env:OXIGIN_IMPORT_BUNDLE = (Resolve-Path .\export.jsonl).Path
OxiginBridge preview bundle --out review.json
~~~

Inspect the printed plan, including column types, nullability, keys, indexes and warnings. Keep the bundle unchanged between preview and import. The plan checks schema and warnings. It does not identify a particular set of rows.

~~~powershell
OxiginBridge migrate bundle --plan review.json --out imported.oxdb --json
oxigindb info imported.oxdb
Remove-Item Env:OXIGIN_IMPORT_BUNDLE
~~~

Compare important queries and counts with the source before switching readers. Protect the JSONL file as private data. It contains every exported row in clear text. All three output files must have new names. The converter publishes only a completed bundle and streams rows in batches of at most 256. See the [migration guide](../MIGRATION.md) for the version 1 bundle format.

## Supported subset

- UTF-8 SQLite databases with ordinary `CREATE TABLE` declarations. `STRICT` is optional. Use simple unquoted ASCII names starting with a letter or underscore, followed by letters, digits or underscores. Names may contain up to 255 characters. The `__oxigin_` table prefix is reserved.
- Columns declared `INTEGER` or `INT` map to signed 64-bit integers. `REAL` maps to finite binary64 values and `TEXT` to Unicode strings. SQLite values must match the declared type. SQL nulls remain null. Mixed storage classes, blobs, numeric affinity and non-finite numbers cause an error.
- Supported column modifiers are `NOT NULL`, a single inline `PRIMARY KEY` and `COLLATE BINARY`. The primary key must be non-null. An `INTEGER PRIMARY KEY` transfers existing IDs. Future inserts must supply IDs explicitly.
- Named ascending single-column indexes with BINARY collation, including explicit `CREATE UNIQUE INDEX`, are supported. Partial, expression, descending and multi-column indexes are rejected.

For example, the following schema fits this subset.

~~~sql
CREATE TABLE books (id INTEGER PRIMARY KEY, title TEXT NOT NULL, price REAL);
CREATE UNIQUE INDEX books_by_title ON books(title);
~~~

The exporter rejects other table syntax, views, triggers, virtual tables, generated columns, defaults, foreign keys and other constraints. It transfers stored values and supported schema details. SQLite rowid generation, implicit rowids, type coercion rules, history and application settings do not transfer. The conservative size budget is 16 MiB per schema, batch and individual SQLite value or row, including encoding overhead for exported batches.

## Run the synthetic tests

~~~powershell
python -B tools/test_sqlite_bundle.py -v
~~~

Set `OXIGIN_BRIDGE_EXE` to the path of a locally built OxiginBridge executable to include the end-to-end CLI test. The tests use temporary SQLite fixtures and never connect to a server.
