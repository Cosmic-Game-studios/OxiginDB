# Release history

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
