# SQL query optimization in 0.5.0

This chapter states the semantic and cost claims of the new plans. The [paired measurements](../benchmarks/query/README.md) answer a different question about elapsed time on one host. To inspect the path for your own query, prefix it with `EXPLAIN` in Web, Studio, the CLI or a read-only API call.

| Goal | Plan or first-step detail | What can be avoided |
| --- | --- | --- |
| Find one row in a large segment | `Paged Index Seek`, `PRIMARY` and `recheck WHERE` | Walking the segment's posting list |
| Choose among multiple filters | `bounded index probes` | Fetching rows to estimate candidate counts |
| Count a literal prefix | `Paged Index Count` | Decoding rows outside or inside an exact indexed prefix |
| Fetch the first or last non-null value | [Paged Index Extrema](Extrema.md) | Scanning the table for indexed scalar MIN and MAX |
| Page through ordered rows | [Early Offset](Pagination.md) | Fetching and decoding the skipped rows |
| Sort a limited page of a wide table | `Late Top-K` | Retaining or cloning the projected payload for every candidate |
| Match rows on an unindexed key | [Paged Hash Join](HashJoin.md) | Rescanning the build side for each left row |
| Rank Classic or in-memory records | [Top-K](ClassicTopK.md) | Buffering later losers and sorting the discarded prefix |

## Model

Fix a valid committed view or the current view of a single write transaction. Assume the [storage and snapshot invariants](Correctness.md), valid finite typed values and the OxiginDB comparison and binding rules. A row is included only when the bound predicate evaluates to SQL TRUE. SQL UNKNOWN, including a comparison with NULL, does not pass. Row multiplicity matters. OxiginDB preserves ascending physical row IDs for ties in a single-table sort. Joins preserve left order then right order. Equivalent plans here mean identical columns and values in that order for successful execution within resource limits. Plan strings, machine time, temporary allocations and which resource limits are reached can change.

Let $N$ be live rows, $B$ the tree fanout and $H$ its height. Write $H=O(1+\log_B(N+1))$ for a balanced tree with bounded-size keys. Use $O(H+m)$ for the logical work of seeking and iterating $m$ adjacent entries. This upper bound counts tree steps and entries. It excludes variable key comparison lengths, data bytes, allocator cost and OS scheduling. The proofs do not assume that a logical tree step costs a fixed number of microseconds.

## 1. Choosing a safe index

[Access planner](../src/paged/access.rs) · [Bound intersection](../src/ordered.rs) · [Execution](../src/paged/select.rs)

Write $T(P)$ for the set of row IDs on which predicate $P$ is TRUE. For each indexed column $c$ we construct a necessary interval $I_c$ and mark whether the interval is exact. Let $S_c$ contain the IDs whose key falls in that interval.

**Lemma.** $T(P) \subseteq S_c$. If exact, $T(P)=S_c$.

**Proof.** For a supported single-column comparison, use the literal as an inclusive or exclusive endpoint according to the operator. Reverse the operator when the literal is on the left. An upper-bound comparison excludes NULL even though NULL sorts before all other keys. A comparison to NULL is never true. A NULL test uses either the NULL prefix or the range strictly above it. A numeric equality with no exactly representable key is empty. Inexact inequalities keep their residual filter. A prefix is handled in section 2. Unsupported cases contribute no constraint and clear exactness.

SQL three-valued AND is TRUE exactly when both operands are TRUE. Consequently $T(A\land B)=T(A)\cap T(B)$. Intersecting two supersets is a superset of this intersection, with equality if both inputs were exact. Reversed bounds or equal endpoints with either end excluded yield the empty interval. The extractor does not descend into OR or NOT to impose a constraint from only one branch. Induction on the extracted conjunction proves the lemma.

**Selection theorem.** Any one of these intervals may drive evaluation if the executor rechecks the full predicate. A row outside the interval could not pass by the lemma. Each row inside is tested by the original evaluator, and each physical row contributes one posting, so none can be duplicated. A count or early skip that omits filtering requires exactness. Unordered multi-value spans restore physical row order or revert to a table scan. This preserves first-seen group order and the order of floating-point addition. Index order is used directly only when suitable for the requested ordering or for a single key.

**Unique equality.** A non-null equality on a primary or unique key admits at most one row, since two distinct matching IDs contradict uniqueness. This is a worst-case cardinality bound, independent of predicate order or key distribution. It remains valid when other predicates reject the candidate. A non-unique or NULL equality lacks this bound. In the benchmark, $8192-8192/8=7168$ rows match the first condition, compared with at most one for the primary key. This proves a reduction in potential base-row lookups, not a factor of 7,168 in elapsed time.

**Bounded choice.** For other conjunctions, at most eight distinct candidate columns enter the comparison. A compatible ordering column can be one of them. For each eligible interval let $m_i$ denote its true posting count. A probe reads at most 65 entries and computes $s_i=\min(m_i,65)$. Choosing a minimum score therefore selects an actual minimum cardinality whenever any candidate has at most 64 entries. If all scores saturate, all intervals are large and their true ordering is unknown. A score of zero permits early termination. Ties prefer a compatible sort order, then a point, then column position. The extra probe cost is bounded by $8H+520$ in the unit model, in addition to predicate processing and the actual scan. The constants are policy choices. This theorem concerns admitted candidates and cardinality only. It does not assert minimum latency, especially for ordered LIMIT queries that can stop early. EXPLAIN can perform these bounded index probes.

## 2. Literal prefixes in LIKE

