# SQL query benchmarks

[Measurements and plans](results.csv) · [Rust workload](../../examples/query_bench.rs) · [Comparison script](compare.ps1)

**Eight of twelve workloads had lower P50 and P95 times in all six pairs** when comparing v0.5.0 Pre-Preview with v0.4.0 Pre-Preview. The largest change was a Paged query that combined a broad filter with a primary key lookup. Its median P50 fell from 2,978.20 to 6.75 µs. Classic's unindexed integer join was 2.2% slower at the median, with three pairs favoring each version.

## Results

All times are in **microseconds**. Each P50 or P95 is the median of six per-run percentiles for one build. The ratio divides the earlier P50 by the new P50. The last column counts pairs in which the new P50 was strictly lower. Ratios describe individual queries on this fixture.

| Store | Workload | v0.4 P50 | v0.5 P50 | P50 ratio | v0.4 P95 | v0.5 P95 | Lower v0.5 P50 |
|---|---|---:|---:|---:|---:|---:|---:|
| Paged | Primary key | 7.80 | 6.60 | 1.18× | 12.55 | 11.20 | 3/6 |
| Paged | Sparse score range | 13.20 | 13.10 | 1.01× | 18.35 | 18.50 | 4/6 |
| Paged | Top 10 | 1,637.85 | 922.10 | 1.78× | 1,746.95 | 1,075.15 | 6/6 |
| Paged | Integer join | 9,074.20 | 110.05 | 82.46× | 9,241.25 | 114.05 | 6/6 |
| Paged | Minimum and maximum | 1,369.50 | 6.35 | 215.67× | 1,411.50 | 6.65 | 6/6 |
| Paged | Page after 5,000 | 1,673.70 | 218.35 | 7.67× | 1,724.35 | 232.00 | 6/6 |
| Paged | Broad filter plus ID | 2,978.20 | 6.75 | 441.21× | 3,054.50 | 7.95 | 6/6 |
| Paged | Text prefix count | 1,405.65 | 10.25 | 137.14× | 1,442.35 | 10.45 | 6/6 |
| Paged | Control count | 5.40 | 5.35 | 1.01× | 5.60 | 6.25 | 3/6 |
| Classic | Top 10 | 189.75 | 24.40 | 7.78× | 198.80 | 25.05 | 6/6 |
| Classic | Top 10 after 256 | 223.60 | 78.50 | 2.85× | 230.00 | 80.10 | 6/6 |
| Classic | Integer join | 44.45 | 45.45 | 0.98× | 45.95 | 47.35 | 3/6 |

### How the plans changed

- **Broad filter plus ID.** Both plans report an index seek. The first step in `EXPLAIN` shows the important difference. The old plan started with `by_segment`, which matches 7,168 rows. The new one probes the primary key and then checks the other predicate on at most one row.
- **Extrema and prefix.** Paged moved from scanning the table to reading the two non-NULL index endpoints for `MIN` and `MAX`. The specific trailing-wildcard pattern used here became an index count. The result does not predict the cost of a pattern with a leading wildcard.
- **Join.** The 400 × 350 Paged case moved from nested loops to a hash join. The build side fits the new plan's memory and key-distribution limits. Larger or more skewed inputs may fall back to nested loops. Classic used a hash join in both versions.
- **Ordering.** Paged skipped 5,000 primary index entries before fetching the page. For the unindexed top ten, it kept sort keys and row IDs and fetched the final results later. Classic retained the `Top-K` label. Its revised selection rejects rows that cannot beat the current cutoff and sorts only the requested page.

The primary key lookup favored v0.5.0 in only three pairs despite a lower median. The sparse range and control count differed by less than 1% at P50 and had slightly higher P95 values. These short queries give little evidence of a repeatable gain.

## What the checks establish

