# Paged and Classic storage under the same SQL workload

On a dataset with 192 MiB of text, **Paged with a 4 MiB cache reached a median peak working set of 9.90 MiB** across six fresh readers. Classic reached 240.92 MiB. Paged reopened the file and returned an unfiltered integer sum faster. Classic used less disk space and finished the indexed range lookup and filtered sum faster.

[Raw measurements](results.csv) · [Rust workload](../../examples/paged_lab.rs) · [Windows sampler](measure.ps1)

## Reader memory and file size

Each cell is the median of six fresh reader processes for that configuration. All sizes use MiB (1,048,576 bytes). Process peaks include reopening, counting, fetching 32 rows, summing the reading column twice and closing.

| Metric (MiB) | Classic | Paged, 4 MiB cache | Paged, 16 MiB cache |
|---|---:|---:|---:|
| Peak working set through reopen | 239.22 | 4.70 | 4.71 |
| Peak working set through range lookup | 239.38 | 5.15 | 5.16 |
| Peak working set through unfiltered sum | 240.92 | 5.15 | 5.16 |
| Peak working set through filtered sum | 240.92 | 9.63 | 25.20 |
| Peak working set through close | 240.92 | 9.90 | 25.46 |
| Sampled peak private bytes through close | 244.21 | 5.48 | 21.42 |
| File length after close | 199.77 | 274.03 | 274.03 |

The Classic file was 209,474,548 bytes. Both Paged files measured 287,342,592 bytes after setup and 287,338,496 bytes after the first reader closed them.

## Reader timings

| Stage | Classic | Paged, 4 MiB cache | Paged, 16 MiB cache |
|---|---:|---:|---:|
| Reopen (ms) | 144.98 | 0.89 | 0.85 |
| Count after restart (µs) | 33.70 | 96.55 | 91.50 |
| Primary key range, 32 full rows (µs) | 53.90 | 199.00 | 202.80 |
| Unfiltered sum (µs) | 2,905.25 | 41.20 | 39.25 |
| Filtered sum (µs) | 18.75 | 179,787.70 | 204,738.00 |
| Close (ms) | 38.93 | 1.42 | 2.84 |

These are per-stage medians, computed as the mean of the middle two observations. All 18 readers returned a count of 196,608, the expected page and 402,554,880 for both sums. Both engines used an index range for the page.

The two engines took different paths for the sums. Classic replayed the file on open and built column statistics during the first sum. The second query could reuse those statistics because every reading met the filter. Paged read a maintained integer total for the first sum. The filter forced a full table scan for the second, taking 179.79 ms with the smaller cache and 204.74 ms with the larger cache. This single pass gave the larger cache little opportunity for reuse. The results do not establish which cache size works best for repeated queries.

## Setup

These are single observations from separate processes, including data generation. Treat them as context for the read experiment.

| Configuration | Time (ms) | Peak working set (MiB) | Sampled peak private bytes (MiB) |
|---|---:|---:|---:|
| Classic | 833.53 | 247.22 | 246.92 |
| Paged, 4 MiB cache | 2,172.88 | 11.13 | 6.75 |
| Paged, 16 MiB cache | 2,007.79 | 27.52 | 23.36 |

## What was measured

The measurements used a development build of OxiginDB on Windows x64 with 16 logical processors, Rust 1.99.1 (MSVC) and PowerShell 7.7. The same release executable ran every configuration with default features disabled. Its SHA-256 was `01568215e0591ff7ab56b55ab078b11c57fa70daf643960ee4c1f48237ff3578`.

Each configuration starts with a new database file. The Rust example inserts 196,608 rows with consecutive integer primary keys starting at zero. Each row contains an integer reading and 1,024 deterministic ASCII letters. The text alone occupies exactly **192 MiB** before storage overhead. The two Paged runs set their cache budget at creation and again on reopen. The runner checks the actual storage mode and configured cache size on each connection.

The three setup processes each create one table and issue 768 inserts of 256 rows each. Each insert is a separate transaction. The setup timer includes opening, generating the data, parsing SQL, inserting, checking affected row counts and closing. The CSV records one setup observation per mode in round zero.

Six subsequent rounds run each mode in a new process. Each of the six possible orders occurs once. Every reader reopens the corresponding file, runs the following queries once in order, and closes the handle.

```sql
SELECT COUNT(*) FROM readings;
SELECT id, reading, payload FROM readings
WHERE id >= 180000 AND id < 180032 ORDER BY id LIMIT 32;
SELECT SUM(reading) FROM readings;
SELECT SUM(reading) FROM readings WHERE reading >= 0;
```

The runner verifies the row count, all 32 IDs, readings and payloads, and both sums. The first sum has no predicate. The second filters an unindexed field. Every generated reading is nonnegative, so both results must be identical. In the CSV, the `sum` stage records the first query and the `scan` stage records the second. The `checked` field holds the validated count, page length or sum.

Each SQL timer covers `Database::execute`, including parsing and result construction. Assertions and reporting happen after each timer stops. The reopen timer measures the database open call only. No separate warm-up queries run. The two sums always execute in the same order, so the filtered query may benefit from work done by the first.

## Reading the counters

The PowerShell sampler launches a standalone release executable for every run. Only the child process contributes to the memory counters. The runner waits after each stage until the sampler reads the counters. These waits are outside the Rust timers.

- `peak_working_set_bytes` is the Windows high-water mark for resident memory, including shared pages. `working_set_bytes` is the current working set.
- `private_bytes` is private committed memory at the stage boundary. `sampled_peak_private_bytes` is the largest observed value so far. The sampler requests a reading every 5 ms while the runner works and at each boundary. Scheduling can delay samples and short peaks can be missed.
- `peak_paged_bytes` records the separate Windows counter reported by `Process.PeakPagedMemorySize64`. It does not measure disk traffic.
- Peaks and sample counts are cumulative within a process. For each reader the `close` row includes all six stages. The `file_bytes` column gives the logical file length at that stage, which can differ from the physical space allocated on disk.

The configured page cache covers only part of the process. Runtime code, transaction buffers, indexes, query results and other allocations also use memory. The system file cache is separate and remains enabled. A fresh process has no previous OxiginDB handle or in-process cache, but file pages can already be in RAM. The experiment measures one process at a time on one host with one fixed data distribution. It does not establish a total memory limit or predict disk latency, concurrent workloads or larger result sets.

## Repeat on Windows

Use PowerShell 7.2 or newer from the repository root with Rust installed. Allow several GiB of free space for the build and three temporary databases.

```powershell
cargo test --locked --release --no-default-features --example paged_lab --target-dir target
if ($LASTEXITCODE) { throw 'Small Paged fixture failed' }
cargo build --locked --release --no-default-features --example paged_lab --target-dir target
if ($LASTEXITCODE) { throw 'Benchmark build failed' }
$csv = ./benchmarks/paged/measure.ps1
Import-Csv -LiteralPath $csv | Where-Object stage -eq 'close'
```

Pass `-Executable` to select another build path and `-WorkRoot` to select an existing scratch directory. The script creates a unique subdirectory, copies the executable there and prints the path to its new CSV. It deletes only the three generated fixtures after a successful run. Use `-KeepFixtures` to retain those files.
