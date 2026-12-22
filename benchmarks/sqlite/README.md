# OxiginDB and SQLite on two indexed reads

This experiment asks two specific questions. How long does it take to fetch one sensor reading by primary key? How long does it take to count all readings from one sensor? Both databases run inside the same Rust process, with a single reader, warm data and no concurrent writers.

[0.3.0 results](results-0.3.0.csv) · [0.1.1 results](results-0.1.1.csv) · [0.1.0 results](results.csv) · [Rust source](src/main.rs) · [OxiginDB benchmarks](../../BENCHMARK.md)

## Reproduce the comparison

Run this command from the repository root with a stable Rust toolchain and a C compiler for the bundled SQLite library.

```sh
cargo run --release --locked --manifest-path benchmarks/sqlite/Cargo.toml
```

This separate Cargo project uses OxiginDB as a local library without the desktop or web features. Only this test project depends on SQLite. The program creates temporary databases and removes them on normal exit. Output lines starting with `#` describe the environment, query plans and medians. The remaining lines form the CSV.

## 0.3.0 Pre-Preview results

The same Windows x64 setup produced the following medians in a development build. Other builds and checks ran on the host during parts of the experiment. Read each pair as an observation of that run. **This experiment uses the Classic engine** for file-backed tests. It does not measure Paged, write latency, startup, or PostgreSQL performance.

| Storage | Query | SQL mode | OxiginDB (µs) | SQLite (µs) |
| --- | --- | --- | ---: | ---: |
| Memory | Point lookup | prepared | 0.256 | 0.247 |
| Memory | Point lookup | literal | 0.629 | 1.384 |
| Memory | Indexed count | prepared | 0.305 | 1.474 |
| Memory | Indexed count | literal | 1.186 | 3.256 |
| File | Point lookup | prepared | 0.341 | 128.288 |
| File | Point lookup | literal | 0.640 | 128.208 |
| File | Indexed count | prepared | 0.463 | 122.158 |
| File | Indexed count | literal | 0.947 | 119.805 |
| File, exclusive | Point lookup | prepared | 0.167 | 0.227 |
| File, exclusive | Point lookup | literal | 0.501 | 1.038 |
| File, exclusive | Indexed count | prepared | 0.503 | 1.450 |
| File, exclusive | Indexed count | literal | 0.916 | 2.586 |

SQLite completed the prepared in-memory point lookup slightly faster. OxiginDB answered indexed counts faster on these data. The default SQLite file configuration permits sharing between processes, while Classic holds an exclusive file lock. The smaller differences in the exclusive configuration illustrate why the default file results should not be generalized.

## 0.1.1 Pre-Preview results

The new run used the same release profile, Rust 1.99.1, SQLite 3.54.1 via `rusqlite 0.43.0` and an AMD Ryzen 7 9700X on Windows x64. These are medians of eight batch averages. Times vary with machine load. For a direct comparison between OxiginDB releases, see the [alternating runs](../../BENCHMARK.md) instead of comparing SQLite runs from different days.

| Storage | Query | SQL mode | OxiginDB (µs) | SQLite (µs) |
| --- | --- | --- | ---: | ---: |
| Memory | Point lookup | prepared | 0.522 | 0.377 |
| Memory | Point lookup | literal | 1.206 | 1.552 |
| Memory | Indexed count | prepared | 0.496 | 2.222 |
| Memory | Indexed count | literal | 1.169 | 3.691 |
| File | Point lookup | prepared | 0.412 | 117.311 |
| File | Point lookup | literal | 0.799 | 112.389 |
| File | Indexed count | prepared | 0.461 | 127.316 |
| File | Indexed count | literal | 1.196 | 127.276 |
| File, exclusive | Point lookup | prepared | 0.457 | 0.232 |
| File, exclusive | Point lookup | literal | 0.887 | 1.135 |
| File, exclusive | Indexed count | prepared | 0.475 | 1.592 |
| File, exclusive | Indexed count | literal | 1.020 | 2.864 |

On this run OxiginDB handled prepared counts in memory in about 22% of SQLite’s time. SQLite completed prepared primary-key lookups in memory in about 72% of OxiginDB's time. The large gap in the default file configuration shrank dramatically with exclusive locking and a larger cache. Treat that gap as specific to this Windows test environment.

