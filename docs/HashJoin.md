# Bounded hash joins in Paged

The Paged executor can build a temporary hash table for the right side of an equality join. It scans that table once and retains its rows for probes from the left side. The selected left scan, SQL predicate, projections, aggregates, sorting and pagination stay in the existing executor.

## Plan selection

| Condition | Execution |
| --- | --- |
| Right join column has a primary or secondary index | `Paged Index Join` |
| Unindexed right column, same declared key types, complete build within limits | `Paged Hash Join` |
| Mixed INTEGER and REAL, oversized build, excessive skew or failed buffer reservation | `Nested Loop Join` |

The SQL binder first resolves aliases, column positions, the left and right sides of the equality and type compatibility. The hash path accepts INNER and LEFT joins on matching INTEGER, finite REAL, BOOLEAN or TEXT columns. Mixed numeric comparison uses the existing SQL comparator, including checks for exact representability. An unindexed self-join uses the same snapshot on both sides.

`EXPLAIN` checks the schema and fixed allocation estimate without reading right-side values. It can show `Paged Hash Join` even if a large text field or a long collision chain later requires a nested loop. The executed query's plan reports the actual choice. A zero limit, an empty left table or a known-empty left range skips the build.

## Bounds

The build has an **8 MiB retained allocation budget** separate from the query result budget and the page cache. Let `n` be the snapshot's right row count, `w` its column count and `b` the next power of two greater than or equal to `max(1, n)`. Admission requires `n ≤ 131072` and positive width. The initial byte estimate is

```text
size_of(HashJoin)
    + b × size_of(Bucket)
    + n × size_of(u32)
    + n × w × size_of(Value)
```

The implementation checks arithmetic overflow, reserves all three vectors with fallible allocation and charges their actual capacities before inserting data. Each bucket holds three 32-bit integers for the head, tail and chain length. Each retained row has one 32-bit link and exactly `w` consecutive cells. The key stays in its original cell. The upper bound reserves space even for rows later skipped because of NULL keys.

Before copying a nonempty string, the builder checks the remaining budget against its UTF-8 length plus 32 bytes of allowance. It then charges the reserved string capacity plus that allowance. This applies to every TEXT column, including keys and fields outside the projection. No vector or string grows during insertion beyond its charged capacity. A bucket accepts at most 4,096 entries, counting both duplicates and collisions. A row decode, allocator bookkeeping, the result buffers and database pages can make total process memory larger than the build budget.

For `l` left probes, the completed build visits `n` right rows and examines at most `4096 × l` bucket entries. Hashing, string comparisons, copying and result processing also depend on payload lengths. A fallback can incur the partial build plus the usual nested-loop cost of up to `l × n` pair comparisons.

## Correctness argument

Fix a single transaction snapshot. Let `L` be the sequence delivered by the selected left access path and `R` the right rows in ascending stable row ID order. The reference operator visits each left row in `L` and tests its key against each row in `R`. It emits every matching pair in that order. For a LEFT join with no match, it emits a single pair with all right fields NULL.

1. **Build invariant.** After a successful prefix of `R`, every bucket contains exactly the non-null-key rows in that prefix whose hash maps to that bucket, in original order. Initially every bucket is empty. A NULL key adds nothing. Every other row appends once at the tail of its bucket, leaving all earlier links and other buckets' order intact. Each link points to a later row or the end sentinel, so every traversal terminates.
2. **Probe completeness and soundness.** A SQL NULL key never matches. For non-null keys of the same supported type, typed equality agrees with SQL equality. Equal values hash into the same bucket, including the two signs of REAL zero. Every true match is therefore visited. Comparing the complete stored key for each candidate rejects every unequal collision. The remaining rows form exactly the matching subsequence of `R`, preserving duplicate multiplicity.
3. **LEFT extension and filtering.** The probe records a match before invoking the downstream callback. A WHERE predicate that rejects all matching pairs cannot manufacture an unmatched row. Only a genuinely unmatched LEFT row receives one null extension. The outer loop preserves `L`, so the emitted sequence agrees with the reference for each left row and hence for the full input.
4. **Limits and errors.** The callback applies WHERE and forwards qualifying records to the existing result collector. A false return stops both the bucket and the outer traversal immediately. Equal sequences yield equal prefixes, offsets, stable sorting ties and aggregate input order. Callback and storage errors propagate.
5. **Fallback.** There is no output callback during the build. If admission fails or the builder reaches its byte or chain bound, it discards all temporary state. The original nested loop begins from the same snapshot with an untouched result collector. No partial match, count or sum can be applied twice.

## Reproduce the checks

```sh
cargo test --locked --offline --no-default-features --test hash_join --test paged_queries
```

[The hash join tests](../tests/hash_join.rs) compare concatenated nullable key sequences with an independent pairwise reference, force collisions in a one-bucket build, and check signed zeros, text with embedded NUL, filtered LEFT joins, offsets, hidden sort keys, aggregates, prepared statements and snapshots across index changes. Separate cases exercise mixed numeric comparison, 4,097 identical keys and an 8 MiB payload after a valid first row.
