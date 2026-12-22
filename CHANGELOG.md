# Release history

## [v0.1.1 · Pre-Preview](https://github.com/Cosmic-Game-studios/OxiginDB/releases/tag/v0.1.1-pre-preview)

### Faster reads and safer editing

- Prepared reads borrow the parsed statement and bound values. The query engine reuses index lookups, avoids redundant filtering for exact matches and simplifies full scans.
- Studio and Web parse SQL once for execution and query plan inspection. Studio adds a rollback preview, save prompts, **Copy SQL** and shortcuts for tables and results.
- Web adds an expandable schema explorer, a row inspector with full values, per-tab filters and sorting, closed-tab recovery and detection of stale editor submissions.
- The parser reports more precise error locations and rejects decimal underflow. New writes reject integer-to-real conversions that would silently lose precision.
- Recovery rejects more malformed log tails. The writer checks for unexpected changes in file size. Snapshot frames are verified before publication.

### Upgrading from 0.1.0

This is still a pre-alpha build for disposable test data. Save open queries, close every process using the database and back up your files before trying the new version. Keep each web workspace's `.databases` directory with its startup file. Extract the Windows ZIP into its own folder and select the database copy in Studio or use `--db` with Web or the CLI.

The on-disk format is unchanged. Earlier logs replay with their original conversion rules, so rounding that happened in 0.1.0 cannot be undone. New SQL that relies on silent rounding may now return an error. If recovery rejects a damaged file, keep the original and restore a verified backup.

[Windows x64 download](https://github.com/Cosmic-Game-studios/OxiginDB/releases/download/v0.1.1-pre-preview/OxiginDB-0.1.1-pre-preview-Windows-x64.zip) · [Performance comparison](BENCHMARK.md)

## [v0.1.0 · Pre-Preview](https://github.com/Cosmic-Game-studios/OxiginDB/releases/tag/v0.1.0-pre-preview)

The first public pre-alpha build of OxiginDB. The [Windows x64 download](https://github.com/Cosmic-Game-studios/OxiginDB/releases/download/v0.1.0-pre-preview/OxiginDB-0.1.0-pre-preview-Windows-x64.zip) includes all three applications, examples, documentation and a benchmark. GitHub also provides source archives for the release tag.

### What you can try

- Create an empty database from Web, Studio, the CLI or the Rust API. Creation refuses to overwrite an existing file.
- Run a batch of SQL statements in one transaction. Inspect a query plan, reuse a prepared statement, create an index and make a compact snapshot.
- Import CSV data, inspect a column profile and chart query results.
- Store nested JSON documents and string keys with optional expiration times.
- Switch databases in a browser session, use English or German Studio controls and run scripted queries with JSON output.

### Before using it

Keep independent backups and use sample data. The file format can change. One process owns the file at a time, and the active data and indexes must fit in memory. Read the [architecture guide](docs/Architecture.md) for storage details and the [security policy](SECURITY.md) for local deployment limits.
