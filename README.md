<h1 align="center"><img src="docs/oxigindb.svg" width="100%" alt="OxiginDB — A local database written in Rust"></h1>

<p align="center">
  <strong>v0.1.0 · Pre-Preview</strong> &nbsp;·&nbsp;
  <a href="https://github.com/Cosmic-Game-studios/OxiginDB/releases/download/v0.1.0-pre-preview/OxiginDB-0.1.0-pre-preview-Windows-x64.zip"><strong>Download for Windows x64</strong></a> &nbsp;·&nbsp;
  <a href="#build-from-source">Build from source</a> &nbsp;·&nbsp;
  <a href="docs/Architecture.md">Architecture</a> &nbsp;·&nbsp;
  <a href="LICENSE">MIT license</a>
</p>

**OxiginDB** stores SQL tables, JSON documents and expiring key-value pairs in one local file. Explore an order history in your browser, chart sales in the desktop app or embed the same engine directly in a Rust program.

[![OxiginDB Web showing a join between orders and customers with the query result underneath](docs/Web-demo.png)](WEB.md)

> [!IMPORTANT]
> This is a pre-alpha release for experiments with sample data. Keep independent backups. The on-disk format may change, and the database must fit in memory.

## Start here

Extract the [Windows package](https://github.com/Cosmic-Game-studios/OxiginDB/releases/tag/v0.1.0-pre-preview) into a writable folder. Pick the interface you want to explore. Each works on its own.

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

## Build from source

Install the current stable Rust toolchain from [rustup](https://rustup.rs/). On Windows, use the MSVC toolchain with the C++ build tools and Windows SDK.

```sh
git clone https://github.com/Cosmic-Game-studios/OxiginDB.git
cd OxiginDB
cargo run --release --locked --no-default-features -- --memory --file examples/quickstart.sql
```

| Goal | Command |
| --- | --- |
| Run the browser app | `cargo run --release --locked --no-default-features --features web --bin OxiginWeb` |
| Run the desktop app | `cargo run --release --locked --bin OxiginStudio` |
| Build all three applications | `cargo build --release --locked` |
| Run the test suite | `cargo test --release --locked` |
| Browse the Rust API locally | `cargo doc --locked --no-default-features --no-deps --lib --open` |

## Explore the engine

| What you want to do | Guide | Code |
| --- | --- | --- |
| Understand transactions, locks and recovery | [How a query runs](docs/Architecture.md) | [Database](src/lib.rs) · [Write-ahead log](src/wal.rs) |
| Import CSV and profile columns | [Type inference and limits](ANALYTICS.md) | [Run a profile](examples/profile.rs) |
| Store JSON or expire a session key | [Documents and key-value API](MULTIMODEL.md) | [Product catalog](examples/catalog.rs) |
| Measure insert and query latency | [Workload and results](BENCHMARK.md) | [Benchmark harness](examples/benchmark.rs) |

OxiginDB implements its own SQL subset and local protocols. Existing MySQL, PostgreSQL, Redis and MongoDB drivers cannot connect directly. The engine allows concurrent reads and one writer per database. The web and TCP servers are intended for trusted local development.

## Community and credits

Created by **[Cosmic-Game-studios](https://github.com/Cosmic-Game-studios)**. Contributions are welcome. Read the [contributor guide](CONTRIBUTING.md), [report a bug](https://github.com/Cosmic-Game-studios/OxiginDB/issues/new/choose) or [disclose a security concern privately](SECURITY.md).

OxiginDB is available under the [MIT License](LICENSE). You may use, modify and distribute it commercially. Keep the copyright and permission notices with copies or substantial portions of the software. The license includes warranty and liability disclaimers. Dependencies retain their [own licenses](docs/THIRD_PARTY.txt).

[![CI status](https://github.com/Cosmic-Game-studios/OxiginDB/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/Cosmic-Game-studios/OxiginDB/actions/workflows/ci.yml) &nbsp; [Release history](CHANGELOG.md) · [Source](https://github.com/Cosmic-Game-studios/OxiginDB)
