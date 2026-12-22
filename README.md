<h1 align="center"><img src="docs/oxigindb.svg" width="100%" alt="OxiginDB — A local database written in Rust"></h1>

<p align="center">
  <strong>v0.2.0 · Pre-Preview</strong> &nbsp;·&nbsp;
  <a href="https://github.com/Cosmic-Game-studios/OxiginDB/releases/download/v0.2.0-pre-preview/OxiginDB-0.2.0-pre-preview-Windows-x64.zip"><strong>Download for Windows x64</strong></a> &nbsp;·&nbsp;
  <a href="#build-from-source">Build from source</a> &nbsp;·&nbsp;
  <a href="docs/Architecture.md">Architecture</a> &nbsp;·&nbsp;
  <a href="LICENSE">MIT license</a>
</p>

**OxiginDB** stores SQL tables, JSON documents, expiring keys and vector collections in one local file. Explore an order history in your browser, chart sales in the desktop app or embed the same engine directly in a Rust program.

> [!WARNING]
> **Pre-Preview · Before alpha.** Expect bugs, including possible incorrect query results or data loss. There is no stable release yet. Use disposable test data only. The file format may change, and the database must fit in memory.

## Will development continue?

**I will keep developing OxiginDB only if there is clear community interest.** Maintaining a database takes time and money. I publish my projects early to find out who would actually use them. If OxiginDB gets too little attention or feedback to justify that work, I will stop development. I cannot promise future releases or ongoing support.

