# OxiginDB engine comparison

The v1 development snapshot took less time than v0.2.0 Pre-Preview in all seven pairs for 16 of the 17 workloads. The exception was **single-writer commits**. Their median time rose by 4.0%, with the new engine ahead in four pairs and behind in three.

The largest changes came from skipping work. For a page near the end of the primary key range, the earlier engine scanned past nearly 100,000 keys. The new engine started at the lower bound. On a less selective workload, joining all 100,000 readings to their devices, the same index join plan took 3.62 ms on the earlier engine and 1.15 ms on the new one.

[Benchmark source](../../examples/engine_lab.rs) · [All 238 measurements and query plans](results.csv)

## Results

Times are in **microseconds**. Each value is the median of seven runs of that engine. The ratio divides the earlier time by the v1 time, so values above 1 favor v1. The last column counts pairs in which v1 took less time. Ratios apply only to the named operation.

| Workload | v0.2.0 (µs) | v1 dev (µs) | Time ratio | v1 lower |
|---|---:|---:|---:|---:|
| Insert 100,000 rows, one commit | 58,634.2 | 48,202.8 | 1.22× | 7/7 |
| Build secondary index | 11,166.8 | 8,718.6 | 1.28× | 7/7 |
| Reopen and replay | 61,154.1 | 35,484.7 | 1.72× | 7/7 |
| Prepared primary key, per lookup | 0.361 | 0.156 | 2.31× | 7/7 |
| Primary key page, 20 rows | 3,154.1 | 1.4 | 2,252.93× | 7/7 |
| Secondary index page, 25 rows | 1,161.6 | 2.8 | 414.86× | 7/7 |
| Count rows in a sensor range | 1,190.1 | 0.5 | 2,380.20× | 7/7 |
| Sum IDs in the same range | 1,229.1 | 19.0 | 64.69× | 7/7 |
| Minimum, maximum and count of sensor IDs | 798.6 | 0.7 | 1,140.86× | 7/7 |
| Group by sensor and count | 2,872.8 | 31.6 | 90.91× | 7/7 |
| Group by sensor and sum readings | 2,855.2 | 159.8 | 17.87× | 7/7 |
| Join readings to devices and aggregate | 3,622.9 | 1,154.5 | 3.14× | 7/7 |
| Sum readings of at least 3,072 | 636.7 | 51.9 | 12.27× | 7/7 |
| First vector search | 7,062.4 | 3,229.3 | 2.19× | 7/7 |
| Warm vector search | 6,636.1 | 206.2 | 32.18× | 7/7 |
| One writer, elapsed time per commit | 61.362 | 63.790 | 0.96× | 4/7 |
| Eight writers, elapsed time per commit | 50.910 | 11.395 | 4.47× | 7/7 |

## What changed

- **Pages and counts.** The primary page starts at ID 99,880 and skips eight matches. The secondary page reads 25 rows after skipping 90 matches in descending sensor order. Both use an index range in v1. The sensor count covers 10 keys with 100 matches each. The new plan counts index entries directly. Summing IDs still requires reading the matching rows. The difference between these two operations illustrates how strongly the projection affects timing.
- **Repeated analytics.** The grouped sum and numeric scan use in-memory column projections in v1. Preparation and three warm-up calls precede the timed loop. These results describe repeated reads on unchanged data. They exclude the initial cost of building projections and the cost of rebuilding them after writes.
- **Vector retrieval.** Both engines search 8,192 deterministic 384-dimensional vectors for the ten closest matches. The v1 path packs coordinates and can use multiple CPU cores. The first call includes setup. The next 24 calls reuse the collection with changing query vectors. The benchmark checks the first hit, its metadata and score, the result count and score order. It does not compare all ten IDs across engines.
- **Concurrent writes.** Overlapping writes in v1 can share a log synchronization. One writer submits 32 transactions. Eight writers submit 64 each, for 512 total. Elapsed wall time divided by the number of commits measures aggregate throughput in inverse form. It includes synchronization and worker completion, and says little about an individual caller's wait. Each process reopens both files and verifies every journal row after timing.

## Method and limitations

The baseline was commit `984a2126b8e05e8a1a8035296f39862595545003`. The candidate was a working-tree snapshot of the v1 engine changes taken before the package version changed. Both binaries printed the same v0.2.0 Pre-Preview banner. The CSV uses the build labels `v0.2.0-pre-preview` and `v1-dev`. The executable hashes below distinguish the two runners.

