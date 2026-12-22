# OxiginDB Studio

Studio is the native desktop SQL editor for OxiginDB. Open `OxiginStudio.exe` from a writable folder to explore the fictional Atelier shop. Switch between **EN** and **DE** in the toolbar. Table names, data and SQL stay as written.

[![Studio showing the Orders query, table explorer and results](Studio.png)](Studio.png)

## Build a query visually

![Studio query builder with two conditions and generated SQL](Studio-builder.png)

Open **Query builder** with **Ctrl+J**. Choose `bestellungen`, select `id`, `betrag_eur` and `datum`, then add a filter for `status` equal to `Bezahlt`. Enter text without SQL quotes. Sort by `betrag_eur` in descending order and set the row limit to 10.

The SQL preview updates as you edit. Combine up to eight filters with **AND** or **OR**. **Open in editor** creates a new, unsaved tab. Press **Ctrl+Enter** when you are ready to run it.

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

- **Explorer** — Press **Ctrl+K**, type part of a table name and press **Enter** to open the first match. A table preview shows up to 250 rows. Expand the arrow to inspect columns. Click a column name to copy its quoted SQL identifier.
- **Results** — Click a header to cycle through ascending, descending and original order. Click a cell to copy its value. **Ctrl+F** filters the returned rows and shows the matching count. **Esc** clears the active search and returns to the editor.
- **Chart** — Studio plots up to ten rows in the current sort and filter order. Drag the divider upward to make room.
- **CSV** — Export the filtered result in its current order, including rows beyond the chart. Both `NULL` and empty strings produce empty fields.
- **Explain** — Select a single `SELECT` statement to inspect its plan. **History** keeps up to 80 recent runs. Click one to reopen its SQL in a new tab.

## Create your own database

1. Select **New database** and choose **Paged** or **Classic v1**. Select **Choose file…** and enter a new name such as `shop.oxdb`. Studio creates an empty database. The **First table** example waits for you to run it.
2. Edit the example or replace it with your own SQL. Highlight a statement to see the selected character count. **Copy SQL** copies the selection or the whole tab.
3. Choose **Preview** to test your SQL and automatically roll back every change. Leave out explicit transaction commands. Preview reports success or errors and stays out of History.
4. Choose **Run query** to apply the whole tab or **Run selected** to apply just the selection. Each run is one transaction. If a statement fails, OxiginDB rolls back the run. Studio shows the last result.
5. Use **Backup** to save a compact database copy under a new name. **Ctrl+S** saves the SQL text. Switching databases clears tabs and history. Studio offers to save each edited script before switching databases, closing a tab or quitting. Cancel to keep working.

> **Pre-Preview** · Use test data and keep independent backups. Future versions may change the file format. Only one process can open a Classic file at a time. If the status bar says **Temporary**, save a backup before closing Studio.

### Choose a file format

| Format | How Studio uses memory |
|---|---|
| **Paged** · recommended default | Reads pages from disk when needed. Studio starts new databases with a 16 MiB page cache. |
| **Classic v1** | Loads all rows into memory when you open the file. The built-in Atelier example uses this original file format. |

Use **Open** for an existing file. Studio detects its format automatically and shows it at the left of the status bar. Hover over **Paged** to see the configured page cache size.

The page cache is only part of Studio’s memory use. Paged queries have a separate 16 MiB working budget for retained rows and groups. A query that exceeds this budget can fail. Select only the columns you need, filter on an indexed field and use `LIMIT 100` to restrict the rows returned. Filtering in the results pane happens after Studio receives the rows.

## Remove or restore a database

Switch to a different database and close any other apps using the file. Select the **trash icon** beside **Open**, choose the closed `.oxdb` file and confirm the full path. Studio checks the file and moves it to a unique folder inside **OxiginDB Trash** beside the original. This local folder is separate from the Windows Recycle Bin.

Choose **Yes** at the restore prompt to undo immediately. Later, move the file back manually under an unused name. Studio refuses managed web database folders and linked paths. On non-Windows systems the drive must support hard links.

## Windows shortcuts

| Action | Keys |
|---|---|
| Run selection or tab | **Ctrl+Enter** or **F5** |
| New query | **Ctrl+T** |
| Query builder | **Ctrl+J** |
| Close current tab | **Ctrl+W** |
| Find a table and open the first match | **Ctrl+K**, then **Enter** |
| Filter results | **Ctrl+F** |
| Clear active search and return to SQL | **Esc** |
| Focus the SQL editor | **Ctrl+E** |
| Expand or restore results | **F6** |
| Show SQL suggestions | **Ctrl+Space** |
| Navigate, accept or dismiss suggestions | **↑** or **↓**, **Enter** or **Tab**, **Esc** |
| Open or save a SQL script | **Ctrl+O** or **Ctrl+S** |
| Toggle Explorer | **Ctrl+B** |
| Open help | **F1** |

[Project overview](../README.md) · [Console guide](../CLI.md) · [Web guide](../WEB.md)
