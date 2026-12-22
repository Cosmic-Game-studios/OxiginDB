<h1 align="center"><img src="docs/oxigindb.svg" width="100%" alt="OxiginDB — A local database written in Rust"></h1>

<p align="center">
  <strong>v0.7.0 · Pre-Preview</strong> &nbsp;·&nbsp;
  <a href="https://github.com/Cosmic-Game-studios/OxiginDB/releases/download/v0.7.0-pre-preview/OxiginDB-0.7.0-pre-preview-Windows-x64.zip"><strong>Download for Windows x64</strong></a> &nbsp;·&nbsp;
  <a href="#build-from-source">Build from source</a> &nbsp;·&nbsp;
  <a href="docs/Architecture.md">Architecture</a> &nbsp;·&nbsp;
  <a href="LICENSE">MIT license</a>
</p>

**OxiginDB** stores SQL tables, JSON documents, expiring keys and vector collections in one local file. Explore an order history in your browser, chart sales in the desktop app or embed the same engine directly in a Rust program.

## 0.7.0 · Major security update

**Protect the file, check its contents and rehearse a restore.** This release adds private file creation, encrypted backups, stronger access controls and a signed Windows update channel. OxiginDB is still **before alpha**. Critical data needs an independently tested recovery plan. This release has no production certification or guarantee against theft or data loss.

