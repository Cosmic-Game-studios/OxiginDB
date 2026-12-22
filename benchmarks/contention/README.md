# Paged database latency under contention

[Per-run distributions](results.csv) · [Rust workload](../../examples/contention.rs) · [Comparison script](compare.ps1)

With eight clients, **v0.4.0 handled 5.11× as many primary key reads and 4.23× as many inserts per second** as v0.3.0 in this test. The 99th percentile for a read fell from 532.5 to 17.9 µs. Single-client inserts regressed, and readers sharing the database with writers waited longer.

Both versions ran the same prepared SQL against new Paged files. All 144 databases passed verification after reopening. The figures below summarize 1,327,104 timed calls over six pairs of runs. The baseline ran first in odd pairs and the candidate ran first in even pairs. Each process tested reads, inserts, updates and mixed traffic in that order, with one, four and then eight clients per workload.

## Throughput

Rates are the medians of six observations per build. The ratio divides the v0.4.0 rate by the v0.3.0 rate before rounding. The last column counts pairs in which v0.4.0 completed more operations per second.

| Workload | Clients | v0.3.0 ops/s | v0.4.0 ops/s | Ratio | Higher in v0.4.0 |
|---|---:|---:|---:|---:|---:|
| Read | 1 | 106,987 | 148,663 | 1.39× | 6/6 pairs |
| Read | 4 | 157,431 | 389,156 | 2.47× | 6/6 pairs |
| Read | 8 | 159,298 | 813,503 | 5.11× | 6/6 pairs |
| Insert | 1 | 2,409 | 1,624 | 0.67× | 1/6 pairs |
| Insert | 4 | 1,870 | 4,865 | 2.60× | 6/6 pairs |
| Insert | 8 | 1,851 | 7,841 | 4.23× | 6/6 pairs |
| Update | 1 | 2,413 | 2,260 | 0.94× | 3/6 pairs |
| Update | 4 | 2,249 | 4,424 | 1.97× | 6/6 pairs |
| Update | 8 | 2,266 | 6,744 | 2.98× | 6/6 pairs |
| Mixed | 1 | 8,508 | 7,700 | 0.91× | 3/6 pairs |
| Mixed | 4 | 8,154 | 14,031 | 1.72× | 6/6 pairs |
| Mixed | 8 | 8,422 | 24,041 | 2.85× | 6/6 pairs |

Throughput increased in every pair for all workloads at four and eight clients. Single-client reads also improved in all six pairs. With one writer, insert throughput fell by about 33%, with v0.4.0 behind in five of six pairs. The single-client update and mixed results had lower medians and split evenly across pairs.

## Latency of individual operations

Each cell shows **v0.3.0 → v0.4.0**. Each number is the median of the six corresponding per-run statistics. For example, the maximum column gives the median of six per-run maxima. It can hide an unusually slow run. The longest single eight-client insert across all six runs took 599.94 ms on v0.3.0 and 83.47 ms on v0.4.0.