If OxiginDB would help you, **[tell me what you would use it for](https://github.com/Cosmic-Game-studios/OxiginDB/issues/new?template=use_case.yml)**. A concrete example is especially helpful. Stars, reactions to existing issues, bug reports and pull requests also help me gauge interest.

— [Cosmic-Game-studios](https://github.com/Cosmic-Game-studios), creator and maintainer

[![Join orders and customers in the visual query editor and inspect the SQL before running it](docs/Designer.png)](docs/Designer.md)

## New in 0.2.0

| Task | Where to start |
| --- | --- |
| Build a query visually | Connect two tables in the [Web visual editor](docs/Designer.md), or press **Ctrl+J** in [Studio](docs/Studio.md) for a single-table draft. Review the SQL before running it. |
| Connect a coding agent | Create a read-only key under **Agents & API**, then [configure OxiginMCP](MCP.md). Six read tools are available by default. Three write tools require a write key and explicit opt-in. |
| Retrieve passages for RAG | [Store vectors with text and source metadata](VECTOR.md). Bring embeddings from your model and inspect ranked matches in **Vector search**. |
| Connect an application | Call the [local REST API](API.md) with a per-database bearer key. Import the [OpenAPI file](docs/openapi.json) into your client. |
| Speed up recurring filters | [Automatic indexing](OPTIMIZE.md) is enabled for local databases. Check the active indexes and lookup counters in **Agents & API**. |
| Inspect an existing MySQL database | Start [OxiginBridge](MYSQL.md) in read-only mode. Review a proposed maintenance statement for one table before accepting the risk. |
| Remove a database | Use **Databases** in Web or the trash icon in Studio. Both move the file to a recoverable location. [Upgrade notes](CHANGELOG.md). |

<details>
<summary><strong>See ranked passages and source metadata</strong></summary>

[![A three-dimensional example in Web with the closest three passages and their cosine scores](docs/Vector-search.png)](VECTOR.md)

</details>

## Start here

Extract the [Windows package](https://github.com/Cosmic-Game-studios/OxiginDB/releases/tag/v0.2.0-pre-preview) into a writable folder. Pick the interface you want to explore. The MCP process connects to the running Web server.

| Interface | Start | Try this first |
| --- | --- | --- |
| [Web](WEB.md) | Open `OxiginWeb.exe` | Run **Recent orders**, then select **Query plan**. Explore **Documents** and **Key-value** in the sidebar. |
| [Studio](docs/Studio.md) | Open `OxiginStudio.exe` | Choose **Revenue by city**, run the query with **Ctrl+Enter** and select **Chart**. |
| [CLI](CLI.md) | Open PowerShell in the extracted folder | Run the in-memory example below. Add `--json` for script-friendly output. |

The browser opens a local Admin session. Keep the Web console open and keep its tokens private. Studio and Web start with separate sample databases. Close a file in one program before opening it in another.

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
.\oxigindb.exe create rooms.oxdb
.\oxigindb.exe --db rooms.oxdb --file examples/quickstart.sql
.\oxigindb.exe --db rooms.oxdb --sql "EXPLAIN SELECT * FROM readings WHERE room = 'Studio'"
```

Look for **Index Seek** in the plan. Open `rooms.oxdb` with **Open** in Studio to inspect the table. To start fresh in the browser, choose **New database** as Admin and enter a name without the extension.

## Performance in the Pre-Preview

In 0.2.0, a selective equality query over 100,000 rows took **457.8 µs** with a scan and **11.7 µs** with a warm adaptive index, using the median of five run medians. Building the index and serving the first lookup took **3.36 ms** at the median. Changes to a table invalidate its automatic indexes. [Reproduce the measurement](OPTIMIZE.md).

### Earlier release comparison

We ran the same benchmark with 100,000 rows, alternating between 0.1.0 and 0.1.1 on one Windows machine. Across 15 trials per build, prepared primary-key lookups took about half the time and four-reader throughput rose by 31%.

| Embedded workload | 0.1.0 | 0.1.1 |
| --- | ---: | ---: |
| Prepared primary-key lookup, median | 0.8 µs | **0.4 µs** |
| Filter without a secondary index, median | 829.0 µs | **525.2 µs** |
| Four concurrent readers | 2.49 M queries/s | **3.26 M queries/s** |
| Reopen and replay | **57.00 ms** | 58.64 ms |
| Secondary index build | **7.48 ms** | 7.80 ms |

In a separate single-reader in-memory test, OxiginDB ran a prepared indexed count in **0.496 µs** versus **2.222 µs** for SQLite 3.54.1. SQLite led on prepared primary-key lookups at **0.377 µs** versus **0.522 µs** for OxiginDB. These numbers summarize eight batch averages and apply only to the tested workloads.

[Version comparison and methodology](BENCHMARK.md) · [Paired trials](benchmarks/pre-preview-0.1.1.csv) · [SQLite comparison](benchmarks/sqlite/README.md)

## Why Rust?

I chose Rust primarily for **memory safety**. A query may read thousands of rows while another thread waits to change the table. Rust’s [ownership and borrowing rules](https://doc.rust-lang.org/book/ch04-02-references-and-borrowing.html) prevent safe code from using references after the underlying data has been freed. OxiginDB uses a [read-write lock](src/lib.rs) so readers can share the database while a writer needs exclusive access.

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
| Run the browser app | `cargo run --release --locked --no-default-features --features web --bin OxiginWeb` |
| Run the desktop app | `cargo run --release --locked --bin OxiginStudio` |
| Build all five applications | `cargo build --release --locked` |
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

OxiginDB implements its own SQL subset and local protocols. Existing MySQL, PostgreSQL, Redis and MongoDB drivers cannot connect directly. The engine allows concurrent reads and one writer per database. The web and TCP servers are intended for trusted local development.

## Community and credits

Created by **[Cosmic-Game-studios](https://github.com/Cosmic-Game-studios)**. Contributions are welcome. Read the [contributor guide](CONTRIBUTING.md), [report a bug](https://github.com/Cosmic-Game-studios/OxiginDB/issues/new/choose) or [disclose a security concern privately](SECURITY.md).

OxiginDB is available under the [MIT License](LICENSE). You may use, modify and distribute it commercially. Keep the copyright and permission notices with copies or substantial portions of the software. The license includes warranty and liability disclaimers. Dependencies retain their [own licenses](docs/THIRD_PARTY.txt).

[![CI status](https://github.com/Cosmic-Game-studios/OxiginDB/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/Cosmic-Game-studios/OxiginDB/actions/workflows/ci.yml) &nbsp; [Release history](CHANGELOG.md) · [Source](https://github.com/Cosmic-Game-studios/OxiginDB)
