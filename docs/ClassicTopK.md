# Classic ORDER BY with LIMIT

Classic files and in-memory databases use this path for non-aggregate queries
whose required order remains after access planning. This includes filtered rows,
joins, hidden sort columns and mixed ascending and descending keys. For example,
with an unindexed `priority` column, look for `Top-K` in the plan.

```sql
EXPLAIN SELECT id FROM tasks ORDER BY priority DESC LIMIT 10 OFFSET 20;
```

An index that already supplies the requested order can bypass sorting.
Grouped results, aggregates and Paged databases use separate paths.
`LIMIT 0` returns no rows after binding and planning.

## Why the page is equivalent to a full stable sort

Let **N** be the number of records emitted by the scan after joins and filtering,
**O** the offset and **K = O + LIMIT**. Arithmetic saturates at the largest
representable size. Rank records by the existing SQL sort keys and directions,
then by ascending scan position. This total order has exactly the same result
as a stable sort by keys alone. Ordinals only need to distinguish candidates
that reach the buffer, so omitting rejected records from the numbering is safe.

1. Append borrowed records until the buffer reaches **2K**. Partition at
   zero-based rank **K − 1**, retain the first **K** records, and remember
   their worst record **b** and its first key.
2. Every later record ranked after **b** already has at least **K** records
   ahead of it. Adding records cannot lower that count. Compare the first
   key in its requested direction, then resolve ties with the full key order
   if needed. A complete tie always loses to the earlier **b**. This rule
   also covers equal NULL keys and unmatched rows of a left join.
3. At each subsequent partition the buffer still contains every record
   that could make the current top **K**. By induction the final partition
   yields exactly the best **min(N, K)** records. If **O ≥ N** the page is
   empty. Otherwise a partition at rank **O** separates the skipped prefix.
   Sorting the remaining page by the same total order yields the desired
   stable slice. Only then are visible values cloned into result rows.

## Cost and limits

The scan still visits all qualifying records. A partition of **2K** records
costs **O(K)** key comparisons and occurs only after at least **K** new
candidates arrive. With **P** rows returned, selection and final sorting
therefore use **O(N + P log(P + 1))** comparisons and **O(min(N, K))**
auxiliary record references, excluding scan, join and output storage.
Comparison cost also depends on key count and text lengths.

A deep offset increases the candidate bound, but the skipped prefix need
not be sorted. The buffer grows with observed rows, so a huge requested
limit alone does not reserve memory. With no limit, all records are
buffered and there is no cutoff. When input keeps improving in rank,
few records can be rejected early. The benefit is largest when most
later records lose to a small set of early candidates.

Run `cargo test --locked --no-default-features --test classic_topk` for
a stable-sort reference, batch and page boundaries, join ties, prepared
queries and Classic recovery after updates.