| Workload | Clients | Mean (µs) | P50 (µs) | P95 (µs) | P99 (µs) | Maximum (ms) |
|---|---:|---:|---:|---:|---:|---:|
| Read | 1 | 9.1 → 6.6 | 8.4 → 6.4 | 12.3 → 8.9 | 13.2 → 9.3 | 0.06 → 0.03 |
| Read | 4 | 23.4 → 10.0 | 12.1 → 9.7 | 66.3 → 12.1 | 154.4 → 17.3 | 1.86 → 0.13 |
| Read | 8 | 47.3 → 9.6 | 12.0 → 9.4 | 188.2 → 11.5 | 532.5 → 17.9 | 2.52 → 0.07 |
| Insert | 1 | 414.6 → 615.0 | 393.1 → 554.7 | 556.9 → 875.5 | 724.8 → 1,128.8 | 2.54 → 29.71 |
| Insert | 4 | 1,843.1 → 810.7 | 494.5 → 865.5 | 6,216.4 → 1,144.1 | 22,944.8 → 1,584.1 | 120.85 → 3.09 |
| Insert | 8 | 3,764.9 → 1,019.3 | 452.9 → 1,036.5 | 14,746.2 → 1,402.6 | 69,481.6 → 1,600.4 | 303.78 → 2.62 |
| Update | 1 | 415.9 → 444.3 | 371.1 → 378.1 | 641.9 → 651.7 | 789.8 → 839.6 | 2.12 → 2.24 |
| Update | 4 | 1,536.2 → 891.2 | 387.6 → 912.2 | 1,481.6 → 1,255.4 | 17,202.0 → 1,469.8 | 346.10 → 2.87 |
| Update | 8 | 2,728.5 → 1,167.0 | 431.8 → 1,078.3 | 723.4 → 1,488.0 | 39,896.4 → 1,800.6 | 740.96 → 2.14 |
| Mixed | 1 | 119.3 → 129.6 | 13.5 → 13.1 | 464.4 → 503.7 | 645.7 → 643.4 | 19.84 → 23.51 |
| Mixed | 4 | 493.9 → 285.3 | 18.7 → 29.0 | 2,076.6 → 1,145.2 | 2,703.2 → 1,368.0 | 20.47 → 2.24 |
| Mixed | 8 | 954.4 → 333.4 | 18.8 → 34.9 | 4,159.0 → 1,247.4 | 4,817.1 → 1,429.4 | 6.14 → 2.51 |
| Mixed reads | 1 | 12.3 → 12.1 | 9.9 → 9.0 | 22.8 → 25.3 | 29.9 → 31.9 | 0.07 → 0.07 |
| Mixed reads | 4 | 18.6 → 26.8 | 14.5 → 22.2 | 37.9 → 63.0 | 52.7 → 94.9 | 0.13 → 0.50 |
| Mixed reads | 8 | 18.5 → 33.6 | 14.3 → 25.9 | 37.7 → 76.9 | 51.3 → 141.7 | 0.15 → 0.68 |
| Mixed updates | 1 | 439.7 → 482.3 | 370.7 → 433.6 | 626.1 → 620.8 | 807.1 → 845.7 | 19.84 → 23.51 |
| Mixed updates | 4 | 1,919.6 → 1,056.3 | 1,759.4 → 966.4 | 2,621.3 → 1,346.7 | 3,246.0 → 1,557.9 | 20.47 → 2.24 |
| Mixed updates | 8 | 3,762.2 → 1,216.3 | 3,583.4 → 1,136.4 | 4,742.8 → 1,413.0 | 5,297.1 → 1,895.8 | 6.14 → 2.51 |

Eight-client writes show why several percentiles matter. Median insert latency rose from 452.9 to 1,036.5 µs, while P99 fell from 69.48 to 1.60 ms. The P99 improvement held in all six pairs for inserts. Update P99 varied sharply between runs and improved in only three pairs, even though its median across runs was lower. Update P50 and P95 both rose at eight clients.

The mixed results separate readers and writers. At eight clients the P99 for mixed updates fell from 5.30 ms to 1.90 ms. The P99 for mixed reads rose from 51.3 to 141.7 µs, a regression in every pair despite the higher overall throughput.

## Storage commits

The counters below are per-run medians. A half unit means the middle two observations averaged to a fraction. Shared commits are included in total commits. For example, with eight clients, v0.4.0 committed 3,072 update requests in a median of 692 storage commits.

| Workload | Clients | Write requests | v0.3.0 commits | v0.4.0 commits | v0.4.0 shared commits |
|---|---:|---:|---:|---:|---:|
| Insert | 1 | 3,072 | 3,072 | 3,072 | 0 |
| Insert | 4 | 3,072 | 3,072 | 1,258 | 619 |
| Insert | 8 | 3,072 | 3,072 | 695.5 | 357.5 |
| Update | 1 | 3,072 | 3,072 | 3,072 | 0 |
| Update | 4 | 3,072 | 3,072 | 1,264.5 | 674.5 |
| Update | 8 | 3,072 | 3,072 | 692 | 391.5 |
| Mixed | 1 | 1,536 | 1,536 | 1,536 | 0 |
| Mixed | 4 | 1,536 | 1,536 | 768 | 384 |
| Mixed | 8 | 1,536 | 1,536 | 385 | 341.5 |

