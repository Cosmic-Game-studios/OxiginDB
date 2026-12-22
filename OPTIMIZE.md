# Automatic indexes

[Paged](PAGED.md) maintains its primary and explicit secondary indexes on disk across restarts. It also maintains exact column counts and integer sums as rows change. Read-only scans never create a persistent secondary index.

Classic and in-memory databases learn from repeated selective table scans while a database is open. It requires no migration, maintenance job or additional files. Automatic indexes disappear on close. User-defined indexes keep their usual durability and constraint behavior.

## What triggers an index

Consider a table of 100,000 readings from 1,000 sensors. Each of these queries returns about 100 rows.

```sql
SELECT id, val FROM readings WHERE sensor = 42;
SELECT id, val FROM readings WHERE sensor = 15;
SELECT id, val FROM readings WHERE sensor = 87;
SELECT id, val FROM readings WHERE sensor = 42;
EXPLAIN SELECT id, val FROM readings WHERE sensor = 42;
```

In an otherwise idle database, the first three complete scans train the optimizer on the column. The fourth eligible query builds the index synchronously. That query pays for construction, and subsequent queries can reuse the index for other keys. The plan shows `Adaptive Index Seek → Filter`. `EXPLAIN` only inspects the available plan.

- Tables must have 1,024 to 1,048,576 rows. Each of three complete scans on the same column must match at most one row in sixteen. A broader scan resets that column's training count. An early stop from `LIMIT` does not count as a complete scan.
- Eligible filters are standalone column equality against a literal or bound parameter, including the reversed comparison, and `column IS NULL`. The usual SQL null rules still apply. A comparison with `= NULL` returns no rows.
- Existing indexes and primary-key traversal for ordered pages take precedence. Joins, compound filters and writes use their usual execution paths. A key with more than one candidate in sixteen rows falls back to a scan even when its column has an automatic index.
- Each table tracks up to eight candidate columns and keeps up to two active indexes until a mutation or close. All open databases in one process share a 64 MiB limit on index entries. Each entry holds a randomized hash and row ID in 16 bytes. This limit excludes metadata, allocator overhead, the original rows and query results.
- Every candidate row is checked against the SQL predicate before projection, grouping or pagination. Candidate IDs follow the same order as a table scan. Concurrent readers can fall back to scanning while another query builds an index.

An update invalidates affected columns. Inserts, deletes and index changes reset table-level training and automatic indexes. Undo also discards indexes built against uncommitted changes. This favors read-heavy workloads. For a lookup column that needs predictable latency immediately after opening or writing, use an explicit `CREATE INDEX`.

## Inspect active indexes

`Database::optimization_stats()` returns a list of `oxigindb::optimize::OptimizationInfo` records in table and column order. Each record contains `table`, `column`, `rows` and `hits`. The row count describes the table at construction. Hits count queries that used the automatic index, including lookups with no matching rows. The counters reset with each index.

## Reproduce the comparison

```sh
cargo test --release --locked --no-default-features --lib optimize::tests::adaptive_benchmark -- --ignored --nocapture
```

This benchmark uses the same prepared query and sequence of 256 keys in both passes on a 100,000-row in-memory database. Each query returns about 100 rows. The first pass clears training outside each timed interval to force a scan. The second warms the column, measures the first indexed lookup including construction separately, then times the same 256 keys. It checks every result outside the timed interval.

Five consecutive Windows x64 release runs on this machine produced the following results. Each row represents a full pass over 256 keys.

| Run | Scan p50 (µs) | Scan p95 (µs) | Build and first lookup (ms) | Warm p50 (µs) | Warm p95 (µs) |
| --- | ---: | ---: | ---: | ---: | ---: |
| 1 | 441.5 | 886.5 | 3.2150 | 11.5 | 13.0 |
| 2 | 545.7 | 1192.5 | 3.3594 | 23.7 | 29.1 |
| 3 | 457.8 | 1103.1 | 3.5028 | 11.7 | 15.0 |
| 4 | 319.8 | 391.8 | 4.3901 | 23.5 | 32.8 |
| 5 | 635.2 | 2641.0 | 3.1377 | 11.4 | 12.6 |

The median of the five p50 values was 457.8 µs per scan and 11.7 µs per warm lookup. The median for construction with the first lookup was 3.36 ms. This comparison covers a specific repeated read within 0.2.0. CPU load, table size, key distribution and write frequency can change the outcome. The [broader benchmark](BENCHMARK.md) also covers file-backed databases and user-defined indexes.