Let $p$ be the literal prefix before the first percent sign or underscore. For nonempty $p$, define $u$ by replacing its rightmost scalar below U+10FFFF with the next Unicode scalar and removing the rest. U+D7FF advances to U+E000. If no scalar can advance, leave the upper endpoint open to infinity.

**Claim.** A valid string $x$ begins with $p$ exactly when $p\le x<u$, omitting the upper inequality if unbounded.

**Proof.** UTF-8 byte order agrees with Unicode scalar order. The disk codec escapes each zero byte as 00 FF and terminates with 00 00, preserving lexical order including proper prefixes. Every extension of $p$ is at least $p$ and strictly below its incremented endpoint. Conversely, a shorter proper prefix sorts below $p$. At a first difference, a smaller scalar sorts below $p$, while a larger one is possible only at or before the rightmost incrementable scalar. Such a string is at least $u$. This leaves precisely the extensions of $p$.

A wildcard-free pattern is equality. A suffix consisting only of percent signs accepts every extension, so the interval is exact. A suffix with an underscore or further literals only narrows the matches and requires the original LIKE test. A pattern starting with a wildcard supplies no prefix restriction. NULL never matches. This reasoning assumes the engine's case-sensitive binary ordering. Locale-dependent collations would require a new proof.

An exact indexed prefix count visits $m$ postings and zero payload rows, using $O(H+m)$ tree work. A leading wildcard may still require a scan. The [finite test](../tests/optimizer.rs) compares both count and row order against a recursive matcher on 43 strings, a NULL row and 259 patterns in each storage mode. Its alphabet includes NUL, lambda, the maximum Unicode scalar and both wildcard characters.

## 3. Late materialization and stable pages

[Key-only heap](../src/paged/late.rs) · [Column mask and row decoder](../src/paged/keys.rs)

A single-table scan marks all columns referenced by either term of a comparison, a NULL test, both children of AND or OR, and the child of NOT. Ordinary scans add every projection, aggregate, hidden sort field and group column. A late scan adds every sort key and defers the projection. The decoder consumes the same field lengths, validates text and retains original ordinals. Only unused text allocations can be omitted. By structural induction every expression evaluated during the scan reads identical inputs, including nested predicates and hidden keys. The physical scan still reads the encoded row bytes.

For a bounded, unindexed sort, use $K=O+L$, where $O$ is OFFSET and $L$ is LIMIT. This path requires $0<L\le256$, $K\le16384$, one table, no grouping and a table scan. Order by the full sequence of sort keys with their directions, breaking ties by increasing physical ID. This is a total order even when keys repeat or contain NULL.

**Invariant.** After $j$ accepted rows, the max-heap contains precisely the best $\min(j,K)$ rows by that order.

**Proof.** An empty heap satisfies the invariant. Until full, insert each accepted row. Once full, let $w$ be the worst retained row. If the next row is no better than $w$, there are already $K$ rows ahead of it. Equal sort keys also lose because scan IDs increase. Otherwise it displaces exactly $w$. In either case the retained set is precisely the required prefix. The same rejection argument applies to the ordinary sorted executor before it clones a losing projection.

If at most $O$ rows survive, return the empty page. Otherwise partition at rank $O$ and sort only the suffix. This removes exactly the first $O$ records by the total order. Fetching the remaining IDs from the original transaction gives the same values as projecting before sorting, even if a different transaction commits during the scan.

Let $M$ be matching rows, $R$ be competitive insertions including initial filling, and $P$ be returned rows. $R\le M$ and $P\le L$. With fixed-width sort keys, the ranking cost beyond the input scan is

$$O(M+R\log(K+1)+K+P\log(P+1)+PH).$$

The heap holds at most $K$ key tuples and IDs. At most $P$ payload rows are fetched again. The ranking heap is dropped before building the returned page. Input bytes, live sort-key bytes, and output bytes are separate costs for variable-width data. The usual 16 MiB working budget still applies. A very wide sort key or returned page can exceed it. In the absence of an index, precomputed summary or other knowledge of the order, any unseen row could outrank the current best. Reading all candidate keys is therefore necessary in the worst case.

## 4. Other proof obligations

- [Indexed extrema](Extrema.md) derive MIN and MAX from non-null ordered endpoints, including exact filters, duplicate keys and the two signs of real zero.
- [Early pagination](Pagination.md) proves the one-entry-per-result precondition and stable order of descending duplicate runs.
- [Bounded hash joins](HashJoin.md) establish multiplicity, NULL extension and equivalence on exact typed keys. Expected work depends on the hash distribution. Oversized or skewed builds can fall back to nested loops.
- [Classic top-K](ClassicTopK.md) proves the rejection boundary, stable rank and partitioning cost for borrowed records.

## Reproduce the checks

```sh
cargo test --locked --no-default-features --test optimizer --test query_equivalence
cargo test --locked --no-default-features --test hash_join --test extrema --test paged_offset --test classic_topk
cargo test --locked --no-default-features --test paged_queries --test paged_recovery
cargo run --release --locked --no-default-features --example query_bench
```

[Independent Rust oracles](../tests/query_equivalence.rs) check 12,818 query results over explicitly enumerated finite domains. [Additional cases](../tests/optimizer.rs) cover mask dependencies, multiple candidate indexes and a result page whose skipped payload alone would exceed the working budget. These executable checks can falsify the claims. They are separate from the proofs above, which assume correct implementation of the stated primitives. There is no machine-checked proof of every program path or universal optimality claim.
