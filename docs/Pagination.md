# Pagination in Paged databases

Use `EXPLAIN` to check whether a query can skip rows before loading them. In this example, `events` has an index on `score`.

```sql
EXPLAIN SELECT id, title FROM events
WHERE score >= 10 AND score < 100
ORDER BY score DESC
LIMIT 25 OFFSET 5000
```

Look for **Early Offset**. OxiginDB walks past 5,000 matching index entries and retrieves at most 25 table rows. Each index entry, or posting, contains the indexed value and the internal row ID. A large offset still takes time to traverse.

## When skipping is safe

The executor must know that each cursor entry contributes exactly one result, in final result order. It applies the offset once and stops as soon as the page is full.

| Access path | Why it works |
| --- | --- |
| Indexed `ORDER BY` on one column | The bounds cover exactly the matching values. This includes an unfiltered index scan. |
| Exact equality probe without a sort | All entries have the same key and their row IDs preserve insertion order. |
| Unfiltered table scan without a sort | Each live row contributes one result in table order. |

A remaining filter can remove rows. A join can remove or multiply them. Grouping and sorting can change which rows belong on the page. These cases keep the offset in the result stage. A range over several index values without `ORDER BY` also needs to preserve table order.

For ascending scans, equal values already appear in insertion order, with `NULL` first. Descending scans reverse the values and place `NULL` last. Within each tie, including a group of nulls, the earliest inserted row still comes first. The cursor skips complete groups backwards. If a page starts inside a tie, it seeks the beginning of that group and counts forward to the correct row.

## Cost and limits

For a page with offset *S* and limit *L*, an indexed scan visits O(*S* + *L*) postings after the initial tree seek and performs at most *L* table lookups. Each descending duplicate group intersecting the page can require another tree seek. Each seek or lookup costs O(log *N*) for a tree with *N* entries. The cursor keeps a constant number of keys regardless of the offset and tie size.

On a plain table scan, internal IDs start at zero and are never reused. If the live count equals the number of IDs allocated, every ID is present. The cursor can seek directly to ID *S* and read at most *L* rows. After deletions, it walks past live entries without decoding their contents. An offset at or beyond the table count returns an empty page immediately on eligible paths.

Separate queries can observe different commits. For repeatable pages, use a single read snapshot. If you have a unique indexed key and only need the next page, use the last ID on the previous page as a lower bound. For example, after ID 5000 the following query seeks directly to the next range.

```sql
SELECT id, title FROM events WHERE id > 5000 ORDER BY id LIMIT 25
```
