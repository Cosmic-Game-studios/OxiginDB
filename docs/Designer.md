# Visual query designer

![Choose join keys and preview the generated SQL in Web](Designer.png)

Open the designer from the [Web workspace](../WEB.md). Pick columns, connect two tables, and inspect the SQL before running it. Both Admin and Viewer sessions can use the designer.

## Find the ten most recent paid orders of at least $50

1. In the demo database, choose `orders` as table **a** and `customers` as table **b**. If you change either table, select **Update preview** to load its columns.
2. Set **Inner join**. Follow the line between **Join key** selectors and check that `customer_id` on the left connects to `id` on the right. The key icon beside a column marks a primary key. The designer suggests join keys from column names, so check the match.
3. Check `id`, `status`, `amount` and `order_date` in **a**. Check `name` and `city` in **b**. Only checked columns appear in the output.
4. Set **Filter** to `a.status`, choose `=` and enter `Paid` without quotes. Expand **Second filter**, choose `a.amount`, set the condition to `>=` and enter `50`.
5. Order by `a.id` descending, set **Limit** to `10` and select **Update preview**.

The preview shows the generated query.

```sql
SELECT a."id", a."status", a."amount", a."order_date", b."name", b."city"
FROM "orders" AS a
INNER JOIN "customers" AS b ON a."customer_id" = b."id"
WHERE a."status" = 'Paid'
  AND a."amount" >= 50.0
ORDER BY a."id" DESC
LIMIT 10;
```

Select **Open in editor** to put the query in a new tab. Your existing tabs stay open. Choose **Run** in the editor when you want results. You can edit the SQL there independently of the designer.

## Adjust the query

- Choose **No join** in table **b** for a single source. **Inner join** returns matching pairs. **Left join** also retains unmatched rows from **a**, with `NULL` for fields from **b**. A filter on **b** can then remove those rows.
- Use `LIKE` on text for patterns such as `Lon%`. Enter `true` or `false` for a boolean. `IS NULL` and `IS NOT NULL` ignore the value box. Two active filters combine with `AND`. Choose **No filter** to remove a condition.
- **Update preview** submits your changes without running the statement. Changing tables resets the columns, keys, filters, order and limit. Review these settings before opening the editor. **Reset designer** restores the starting selection.
- The designer supports the first 220 columns of each table, one equality join, one sort column and a limit of 1–1,000 rows. Use the SQL editor for aggregates, additional conditions or other supported SQL.