## 0.1.0 Pre-Preview results

The sample used [OxiginDB v0.1.0 Pre-Preview](https://github.com/Cosmic-Game-studios/OxiginDB/tree/b6088d38f270d95b9905675d4ee7a8786ab734da), SQLite 3.54.1 bundled with `rusqlite 0.43.0`, Rust 1.99.1 and the release profile on Windows x64, AMD Ryzen 7 9700X. The table shows the **median of eight batch averages**, in microseconds per query. Lower is faster. These values describe one machine and are not latency percentiles for individual requests.

| Storage | Query | SQL mode | OxiginDB (µs) | SQLite (µs) |
| --- | --- | --- | ---: | ---: |
| Memory | Point lookup | prepared | 0.780 | 0.211 |
| Memory | Point lookup | literal | 1.075 | 1.030 |
| Memory | Indexed count | prepared | 0.397 | 1.437 |
| Memory | Indexed count | literal | 0.757 | 2.686 |
| File | Point lookup | prepared | 0.961 | 73.931 |
| File | Point lookup | literal | 1.087 | 75.888 |
| File | Indexed count | prepared | 0.578 | 70.930 |
| File | Indexed count | literal | 0.933 | 75.464 |
| File, exclusive | Point lookup | prepared | 0.880 | 0.218 |
| File, exclusive | Point lookup | literal | 1.011 | 1.024 |
| File, exclusive | Indexed count | prepared | 0.578 | 1.414 |
| File, exclusive | Indexed count | literal | 0.917 | 2.590 |

In memory, OxiginDB was faster at indexed counts. SQLite was faster at prepared point lookups. SQLite’s file results changed substantially under exclusive locking with a larger cache. The default file measurements are particularly sensitive to the local Windows file system and execution environment.

## How to read the file results

OxiginDB keeps its tables and indexes in memory and holds the database file lock until close. SQLite uses its own page cache and locking strategy. Each read runs outside an explicit transaction, so file-lock overhead can affect SQLite in particular. These measurements include differences in each Rust API and how it returns results.

- **Memory** uses a private in-memory database for each engine.
- **File** uses a new local file per engine with default settings.
- **File, exclusive** repeats the test with SQLite [exclusive locking](https://www.sqlite.org/pragma.html#pragma_locking_mode) and a [suggested page cache](https://www.sqlite.org/pragma.html#pragma_cache_size) of 32 MiB. OxiginDB uses the same file settings as above. The two SQLite settings change together, so this test cannot separate their individual effects.

The comparison excludes startup, loading, writes, durability, network latency, memory consumption and contention. It says nothing about the relative performance of server databases such as PostgreSQL or MySQL.

## Workload

Both engines receive identical SQL to create a table of 100,000 rows. IDs run from 0 to 99,999. Each row has `sensor = id % 997` and `val = (id * 17 + 3) % 4096`.

```sql
CREATE TABLE readings (id INTEGER PRIMARY KEY, sensor INTEGER NOT NULL, val INTEGER NOT NULL);
CREATE INDEX by_sensor ON readings(sensor);

SELECT val FROM readings WHERE id = ?;
SELECT COUNT(*) FROM readings WHERE sensor = ?;
```

- **Point lookup** always returns one integer for an existing primary key.
- **Indexed count** returns 100 or 101. OxiginDB can read the number of matching row IDs from its [secondary index](../../src/query.rs). SQLite uses a covering index for this query.
- **Prepared** reuses a statement within a batch. OxiginDB binds the argument to a parsed statement on each execution. SQLite reuses its compiled statement.
- **Literal** sends SQL text with the integer already substituted, with parsing included in each query. String generation happens before timing.

Each pair of runs uses the same deterministic sequence of keys sampled with replacement. A batch starts with 5,000 warm-up reads, followed by 50,000 timed reads. The program times the whole batch, including result extraction and an assertion against an independently computed integer for every query. It divides elapsed time by 50,000. The engines alternate which one goes first across eight rounds. Data generation, index creation, initial preparation and plan inspection happen outside the measured interval.