Each process creates a new file for each storage engine. The main table `t` holds 8,192 rows. Each row has an integer primary key `id`, a nullable integer `score`, three integer fields `priority`, `category` and `segment`, an eight-character `sku` and 1,024 bytes of ASCII text in `payload`. Only `score`, `segment` and `sku` have secondary indexes. The Paged cache is 64 MiB. The runner closes each fixture after seeding and reopens it before reading.

The reference calculations use Rust arithmetic, filtering, full sorting and enumeration of pairs. They never use the other database version to decide what answer is correct. The following arguments give exact expected results for these fixtures. They do not prove that the implementation is correct for arbitrary SQL or that any particular execution time is guaranteed.

### Keys, order and pagination

Let $N = 8192 = 2^{13}$. Insertion position $i$ gets key $(4051i + 31) \bmod N$. Priority is $(2539\,\mathrm{id} + 77) \bmod N$. Both multipliers are odd. If two positions yielded the same key, their difference multiplied by 4051 would be divisible by $2^{13}$. All 13 factors of two must come from the difference, which has magnitude less than $N$. The difference must be zero. The same argument applies to the priority function and the point lookup stride 3331.

- **Point.** `SELECT score, priority FROM t WHERE id = ?` probes every key once in the timed loop. The check compares both values, including NULL scores.
- **Page.** `SELECT priority FROM t ORDER BY id LIMIT 20 OFFSET 5000` must produce the priorities for IDs 5,000 through 5,019 in sequence. Neither the sort key nor the long text is projected.
- **Top.** `SELECT id, score FROM t ORDER BY priority DESC LIMIT 10` has a unique result order. The reference sorts every ID before taking the first ten. Both storage engines run this query.
- **Top with offset.** Classic also sorts by `category ASC, priority DESC LIMIT 10 OFFSET 256`. Category is `id % 7`. Priority resolves every category tie. The reference takes positions 256 through 265 of a full sort, counting from zero.

### Filters, NULLs and aggregates

- **Extrema.** Scores are $((37\,\mathrm{id} + 19) \bmod 4096) - 2048$, except at IDs divisible by 17, which have NULL scores. The multiplier 37 is odd, so each integer in the range originally occurs twice, at IDs 4,096 apart. Since 17 does not divide 4,096, at most one copy can be NULL. `SELECT MIN(score), MAX(score) FROM t` must therefore return `(-2048, 2047)`.
- **Sparse range.** `SELECT id, priority FROM t WHERE score >= ? AND score < ?` uses 256 intervals of width eight. Their lower bounds are $((173i + 11) \bmod 4088) - 2048$ for $0 \le i < 256$. Direct filtering of the input IDs gives 3,853 matching rows in total. The check sorts the unordered result outside the timer before comparing every pair of values.
- **Conjunction.** `SELECT id, priority FROM t WHERE segment = 0 AND id = ?` lists the broad equality first. Only IDs divisible by eight have segment 1. The first predicate accepts 7,168 rows. The primary key permits at most one. Over 128 probes, each residue modulo eight occurs 16 times. Exactly 112 probes return one row and 16 return none.
- **Prefix.** `SELECT COUNT(*) FROM t WHERE sku LIKE 'sku-73%'` tests a separate indexed text key. The four-digit suffix runs from `0000` to `8191`. Exactly the 100 suffixes from `7300` through `7399` match.
- **Control.** `SELECT COUNT(*) FROM t` returns 8,192. Both versions already have the row count in the Paged catalog. This case measures the variation of a short query outside the targeted access paths.

### Duplicate and NULL join keys

Both storage engines execute the following inner join with no index on either `link` column.

```sql
SELECT a.id, b.id FROM lhs a JOIN rhs b ON a.link = b.link
```

The inputs contain 400 and 350 rows respectively. The left links are $(11i + 3) \bmod 97$ and the right links are $(7i + 3) \bmod 97$, starting at ID zero. IDs divisible by 19 on the left or 23 on the right have NULL links. For each non-NULL key $k$, every left occurrence can pair with every right occurrence, so the exact cardinality is $\sum_{k=0}^{96} L_k R_k = 1305$, where $L_k$ and $R_k$ count occurrences on each side. The reference enumerates all matches and checks the full list of ID pairs after sorting the result outside the timer. This detects a lost pair even if a duplicate hides the error in the count.

