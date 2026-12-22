# Indexed MIN and MAX in Paged databases

On a Paged database, an eligible scalar aggregate reads the first or last non-null entry of an ordered index. Check for `Paged Index Extrema` in the execution plan.

```sql
CREATE TABLE scores (id INT PRIMARY KEY, score INT, label TEXT);
CREATE INDEX by_score ON scores(score);
INSERT INTO scores VALUES (1, NULL, 'pending'), (2, 7, 'a'), (3, 10, 'b');

EXPLAIN SELECT MIN(score), MAX(score) FROM scores;
SELECT MIN(score), MAX(score), COUNT(*), COUNT(score) FROM scores;
SELECT MIN(score), MAX(score) FROM scores WHERE score >= 7 AND score < 10;
```

The first result is `7, 10, 3, 2`. The filtered query returns `7, 7`. Neither query needs to visit every table row.

## Selection conditions

The [executor](../src/paged/extrema.rs) runs after binding names, expressions, parameters and result fields. It accepts a single table without a join or grouping keys. Every field, including hidden sort expressions, must be an indexed `MIN` or `MAX`, or a compatible `COUNT`. At least one extremum is required. Primary and secondary indexes both qualify.

Without a filter, each extremum can use its own index. The catalog supplies `COUNT(*)` and the non-null count for any column. With a filter, every extremum must use the same indexed column. The [range planner](../src/ordered.rs) must prove that a single interval on this column describes the entire predicate. Eligible examples include typed comparisons, intersections of bounds, null tests and exact literal prefixes such as `label LIKE 'ab%'` on an indexed label. A residual wildcard, another predicate column, an inexact numeric conversion or an unsupported aggregate sends the query to the regular executor.

For a filtered query, the count can reference `*`, the indexed column or a declared non-null column. A nullable column outside the filter could have different nulls within the interval. Its count requires the ordinary executor.

## Why the endpoints suffice

Fix one transaction view. For an indexed column x, let P contain one posting (x, row ID) per visible row. [Posting keys](../src/paged/keys.rs) order values first and row IDs second. Null sorts before every non-null value. Let I be the exact filter interval, or the whole tree if unfiltered. Exactness means a posting belongs to I precisely when its row satisfies the filter.

Intersect I with the open lower bound above null. Projecting the remaining postings onto x gives exactly the multiset consumed by SQL `MIN(x)` and `MAX(x)`. The first and last values are its extrema by monotonicity of the key encoding. If the intersection is empty both results are null, including when every matching row has a null value. A scalar aggregate produces one row before `LIMIT` and `OFFSET`, so ordering this result cannot change it.

The [endpoint decoder](../src/paged/edge.rs) reverses the integer sign-bit transform, finite real ordering, Boolean tag and zero-byte escaping in UTF-8 text. The real key for both signed zeros is identical. When zero wins, a second seek to the first posting with that key chooses the lowest row ID. Reading the physical value there preserves the sign selected by the ordinary Paged aggregate, which replaces its current value only on strict improvement.

For `IS NULL`, the qualifying row count equals catalog cardinality minus non-null count, while `COUNT(x)` is zero. For `IS NOT NULL`, both counts equal the catalog non-null count. Other nonempty exact comparison ranges exclude nulls and their matching posting count supplies all compatible counts. Contradictions produce zero counts.

## Cost and falsification

For E requested extrema and B-tree height H, the endpoint work takes O(E × H) tree steps, plus key comparison and output decoding costs. A zero result can add one seek and one physical row decode. Catalog counts do not traverse postings. For a general filtered count, add one range traversal over M matching postings, O(H + M), shared by all compatible counts. Large text values still consume the 16 MiB Paged result budget.

Run `cargo test --locked --no-default-features --test extrema --test paged_queries`. The [differential tests](../tests/extrema.rs) compare the same statements before and after creating indexes and compare floating-point bits for ties. They also cover empty inputs, null-only intervals, Unicode prefix successors, prepared bounds, a snapshot held across an index drop and oversized text results. To challenge the optimization, compare the same data with and without the index, then add a residual predicate. The results must match and the residual case must leave the endpoint plan.