| What changed | What to do |
| --- | --- |
| [Private files](docs/FilePermissions.md) | New database and backup files restrict access to the creating user on supported Windows and Unix volumes. Review existing file permissions separately. |
| [Encrypted backups](docs/EncryptedBackups.md) | Create an authenticated `.oxbak` with a passphrase. Keep a separate offline copy and protect the passphrase independently. Live databases and temporary snapshots remain plaintext. |
| [Automatic Web backups](WEB.md#schedule-encrypted-backups) | Configure a private destination and passphrase once. Web backs up the startup database and selected managed databases at launch and on a schedule. Monitor the folder limit. |
| [Integrity and recovery](docs/Durability.md) | Check a closed file with `oxigindb verify`. Classic preserves interrupted transaction tails before trimming. Paged checks page integrity on open, which can increase startup time. |
| [Access controls](SECURITY.md) | Use short-lived API keys, expire inactive Web sessions and end other sessions. The local TCP server now requires a read token and a separate credential to enable writes. |
| [Automatic security updates](docs/SecurityUpdates.md) | The official Windows x64 package checks for signed fixes on launch and every six hours while running. Close and reopen programs to finish pending updates. |

### Try a restore with disposable data

Run these commands from a new, writable folder in the Windows distribution. Choose a long, unique passphrase when asked. Reuse that same passphrase to verify and restore the backup.

```powershell
.\oxigindb.exe create-paged demo.oxdb 16
.\oxigindb.exe --db demo.oxdb --file examples/quickstart.sql
.\oxigindb.exe backup demo.oxdb demo.oxbak
.\oxigindb.exe verify-backup demo.oxbak
.\oxigindb.exe restore demo.oxbak recovered.oxdb
.\oxigindb.exe verify recovered.oxdb
.\oxigindb.exe --db recovered.oxdb --sql "SELECT COUNT(*) FROM readings"
```

Expect **three readings**. Restore requires a new file name. For unattended operation, review the [backup setup and capacity limits](WEB.md#schedule-encrypted-backups).

### How security fixes reach you

GitHub Dependabot proposes fixes for reported dependency issues. A restricted workflow can merge qualifying patch-only changes after checks pass. The release pipeline tests the merged revision on Windows and Linux, builds the Windows distribution and signs its executable manifest. Each installed updater verifies the signature and the expected bytes before replacing an application. Larger upgrades, changes to application code and failed checks require review.

**Upgrading from 0.6 or earlier** requires one manual installation of [the Windows package](https://github.com/Cosmic-Game-studios/OxiginDB/releases/tag/v0.7.0-pre-preview). Keep the entire folder together. Follow the [update guide](docs/SecurityUpdates.md) for verification, offline operation and disabling outbound checks.

[Report a security issue privately](https://github.com/Cosmic-Game-studios/OxiginDB/security/advisories/new) · [Security policy](SECURITY.md) · [Release history](CHANGELOG.md)

## Will development continue?

**I will keep developing OxiginDB only if there is clear community interest.** Maintaining a database takes time and money. I publish my projects early to find out who would actually use them. If OxiginDB gets too little attention or feedback to justify that work, I will stop development. Automated security updates depend on the repository and release infrastructure remaining active. I cannot promise future releases or ongoing support.

If OxiginDB would help you, **[tell me what you would use it for](https://github.com/Cosmic-Game-studios/OxiginDB/issues/new?template=use_case.yml)**. A concrete example is especially helpful. Stars, reactions to existing issues, bug reports and pull requests also help me gauge interest.

— [Cosmic-Game-studios](https://github.com/Cosmic-Game-studios), creator and maintainer

[![The SQL workspace, table search and order results in OxiginDB Web](docs/Web-demo.png)](WEB.md#work-with-your-results)

## Explore the workspace

**Press Ctrl+K in Web or Studio** to find a table, switch tabs or start a query. Press **Ctrl+G** to move into results, then use the arrow keys to select a cell. **Enter** opens the full row. [Web shortcuts](WEB.md#keyboard-shortcuts) · [Studio commands](docs/Studio.md#find-an-action-table-or-open-tab)

**Create your first record in Web.** Give the database a name, create a table and choose **Add first row**. Check the values in the preview and select **Insert row** to save. [Walk through the form](WEB.md#add-a-row-without-sql)

**Return to a draft.** Web restores recent SQL tabs when you switch back to a database within a session. Studio can reopen a closed script with **Ctrl+Shift+R**. Both wait for you to run the SQL again.

## Create a database or bring your data

**Start without writing SQL.** In Web, open **Databases → New database**. Name your database, keep **Paged** selected and use the form to create your first table. In Studio, press **Ctrl+Shift+T**. Choose a primary key, set required columns and create the table or open its SQL. [Studio example](docs/New-table.png) · [Phone layout](docs/Mobile-Web.png)

**Bring existing data.** [OxiginBridge](MIGRATION.md) reads supported MySQL and PostgreSQL tables, or a local bundle including exports from the optional [SQLite adapter](tools/README.md). Preview the new schema, review conversions and approve the copy in [Web](docs/Migrate-Web.png), [Studio](docs/Migrate-Studio.png) or the CLI. OxiginDB builds a separate Paged file and checks the mapped rows and indexes after reopening. Keep the original and test your application's SQL before switching.

**Share a database.** Concurrent Paged readers can share the cost of opening a fresh snapshot. Writers prepare small changes concurrently and can share one durable commit. Publication stays serialized per file. [Parallel requests](PAGED.md#parallel-requests) · [Measured latency](benchmarks/contention/README.md) · [Correctness and limits](docs/Correctness.md)

**Keep the database on disk.** Choose **Paged** in Web or Studio, or run `oxigindb create-paged shop.oxdb 16` to create a database with a 16 MiB page cache. Rows, primary keys, secondary indexes and exact integer totals stay in one file. Multiple local processes can share it. Readers see a consistent snapshot while write transactions commit in sequence.

| Task | Where to start |
| --- | --- |
| Move a Classic file to disk-backed storage | [Copy it to a new Paged file](PAGED.md#copy-a-classic-database). Keep the original until you verify the copy. |
| Connect a PostgreSQL client | [OxiginPG](POSTGRES.md) serves the supported OxiginDB SQL subset on loopback with separate viewer and writer credentials. |
| Maintain a read replica | [OxiginReplica](REPLICATION.md) transfers a baseline and incremental changes to one or more read-only followers. |
| Check performance on your workload | [Memory and restart measurements](benchmarks/paged/README.md) · [17 Classic workloads](benchmarks/engine/README.md) · [SQLite comparison](benchmarks/sqlite/README.md) |

[![New database storage options in Web](docs/Storage-Web.png)](PAGED.md)

## More ways to use OxiginDB

| Task | Where to start |
| --- | --- |
| Build a query visually | Connect two tables in the [Web visual editor](docs/Designer.md), or press **Ctrl+J** in [Studio](docs/Studio.md) for a single-table draft. Review the SQL before running it. |
| Connect a coding agent | Create a read-only key under **Agents & API**, then [configure OxiginMCP](MCP.md). Seven read tools are available by default. Three write tools require a write key and explicit opt-in. |
| Retrieve passages for RAG | [Store vectors with text and source metadata](VECTOR.md). Bring embeddings from your model and inspect ranked matches in **Vector search**. |
| Connect an application | Call the [local REST API](API.md) with a per-database bearer key. Import the [OpenAPI file](docs/openapi.json) into your client. |
| Speed up recurring filters | [Automatic indexing](OPTIMIZE.md) learns from selective scans in Classic. Paged keeps explicitly created indexes on disk. Check the active indexes and lookup counters in **Agents & API**. |
| Inspect an existing MySQL database | Start [OxiginBridge](MYSQL.md) in read-only mode. Review a proposed maintenance statement for one table before accepting the risk. |
| Remove a database | Use **Databases** in Web or the trash icon in Studio. Both move the file to a recoverable location. [Upgrade notes](CHANGELOG.md). |

<details>
<summary><strong>See ranked passages and source metadata</strong></summary>

[![A three-dimensional example in Web with the closest three passages and their cosine scores](docs/Vector-search.png)](VECTOR.md)

</details>

## Start here

Extract the [Windows package](https://github.com/Cosmic-Game-studios/OxiginDB/releases/tag/v0.7.0-pre-preview) into a writable folder. Pick the interface you want to explore. The MCP process connects to the running Web server.

| Interface | Start | Try this first |
| --- | --- | --- |
| [Web](WEB.md) | Open `OxiginWeb.exe` | Run **Recent orders**, then select **Query plan**. Explore **Documents** and **Key-value** in the sidebar. |
| [Studio](docs/Studio.md) | Open `OxiginStudio.exe` | Choose **Revenue by city**, run the query with **Ctrl+Enter** and select **Chart**. |
| [CLI](CLI.md) | Open PowerShell in the extracted folder | Run the in-memory example below. Add `--json` for script-friendly output. |

The browser opens a local Admin session. Use `OxiginWeb --no-token-log` to suppress console credentials. Keep the Web console open and keep its tokens private. Studio and Web start with separate sample databases. For Classic files, close the file in one program before opening it in another.

<details>
<summary><strong>See Studio in dark mode</strong> · SQL editor, schema explorer and charts</summary>

[![Studio showing the revenue by city bar chart](docs/Diagramm.png)](docs/Studio.md)

Studio has English and German controls. The sample shop uses German table names in both languages.

</details>

## Run your first query

```powershell
.\oxigindb.exe --memory --file examples/quickstart.sql
```

The [example](examples/quickstart.sql) records three temperature readings, creates an index and runs this query.

```sql
SELECT room, AVG(temperature) AS mean_c
FROM readings
GROUP BY room
ORDER BY mean_c DESC;
```

| room | mean_c |
| --- | ---: |
| Studio | 22.0 |
| Garden | 16.0 |

To keep the readings, create a file and run the same example against it. The first command refuses to overwrite an existing file.

```powershell
.\oxigindb.exe create-paged rooms.oxdb 16
.\oxigindb.exe --db rooms.oxdb --file examples/quickstart.sql
.\oxigindb.exe --db rooms.oxdb --sql "EXPLAIN SELECT * FROM readings WHERE room = 'Studio'"
```

Look for **Index Seek** in the plan. Open `rooms.oxdb` with **Open** in Studio to inspect the table. To start fresh in the browser, choose **New database** as Admin and enter a name without the extension.

## Performance in the Pre-Preview

The [single-client SQL benchmarks](benchmarks/query/README.md) compare v0.5.0 with v0.4.0 on fresh Paged and Classic files. The [measurements](benchmarks/query/results.csv) include execution plans and timing distributions for 127,488 calls.

In six paired runs against 0.4.0, **eight of twelve queries improved in every pair** at both P50 and P95 on 0.5.0. On 8,192 Paged rows, a broad filter plus a primary key took 6.75 µs instead of 2,978.20 µs at the median. A Classic join took 45.45 µs instead of 44.45 µs. [Inspect query plans and correctness arguments](docs/QueryOptimizer.md).

The [six-pair contention tests](benchmarks/contention/README.md) used fresh Paged files on one Windows machine. Each of eight clients issued individual prepared calls on a shared handle. All 144 databases passed verification after reopening.

| Eight clients, median operations per second | v0.3.0 | v0.4.0 |
| --- | ---: | ---: |
| Primary-key read | 159,298 | **813,503** |
| Insert | 1,851 | **7,841** |
| Update | 2,266 | **6,744** |
| Mixed reads and updates | 8,422 | **24,041** |

Trade-offs matter. Single-client inserts fell from 2,409 to 1,624 per second. With eight clients, the 99th percentile for a read fell from 532.5 to 17.9 µs in the read-only test and rose from 51.3 to 141.7 µs in the mixed test. See the [request distributions](benchmarks/contention/results.csv) before choosing a configuration.

The [six-round storage test](benchmarks/paged/README.md) used 196,608 rows containing 192 MiB of text. Each reading came from a fresh Windows process on one machine with the OS file cache enabled.

| Median per reader | Classic | Paged · 4 MiB cache | Paged · 16 MiB cache |
| --- | ---: | ---: | ---: |
| Peak working set | 240.92 MiB | **9.90 MiB** | 25.46 MiB |
| Open an existing database | 144.98 ms | 0.89 ms | **0.85 ms** |
| Read 32 rows by primary key | **53.90 µs** | 199.00 µs | 202.80 µs |
| Sum an integer column | 2,905.25 µs | 41.20 µs | **39.25 µs** |
| Database file length | **199.77 MiB** | 274.03 MiB | 274.03 MiB |

Paged reads the unfiltered sum from transactionally maintained totals. A filtered sum on the same unindexed field required a scan and took 179.79 ms with a 4 MiB cache. Classic could reuse in-memory statistics from the previous query. The page cache setting only covers part of process memory.

The [Classic engine comparison](benchmarks/engine/README.md) found lower median times on 16 of 17 workloads against 0.2.0, including 2.31× the prepared primary-key lookup rate and 4.47× the aggregate transaction rate with eight writers. Single-writer time per commit rose 4.0% at the median. These are workload-specific measurements on a development build.

### Earlier releases

In 0.2.0, a selective equality query over 100,000 rows took **457.8 µs** with a scan and **11.7 µs** with a warm adaptive index, using the median of five run medians. Building the index and serving the first lookup took **3.36 ms** at the median. Changes to a table invalidate its automatic indexes. [Reproduce the measurement](OPTIMIZE.md).

We ran the same benchmark with 100,000 rows, alternating between 0.1.0 and 0.1.1 on one Windows machine. Across 15 trials per build, prepared primary-key lookups took about half the time and four-reader throughput rose by 31%.

| Embedded workload | 0.1.0 | 0.1.1 |
| --- | ---: | ---: |
| Prepared primary-key lookup, median | 0.8 µs | **0.4 µs** |
| Filter without a secondary index, median | 829.0 µs | **525.2 µs** |
| Four concurrent readers | 2.49 M queries/s | **3.26 M queries/s** |
| Reopen and replay | **57.00 ms** | 58.64 ms |
| Secondary index build | **7.48 ms** | 7.80 ms |

In the 0.3.0 single-reader memory test, OxiginDB took **0.305 µs** per prepared indexed count and SQLite 3.54.1 took **1.474 µs**. SQLite completed the prepared primary-key lookup in **0.247 µs**, compared with **0.256 µs** for OxiginDB. These medians of eight batch averages apply only to the tested workloads.

[Version comparison and methodology](BENCHMARK.md) · [Paired trials](benchmarks/pre-preview-0.1.1.csv) · [SQLite comparison](benchmarks/sqlite/README.md)

## Why Rust?

I chose Rust primarily for **memory safety**. A query may read thousands of rows while another thread waits to change the table. Rust’s [ownership and borrowing rules](https://doc.rust-lang.org/book/ch04-02-references-and-borrowing.html) prevent safe code from using references after the underlying data has been freed. Classic uses a [read-write lock](src/lib.rs). Paged uses [redb](https://github.com/cberner/redb) for transactional storage and [OxiginDB’s executor](src/paged/select.rs) for SQL.

These safeguards still leave room for mistakes in query planning, transaction handling and recovery. That is why this build is a Pre-Preview.

## Build from source

Install the current stable Rust toolchain (1.94 or later) from [rustup](https://rustup.rs/). On Windows, use the MSVC toolchain with the C++ build tools and Windows SDK. On Linux, include the development headers for OpenSSL and pkg-config for the MySQL bridge.

```sh
git clone https://github.com/Cosmic-Game-studios/OxiginDB.git
cd OxiginDB
cargo run --release --locked --no-default-features -- --memory --file examples/quickstart.sql
```

| Goal | Command |
| --- | --- |
| Run the browser app | `cargo run --release --locked --no-default-features --features web,mysql --bin OxiginWeb` |
| Run the desktop app | `cargo run --release --locked --bin OxiginStudio` |
| Build all eight applications | `cargo build --release --locked` |
| Run the test suite | `cargo test --release --locked` |
| Browse the Rust API locally | `cargo doc --locked --no-default-features --no-deps --lib --open` |

## Explore the engine

| What you want to do | Guide | Code |
| --- | --- | --- |
| Understand transactions, locks and recovery | [How a query runs](docs/Architecture.md) | [Database](src/lib.rs) · [Write-ahead log](src/wal.rs) |
| Import CSV and profile columns | [Type inference and limits](ANALYTICS.md) | [Run a profile](examples/profile.rs) |
| Find similar documents | [Vectors and retrieval](VECTOR.md) | [Cosine search](src/vector.rs) |
| Store JSON or expire a session key | [Documents and key-value API](MULTIMODEL.md) | [Product catalog](examples/catalog.rs) |
| Measure insert and query latency | [Workload and results](BENCHMARK.md) | [Benchmark harness](examples/benchmark.rs) |

OxiginDB implements a SQL subset. [OxiginPG](POSTGRES.md) provides partial PostgreSQL wire compatibility. Applications relying on PostgreSQL catalogs, extensions or full SQL semantics still need PostgreSQL. MySQL, Redis and MongoDB drivers cannot connect directly. All servers are intended for trusted local development.

## Community and credits

Created by **[Cosmic-Game-studios](https://github.com/Cosmic-Game-studios)**. Contributions are welcome. Read the [contributor guide](CONTRIBUTING.md), [report a bug](https://github.com/Cosmic-Game-studios/OxiginDB/issues/new/choose) or [disclose a security concern privately](SECURITY.md).

OxiginDB is available under the [MIT License](LICENSE). You may use, modify and distribute it commercially. Keep the copyright and permission notices with copies or substantial portions of the software. The license includes warranty and liability disclaimers. Dependencies retain their [own licenses](docs/THIRD_PARTY.txt).

[![CI status](https://github.com/Cosmic-Game-studios/OxiginDB/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/Cosmic-Game-studios/OxiginDB/actions/workflows/ci.yml) &nbsp; [Release history](CHANGELOG.md) · [Source](https://github.com/Cosmic-Game-studios/OxiginDB)