## Method and limitations

The baseline is `v0.4.0-pre-preview` at commit `1867a3a62c299093e7858a8c7cfba5e5eb0a2173`. The candidate is a working copy of `v0.5.0-pre-preview`. Both versions use the identical example, a locked Release build with default features disabled, and one Windows x64 host with Rust 1.99.1 (MSVC).

Six sequential pairs alternated the starting version. The baseline ran first in odd pairs and the candidate ran first in even pairs. Twelve processes created 24 fresh database files. All 127,488 timed calls and 4,247,004 returned rows passed the checks. Each process measured 8,192 primary key lookups, 256 sparse ranges, 1,024 catalog counts and 128 calls for each remaining workload.

Each process runs single-threaded requests in the order shown in the CSV. Statements are prepared once per workload. Four warm-up calls precede each timed loop. The timer wraps one `Prepared::execute` call, including parameter binding and result construction. File creation, seeding, reopening, SQL preparation, checking results, sorting unordered answers and running `EXPLAIN` are outside the timer.

The CSV gives the pair, position, build, storage engine, workload, timed call count and total number of result rows checked for those timed calls. It reports mean, minimum, nearest-rank P50 and P95, and maximum in nanoseconds. The runner checks the returned plan label on every call. The `first_step` column records the detail from the first `EXPLAIN` step for the first parameter set. Query plans can differ between versions.

These are warm, in-process measurements on small synthetic datasets. The operating system's file cache remains enabled. A single host and six pairs give limited evidence about other workloads. Timing noise is especially visible for small differences on short queries. The measurements do not cover writes, concurrent sessions, network traffic or memory use.

| Input | SHA-256 |
|---|---|
| Identical `examples/query_bench.rs` files | `466204ddaa08b903074f912ca1ba3f5531f9e231050bff9372eb84a3b97d69ac` |
| v0.4.0 executable | `ac0275170f14eb2de9285ad65cb4db9abdcb0816e7e75c7453a8914e7b809818` |
| v0.5.0 executable | `a53dc347e59f68f959986d5204152465c26403b677b9c82001435a34765175c3` |

## Reproduce on Windows

Use PowerShell 7.2 or newer in the candidate checkout. The commands export the baseline from the local tag, copy the candidate's example into that export and save separate executables before running the comparison.

```powershell
$lab = Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $lab | Out-Null
git archive --format=zip --output="$lab/base.zip" v0.4.0-pre-preview
if ($LASTEXITCODE) { throw 'Baseline archive failed' }
Expand-Archive -LiteralPath "$lab/base.zip" -DestinationPath "$lab/base"
Copy-Item -LiteralPath examples/query_bench.rs -Destination "$lab/base/examples/query_bench.rs"
$flags = 'build','--locked','--release','--no-default-features','--example','query_bench'
cargo @flags --manifest-path "$lab/base/Cargo.toml" --target-dir "$lab/target"
if ($LASTEXITCODE) { throw 'Baseline build failed' }
Copy-Item -LiteralPath "$lab/target/release/examples/query_bench.exe" -Destination "$lab/old.exe"
cargo @flags --target-dir "$lab/target"
if ($LASTEXITCODE) { throw 'Candidate build failed' }
Copy-Item -LiteralPath "$lab/target/release/examples/query_bench.exe" -Destination "$lab/new.exe"
$csv = ./benchmarks/query/compare.ps1 -Baseline "$lab/old.exe" -Candidate "$lab/new.exe" -WorkRoot $lab
Import-Csv -LiteralPath $csv | Where-Object case -eq 'join'
```

The script creates a fresh directory, prints both executable hashes and returns the path of a new CSV. A single timed pass with correctness checks can also be run using `cargo run --locked --release --no-default-features --example query_bench`.
