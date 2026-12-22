# OxiginDB benchmarks

For 0.5.0, see [twelve SQL query workloads](benchmarks/query/README.md) with six paired runs, [per-run times and plans](benchmarks/query/results.csv) and [correctness arguments](docs/QueryOptimizer.md). To repeat the current build's checks, run `cargo run --release --locked --no-default-features --example query_bench`.

For 0.4.0, see [read and write latency at one, four and eight clients](benchmarks/contention/README.md). The report includes the raw results, per-request percentiles, commits and a separate shared snapshot test.

See the [0.3.0 Classic comparison](benchmarks/engine/README.md), [Paged memory and restart tests](benchmarks/paged/README.md) and [SQLite microbenchmarks](benchmarks/sqlite/README.md). The original harness below uses Classic.

The [benchmark](examples/benchmark.rs) measures the embedded Rust API on a file-backed database. It covers inserts, log replay, point lookups, secondary indexes and concurrent readers. Queries run in the same process as the database, with the working set in memory.

## Run locally

From the repository root, run the following command with a Rust toolchain compatible with [Cargo.toml](Cargo.toml).

```sh
cargo run --release --locked --no-default-features --example benchmark
```

The program runs three trials. Each trial creates a database in a new temporary directory, checks the results and removes the directory on normal exit. No server or existing database is required. A failed query or assertion stops the run.

For a repeatable comparison, keep the Rust toolchain, build profile, temporary storage and background load consistent. Record the source revision, `rustc -Vv` output and all three trials. Check the printed query plans before comparing timings.

## Automatic indexes in 0.2.0 Pre-Preview

The current example checks three sensor query plans. The scan control adds `AND 1=1` to keep the predicate outside automatic indexing. Evaluating this extra expression costs time. Use the [isolated benchmark](OPTIMIZE.md) for a comparison with identical prepared SQL, including the cost of constructing the automatic index.

```sh
cargo test --release --locked --no-default-features --lib optimize::tests::adaptive_benchmark -- --ignored --nocapture
```

## Historical comparison of 0.1.1 and 0.1.0 Pre-Preview

The two versions ran in five pairs on the same Windows x64 machine with an AMD Ryzen 7 9700X and Rust 1.99.1. Each pair alternated which build ran first. Each executable ran the same historical harness three times per pair. All result checks passed. The values below are medians across the resulting 15 trials per build. P50 and P95 columns summarize each trial separately before taking the median. [Download all 30 trials](benchmarks/pre-preview-0.1.1.csv).

| Read workload | 0.1.0 | 0.1.1 |
| --- | ---: | ---: |
| Prepared primary-key lookup, P50 / P95 (µs) | 0.8 / 1.1 | 0.4 / 0.6 |
| Primary-key lookup with SQL text, P50 / P95 (µs) | 1.2 / 1.8 | 0.9 / 1.4 |
| Sensor filter by full scan, P50 / P95 (µs) | 829.0 / 1,222.3 | 525.2 / 640.3 |
| Sensor filter by index, P50 / P95 (µs) | 18.2 / 24.0 | 15.8 / 22.5 |
| One reader (queries/s) | 809,170 | 1,099,794 |
| Four readers combined (queries/s) | 2,488,187 | 3,263,825 |

| Write and recovery workload | 0.1.0 | 0.1.1 |
| --- | ---: | ---: |
| Insert 100,000 rows in one commit (ms) | 67.58 | 67.88 |
| Single-row insert, P50 / P95 (µs) | 58.0 / 126.8 | 48.1 / 116.6 |
| Build secondary index (ms) | 7.48 | 7.80 |
| Reopen and replay log (ms) | 57.00 | 58.64 |
| File size after bulk load (bytes) | 5,451,185 | 5,451,185 |

At the timer resolution of this run, prepared point reads took about half the time and four-reader throughput rose by 31%. The secondary index build and reopen times were slightly higher. Small differences can be noise. The benchmark excludes process startup and network overhead. To repeat the comparison, run the command above from each release tag, alternating which version goes first across five pairs. The [SQLite comparison](benchmarks/sqlite/README.md) uses a separate workload and timing method.