Both runners used the same Rust harness, a locked release build with default features disabled, and the same Windows x64 host with 16 logical processors and Rust 1.99.1 (MSVC target). Seven pairs ran sequentially, with the baseline first in odd pairs and the candidate first in even pairs. Each of the 14 processes created fresh temporary files. All process exits and built-in result checks succeeded. The operating system's file cache remained enabled.

The file-backed SQL fixture contains 100,000 increasing integer primary keys, 1,000 equally frequent sensors, deterministic integer readings and a short constant text field. A second table contains 1,000 devices. The benchmark reopens the database before measuring reads. The separate vector database runs in memory. The SQL workload favors dense keys and predictable distributions. The secondary page checks the engines' current order for equal keys, which SQL does not guarantee without a tie-breaker.

Each CSV row gives the pair, position within the pair, engine, workload, sample count, nearest-rank P50 and P95, and plan or operation. The table above takes the median of the seven `p50_us` values per engine and workload. For a single observation, the two percentile fields are identical. Prepared primary-key samples each average 1,000 lookups including result checks, with 40 samples per run. Other timed SQL reads use 20–40 individual calls, with result checks outside the timer. Short measurements are sensitive to clock resolution, especially ratios based on a fraction of a microsecond.

These are in-process measurements on one machine. They do not measure memory use, sustained mixed traffic, network overhead, crash recovery after a power failure or other database products.

## Reproduce the workload

From the candidate source tree, export the baseline into a fresh temporary directory and copy the same harness into it. The PowerShell commands below use separate build directories so one runner cannot replace the other.

```powershell
$lab = Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid().ToString())
New-Item -ItemType Directory -Path $lab | Out-Null
git archive --format=zip --output="$lab/base.zip" 984a2126b8e05e8a1a8035296f39862595545003
Expand-Archive -LiteralPath "$lab/base.zip" -DestinationPath "$lab/base"
Copy-Item -LiteralPath examples/engine_lab.rs -Destination "$lab/base/examples/engine_lab.rs"

$flags = 'build', '--locked', '--release', '--no-default-features', '--example', 'engine_lab'
cargo @flags --manifest-path "$lab/base/Cargo.toml" --target-dir "$lab/old"
if ($LASTEXITCODE) { throw 'Baseline build failed' }
cargo @flags --target-dir "$lab/new"
if ($LASTEXITCODE) { throw 'Candidate build failed' }
foreach ($pair in 1..7) {
    $builds = if ($pair % 2) { 'old', 'new' } else { 'new', 'old' }
    foreach ($build in $builds) {
        & "$lab/$build/release/examples/engine_lab.exe" |
            Set-Content -Encoding utf8 -LiteralPath "$lab/$pair-$build.txt"
        if ($LASTEXITCODE) { throw "Failed pair $pair ($build)" }
    }
}
Write-Output $lab
```

Use the first comment line in each file for the release banner and the filename for the engine and pair. Preserve execution order when combining the remaining CSV lines. Rebuilding a later revision can change both results and executable hashes.

### Measurement fingerprints

| Input | SHA-256 |
|---|---|
| Identical `examples/engine_lab.rs` files | `41fee5c3a611596d6057a60bbfede30013c353d629cd391f8c69606d7a4007b4` |
| Baseline executable | `fb91347bb0c0ac66a5a220765205d0f118f9c3358b16f0687f661b0229b42859` |
| Candidate executable | `5d36fed8b700d878d523ac44514d7532eeb5ef9383f607ac9e62a16b5cce1dbe` |
| Candidate engine source set | `323b104bd9340b327d693f665d35a92c1c773c6623a3c05870177ab41c7fd363` |

The engine fingerprint covers `cache.rs`, `columnar.rs`, `commit.rs`, `engine.rs`, `lib.rs`, `optimize.rs`, `ordered.rs`, `query.rs`, `rows.rs`, `vector.rs`, `vector_pack.rs` and `wal.rs` under `src/`. For each file in that order, concatenate its relative path (for example `src/cache.rs`), an LF byte, the file bytes with CRLF normalized to LF, and a final LF byte. Hash the resulting byte stream.
