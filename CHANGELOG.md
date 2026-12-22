# Release history

## [v0.7.0 · Major security update · Pre-Preview](https://github.com/Cosmic-Game-studios/OxiginDB/releases/tag/v0.7.0-pre-preview)

- Create authenticated encrypted archives, verify backups and restore to a new file. [Web scheduling](WEB.md#schedule-encrypted-backups) requires a private folder and passphrase. A full destination pauses backups.
- Restrict [new files](docs/FilePermissions.md) to the current account on supported volumes. Live data, recovery tails and temporary snapshots need volume protection.
- Verify Classic and Paged data, indexes and metadata. Preserve incomplete transaction suffixes before recovery. Additional page verification can increase open time.
- Limit failed browser logins, expire sessions and API keys, support ending other sessions and bound local server requests.
- Deliver [signed Windows updates](docs/SecurityUpdates.md) after automated policy and CI checks. This is the first installation with the updater.

**Upgrade.** Back up first. Existing zero-byte databases are rejected. The CLI server now requires `OXIGIN_TCP_READ_TOKEN`. Writes require a distinct `OXIGIN_TCP_WRITE_TOKEN`. Existing files retain their permissions. Rotate or refresh credentials before expiry. All server interfaces remain for trusted local development only.

[Windows x64 download](https://github.com/Cosmic-Game-studios/OxiginDB/releases/download/v0.7.0-pre-preview/OxiginDB-0.7.0-pre-preview-Windows-x64.zip)

## [v0.6.0 · Pre-Preview](https://github.com/Cosmic-Game-studios/OxiginDB/releases/tag/v0.6.0-pre-preview)

- Find actions, tables and open tabs with **Ctrl+K** in [Web](WEB.md#keyboard-shortcuts) and [Studio](docs/Studio.md#find-an-action-table-or-open-tab). Studio's Explorer search now uses **Ctrl+Shift+F**.
- Press **Ctrl+G** to navigate results, copy a value or a row and inspect records with **Enter**. Collapse the Web editor and sidebar to work with wider tables.
- Create a table, [review a first row](WEB.md#add-a-row-without-sql) and insert it without SQL. Validation preserves the entered values for corrections.
- Restore recent SQL tabs after a database switch during the same Web session. In Studio, reopen a closed script with **Ctrl+Shift+R**. Neither action runs the script.
- Keep filtering in the grid when pressing Enter. Reject outdated CSV forms when a second browser tab has changed the results.

**Upgrade.** Storage formats are unchanged from 0.5.0. Back up test files and save scripts before closing the old version. Use disposable data only.

[Windows x64 download](https://github.com/Cosmic-Game-studios/OxiginDB/releases/download/v0.6.0-pre-preview/OxiginDB-0.6.0-pre-preview-Windows-x64.zip)

## [v0.5.0 · Pre-Preview](https://github.com/Cosmic-Game-studios/OxiginDB/releases/tag/v0.5.0-pre-preview)

- Select Paged index paths with unique-key bounds and bounded probes. Use literal LIKE prefixes in both storage engines.
- Read [indexed MIN and MAX](docs/Extrema.md) from B-tree endpoints. Apply [OFFSET](docs/Pagination.md) before row fetching when the index fully describes the page.
- Use [bounded hash joins](docs/HashJoin.md) for eligible Paged equality joins. Retain the existing nested-loop fallback for unsupported or oversized inputs.
- Delay materializing payloads on small sorted Paged pages. Reduce candidate buffering and sort only the requested window on [Classic and memory](docs/ClassicTopK.md).
- Add [semantic proofs and cost bounds](docs/QueryOptimizer.md), [12,818 independent result checks](tests/query_equivalence.rs) and [paired benchmarks](benchmarks/query/README.md) against 0.4.0.

**Upgrade.** Existing 0.4.0 storage formats and SQL syntax are unchanged. Plan labels can change. Back up test files and close older processes before updating.

[Windows x64 download](https://github.com/Cosmic-Game-studios/OxiginDB/releases/download/v0.5.0-pre-preview/OxiginDB-0.5.0-pre-preview-Windows-x64.zip)

## [v0.4.0 · Pre-Preview](https://github.com/Cosmic-Game-studios/OxiginDB/releases/tag/v0.4.0-pre-preview)

- Create tables with a guided form in Web and Studio. See local files, storage and tables together in the [Databases workspace](WEB.md#create-and-switch-databases).
- [Import into a new Paged file](MIGRATION.md) with schema review and verification of mapped rows and indexes after reopening. Includes read-only connectors for supported MySQL and PostgreSQL sources and an optional offline SQLite conversion script.
- [Share read snapshots and prepare writes concurrently](PAGED.md#parallel-requests). Small contended writes can group commits on one handle. Explicit intents can return busy or reject changes to the staged row or schema.
- Fetch consistent multi-query results with [POST /snapshot](API.md) and [oxigindb_snapshot](MCP.md). Request `nowait` for eligible single-row writes.
- Review [paired performance results](benchmarks/contention/README.md), [proofs and assumptions](docs/Correctness.md) and the [finite differential checks](src/paged/parallel_tests.rs).

**Upgrade.** Back up test files and close older processes. This version preserves the 0.3.0 Paged and Classic formats. External migration is a one-time conversion to OxiginDB SQL. Source-specific constraints, generators, collations and drivers may require application changes.

[Windows x64 download](https://github.com/Cosmic-Game-studios/OxiginDB/releases/download/v0.4.0-pre-preview/OxiginDB-0.4.0-pre-preview-Windows-x64.zip)

## [v0.3.0 · Pre-Preview](https://github.com/Cosmic-Game-studios/OxiginDB/releases/tag/v0.3.0-pre-preview)

### Disk-backed tables and indexes

- New databases in Web and Studio default to [Paged](PAGED.md) with a 16 MiB page cache. Use `create-paged` in the console. Existing databases stay in their original format. `migrate-paged` copies Classic into a separate file.
- Paged keeps rows, primary and secondary indexes, column counts and integer sums on disk. Readers see a consistent snapshot. Independent local processes can submit writes, which execute in sequence per file.
- Paged SQL applies a 16 MiB working budget to retained results and groups. Web and REST cap SELECT output during execution. Check [total_capped](API.md) before treating totals as exact.
- [OxiginPG](POSTGRES.md) adds local PostgreSQL wire access for a subset of queries. [OxiginReplica](REPLICATION.md) supports manual snapshots and incremental transfers to read-only followers.
- Classic gains bounded column and vector caches, ordered range plans, denser row storage and grouped durable commits. The low-level Rust type of `Table::rows` changed. Use `Database` for the supported embedding interface.
- [Storage measurements](benchmarks/paged/README.md) cover memory, file size, startup and SQL time. [Classic measurements](benchmarks/engine/README.md) include both faster reads and the single-writer regression.

Back up files and managed database folders before upgrading. Keep older builds away from Paged files. This is a pre-alpha development build for disposable data. Neither full PostgreSQL compatibility nor production availability is guaranteed.

[Windows x64 download](https://github.com/Cosmic-Game-studios/OxiginDB/releases/download/v0.3.0-pre-preview/OxiginDB-0.3.0-pre-preview-Windows-x64.zip)

## [v0.2.0 · Pre-Preview](https://github.com/Cosmic-Game-studios/OxiginDB/releases/tag/v0.2.0-pre-preview)

### Visual SQL, automatic indexing and agent tools

- **Visual queries** connect two tables in Web or create a filtered draft with Ctrl+J in Studio. Inspect the generated SQL before running it.
- **Automatic indexes** speed up recurring selective filters on eligible local tables. The [paired benchmark](OPTIMIZE.md) reports 457.8 µs per scan and 11.7 µs per warm lookup across five runs. Construction and the first lookup took 3.36 ms at the median.
- **Agent access** includes nine [REST operations](API.md) and a local [MCP server](MCP.md). Generate a database-specific read key in **Agents & API**. Write tools require explicit opt-in and a write key.
- **Vector search** stores text, caller-supplied embeddings and source metadata. Exact cosine ranking supports retrieval for RAG.
- **Recoverable deletion** moves closed databases to local trash. Web protects the startup database and any database with active sessions or keys.
- **MySQL Bridge** reads metadata by default. Maintenance requires a specific table, operation and two confirmation flags. The MySQL integration was tested against a simulated server. Test a disposable copy before considering maintenance.

#### Getting started

Extract the Windows x64 ZIP to a writable folder and run `OxiginWeb.exe` or `OxiginStudio.exe`. The archive also includes the console, benchmark, MCP and MySQL Bridge executables, source, guides and OpenAPI file.

**Pre-Preview · Before alpha.** Use disposable test data. Back up files and managed database folders before upgrading. No migration is required for the tested 0.1.1 sample. Production use and long-term compatibility are unsupported. Future development depends on community interest.

[Windows x64 download](https://github.com/Cosmic-Game-studios/OxiginDB/releases/download/v0.2.0-pre-preview/OxiginDB-0.2.0-pre-preview-Windows-x64.zip)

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