## Original 0.1.0 sample results

All three trials passed on Windows with OxiginDB `0.1.0-pre-preview` and Rust `1.99.1` using the release profile. The database file measured 5,451,185 bytes after table creation and the bulk insert in every trial.

| Operation | Trial 1 | Trial 2 | Trial 3 |
|---|---:|---:|---:|
| Insert 100,000 rows in one commit (ms) | 62.11 | 63.59 | 61.56 |
| Reopen and replay the log (ms) | 54.68 | 53.80 | 53.76 |
| Build the secondary index (ms) | 7.42 | 6.13 | 7.26 |
| One reader (queries/s) | 897,147 | 947,767 | 875,819 |
| Four readers combined (queries/s) | 2,595,852 | 2,579,846 | 2,440,787 |

Each latency cell shows **P50 / P95 in microseconds**. The benchmark sorts the samples within each trial and takes the value at the one-based rank `ceil(sample_count × percentile / 100)`.

| Operation | Trial 1 | Trial 2 | Trial 3 |
|---|---:|---:|---:|
| Primary key, SQL text | 1.2 / 1.8 | 1.2 / 1.5 | 1.1 / 1.4 |
| Primary key, prepared statement | 0.8 / 1.0 | 0.8 / 1.0 | 0.9 / 1.1 |
| Sensor filter, table scan | 869.8 / 1,266.4 | 757.8 / 1,132.8 | 806.6 / 1,274.2 |
| Sensor filter, index seek | 19.7 / 26.1 | 14.3 / 16.9 | 17.4 / 21.9 |
| Single-row insert with commit | 42.6 / 161.5 | 46.8 / 185.4 | 65.6 / 200.1 |

For the sensor filter, each query returned 100 of 100,000 rows. The median of the three P50 values was **806.6 µs** with a table scan and **17.4 µs** with an index seek. Building the index took a median of **7.26 ms**. Different filter selectivity, storage, cache state and system load can change these results.

## What each trial measures

The harness uses `std::time::Instant` for elapsed time. Individual timings exclude SQL string generation and result validation. They include planning, execution and result construction, plus parsing for SQL text. Write timings include appending to the [write-ahead log](src/wal.rs) and calling `sync_all`.

1. **Bulk insert and recovery.** One multi-row `INSERT` writes IDs 0 through 99,999 into a table with an integer primary key. Each row has `sensor = id % 1000`, `val = (id * 17 + 3) % 4096` and `status = 'ok'`. The timer starts after table creation. The harness closes the database, times reopening it, then verifies the row count. The operating system's file cache stays enabled.
2. **Point lookups.** Two passes use the same fixed-seed sequence of IDs, each with 500 warm-up queries and 10,000 timed queries. The first passes SQL text to `Database::execute`. The second prepares `SELECT val FROM readings WHERE id = ?` once before timing and binds an integer on each call. The [prepared statement](src/prepared.rs) reuses the parsed syntax tree. Both passes check every returned value.
3. **Secondary index.** Each pass runs eight warm-up queries and 128 timed queries of the form `SELECT id, val FROM readings WHERE sensor = 42`. The sensor IDs vary in the same order across passes. In 0.2.0 the scan control adds the extra condition described above. A second pass lets the automatic index warm up. The program then times `CREATE INDEX by_sensor ON readings(sensor)` and runs the final pass with the explicit index. It checks every measured plan and sorts and validates every result after timing.
4. **Read throughput.** One thread executes 100,000 primary-key queries. Four threads then split the same 100,000 queries evenly against one shared database. Both runs use SQL text. The elapsed time includes thread startup, result checks and joining the threads. No writes run concurrently.
5. **Individual commits.** With both indexes in place, the benchmark inserts 32 more rows in separate transactions. After reopening the database again, it checks the row count and retrieves the last inserted row through a sensor filter. With 32 samples, P95 is the second-largest observation.

These measurements cover a fixed workload on one system. They exclude networking, client serialization, UI rendering and mixed read/write contention.
