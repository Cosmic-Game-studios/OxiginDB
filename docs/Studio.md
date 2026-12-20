# OxiginDB Studio

Studio is the native desktop SQL editor for OxiginDB. Open `OxiginStudio.exe` from a writable folder to explore the fictional Atelier shop. Switch between **EN** and **DE** in the toolbar. Table names, data and SQL stay as written.

[![Studio showing the Orders query, table explorer and results](Studio.png)](Studio.png)

## Count orders by status

The **Orders** tab displays the latest 50 orders. To count all orders, press **Ctrl+T**, paste this query and press **Ctrl+Enter**.

```sql
SELECT status, COUNT(*) AS order_count
FROM bestellungen
GROUP BY status
ORDER BY order_count DESC
```

In the original [sample data](../examples/atelier.sql), the 120 orders include 54 paid, 33 shipped, 22 open and 11 cancelled. Select **Chart** and choose `status` for **Category** and `order_count` for **Value**.

For a second example, open **Revenue by city**. The query adds up paid and shipped orders. Hover over a bar to see its value.

[![Revenue by city chart with category and value controls](Diagramm.png)](Diagramm.png)

## Inspect and export results

- **Explorer** — Click a table for a preview of up to 250 rows. Expand the arrow to inspect columns. Click a column name to copy its quoted SQL identifier.
- **Results** — Click a header to cycle through ascending, descending and original order. Click a cell to copy its value. The filter searches only the returned rows.
- **Chart** — Studio plots up to ten rows in the current sort and filter order. Drag the divider upward to make room.
- **CSV** — Export the filtered result in its current order, including rows beyond the chart. Both `NULL` and empty strings produce empty fields.
- **Explain** — Select a single `SELECT` statement to inspect its plan. **History** keeps up to 80 recent runs. Click one to reopen its SQL in a new tab.

## Create your own database

1. Select **New database** and choose a new file name such as `shop.oxdb`. Studio creates an empty database. The **First table** example waits for you to run it.
2. Edit the example or replace it with your own SQL. Run the entire tab or highlight just the statements you want. Each run is one transaction. If a statement fails, OxiginDB rolls back the run. Studio shows the last result.
3. Use **Backup** to save a compact database copy under a new name. **Ctrl+S** saves the SQL text. Switching databases clears tabs and history.

> **Pre-Preview** · Use test data and keep independent backups. Future versions may change the file format. Only one process can open a database file at a time. If the status bar says **Temporary**, save a backup before closing Studio.

## Windows shortcuts

| Action | Keys |
|---|---|
| Run selection or tab | **Ctrl+Enter** or **F5** |
| New query | **Ctrl+T** |
| Show SQL suggestions | **Ctrl+Space** |
| Navigate, accept or dismiss suggestions | **↑** or **↓**, **Enter** or **Tab**, **Esc** |
| Open or save a SQL script | **Ctrl+O** or **Ctrl+S** |
| Toggle Explorer | **Ctrl+B** |
| Open help | **F1** |

[Project overview](../README.md) · [Console guide](../CLI.md) · [Web guide](../WEB.md)