## What each client does

Each case starts with a new Paged file and a 16 MiB page cache. The fixture contains 16,384 items with consecutive integer primary keys starting at zero, an integer quantity and a short text label. One, four or eight worker threads share a single `Arc<Database>` and the same prepared statements.

```sql
CREATE TABLE items(id INT PRIMARY KEY, qty INT, label TEXT);
SELECT qty, label FROM items WHERE id = ?;
INSERT INTO items VALUES (?, ?, ?);
UPDATE items SET qty = ? WHERE id = ?;
```

| Case | Measured requests per run | Key pattern |
|---|---:|---|
| Read | 24,576 | Deterministic primary key hits across the seeded rows. Each call returns one quantity and label. |
| Insert | 3,072 | Each client generates a disjoint sequence of new IDs. The sequences interleave above the seeded range. |
| Update | 3,072 | Each statement changes the quantity on a different row, addressed by a permutation of the seeded primary keys. |
| Mixed | 6,144 | Each client reads three times and updates once per four calls, with staggered starts. Reads use the lower half of the keys. Updates use distinct keys in the upper half. |

The request counts are totals across all clients. Each client handles an equal share. Each case first issues 256 additional warm-up requests using the same workload and cache. The measured phase uses fresh workers with preallocated sample buffers. All workers wait at a barrier before the clock starts. Each issues one synchronous call at a time without think time, retries or application batching.

### Durability and correctness

Each insert or update is an independent autocommit request. Both builds use file-backed Paged storage with the default immediate commit durability. The runner never requests relaxed durability. The measured interval includes waiting for the storage commit before the write returns.

The CSV records the change in each OxiginDB counter during the timed phase. `transactions` counts successful write requests, `syncs` counts storage commits and `grouped_syncs` counts commits serving multiple requests. In v0.3.0 every write request gets a separate commit. In v0.4.0 concurrent writers can prepare changes in parallel and share one commit. The benchmark does not instrument physical flushes at the device.

Every operation checks its result. Every write must affect one row. After the measured phase, the runner compares the number of committed transactions with the observed number of writes. It closes the database, opens the file again, verifies the count and sum of quantities, and checks every ID, quantity and label in primary key order, including warm-up writes. This checks persistence after a clean close. It does not simulate power loss.

### Timing and scope

- **Latency** starts immediately before `Prepared::execute` and stops on return. It includes parameter binding, queuing, execution and result materialization. Statement preparation, parameter construction and assertions are outside that timer.
- **Throughput** divides total completed operations by the wall interval from releasing the workers through the last worker's completion. The interval includes key generation and result checks. Thread creation, database setup, warm-up, reopening and final validation are outside it.
- **Percentiles** use the nearest rank across individual call durations from all workers in one case. The CSV preserves each run's mean, P50, P95, P99 and maximum in nanoseconds. The mixed workload also reports `mixed_read` and `mixed_update` as subsets of the same run. Those rows share the mixed case's elapsed time and commit counters. Do not add them to the mixed totals.

Overlapping prepared reads in v0.4.0 can share the work of acquiring the next committed view. A call arriving after the group closes needs a new view. The waiting strategy uses bounded spinning and occasional yields, so CPU availability may affect the results. This experiment does not measure CPU time or energy use.

The clients form a closed loop. A stalled worker cannot submit further operations while it waits, and the number of active workers drops as clients finish. A few very long waits can affect throughput and the mean without appearing in P99. The workload keeps a small dataset hot, avoids conflicting updates to the same key and bypasses network protocols. Results depend on scheduling, cache state and the storage device.

## Separate experiment with eight snapshot readers

The [snapshot example](../../examples/read_snapshot.rs) compares two ways of reading from a v0.4.0 development build. Neither path writes during the timed workload. Both execute the same prepared query, `SELECT qty FROM items WHERE id = ?`, and verify every result.

| Read path | Median lookups/s | Observed range across six runs |
|---|---:|---:|
| Fresh `Prepared::execute` calls | 709,676 | 677,369–748,821 |
| One shared `ReadSnapshot::query` view | 3,705,373 | 3,647,881–3,805,962 |

Pinning a snapshot for the full phase removes the need to acquire fresh views during the timed workload. It also changes what readers can see. The example verifies this after timing by pinning a view and changing the quantity for ID 17 to 900. The pinned view still returns 17 while a fresh call sees 900. Use a short-lived snapshot when all readers should see the same committed state. A long-lived view can delay page reclamation.

This experiment uses a separate executable and one hot Paged database with a 16 MiB cache. Eight threads each fetch 8,192 integer values from a total of 16,384 keys. Each key is visited four times per phase. Both paths warm up with 256 reads per worker. Six pairs then alternate the starting path in the same process. Timing starts at worker release, after the shared snapshot is acquired, and includes key generation and result checks. These numbers include neither concurrent writes nor the extra text field in the main benchmark. Compare the two rows only within this experiment.

[Snapshot results](read_snapshot.csv) include all twelve phases. Reproduce them with `cargo run --locked --release --no-default-features --example read_snapshot`.

## Build details

The main comparison uses commit `38c54e2dddf6e29e8c9c8e39d63d8c516705ebfc` from the `v0.3.0-pre-preview` tag and a working copy of `v0.4.0-pre-preview`. Both ran on Windows x64 with 16 logical processors and Rust 1.99.1 (MSVC). Both use locked Release builds with default features disabled. The host was available for other work during the test. The separate snapshot example used the same v0.4.0 library build as the main candidate.

| Input | SHA-256 |
|---|---|
| Identical `examples/contention.rs` files | `740a52abfea349629e568c0f877f51e23d4bdae471338e3fd68189579df48e12` |
| v0.3.0 executable | `2aa98cef7e2d89c3c35ce0b50a1558d67e103c17cf7abea5962aaa7cb75cd2bd` |
| v0.4.0 executable | `f7ff9c437c33d36cc9e7987a907c209da61522c64c0979fa65c6d0a8c9533b8b` |
| Snapshot example executable | `1aa1ab4b32c6df2673b48ba65dafbfac83c97732ab26675da511288b0aa0ddf2` |

## Reproduce on Windows

From the candidate source tree, use PowerShell 7.2 or newer and a Rust toolchain compatible with the lockfile. The commands export the baseline from the local Git tag and use exactly the same Rust example for both releases. Each executable is copied before building the other.

```powershell
$lab = Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $lab | Out-Null
git archive --format=zip --output="$lab/base.zip" v0.3.0-pre-preview
if ($LASTEXITCODE) { throw 'Baseline archive failed' }
Expand-Archive -LiteralPath "$lab/base.zip" -DestinationPath "$lab/base"
Copy-Item -LiteralPath examples/contention.rs -Destination "$lab/base/examples/contention.rs"
$flags = 'build','--locked','--release','--no-default-features','--example','contention'
cargo @flags --manifest-path "$lab/base/Cargo.toml" --target-dir "$lab/target"
if ($LASTEXITCODE) { throw 'Baseline build failed' }
Copy-Item -LiteralPath "$lab/target/release/examples/contention.exe" -Destination "$lab/old.exe"
cargo @flags --target-dir "$lab/target"
if ($LASTEXITCODE) { throw 'Candidate build failed' }
Copy-Item -LiteralPath "$lab/target/release/examples/contention.exe" -Destination "$lab/new.exe"
$csv = ./benchmarks/contention/compare.ps1 -Baseline "$lab/old.exe" -Candidate "$lab/new.exe" -WorkRoot $lab
Import-Csv -LiteralPath $csv | Where-Object clients -eq '8'
```

For a quick correctness check, run either executable with `--smoke`. This reduces each case to 256 measured calls. The comparison script always uses the full workload. It creates a new scratch directory, copies both binaries, prints their SHA-256 hashes and returns the path of a fresh CSV.
