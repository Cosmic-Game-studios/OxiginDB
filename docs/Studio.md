# OxiginDB Studio

Studio is the native desktop SQL editor for OxiginDB. Open `OxiginStudio.exe` from a writable folder to explore the fictional Atelier shop. Switch between **EN** and **DE** in the toolbar. Table names, data and SQL stay as written.

[![Studio showing the Orders query, table explorer and results](Studio.png)](Studio.png)

## Find an action, table or open tab

Press **Ctrl+K** or select **Commands** in the top bar. Type a name, move with **↑** and **↓**, then press **Enter**. Use **Tab** or **Shift+Tab** to change categories. **Esc** returns to the previous control.

[![Studio command search with matching actions, tables and open tabs](Studio-commands.png)](Studio-commands.png)

Try typing `kunden` in the sample database. Choosing a table previews up to 250 rows. Choosing an open tab switches to it and leaves its SQL untouched. The palette has no command to run an editor script. Press **F1** for an overview of shortcuts.

### Recover a closed query

**Ctrl+Shift+R** reopens the most recently closed script in a fresh tab without executing it. Unsaved text keeps its unsaved indicator. Studio keeps up to eight nonempty scripts in memory, with a combined limit of 4 MiB. Larger scripts skip recovery. Closing Studio or switching databases clears this list. Save important work with **Ctrl+S**.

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

- **Explorer** — Press **Ctrl+Shift+F**, type part of a table name and press **Enter** to open the first match. Expand the arrow to inspect columns. Click a column name to copy its quoted SQL identifier.
- **Results** — Click a header to cycle through ascending, descending and original order. Click a cell to copy its value. **Ctrl+F** filters the returned rows and shows the matching count. **Esc** clears the active search and returns to the editor.
- **Chart** — Studio plots up to ten rows in the current sort and filter order. Drag the divider upward to make room.
- **CSV** — Export the filtered result in its current order, including rows beyond the chart. Both `NULL` and empty strings produce empty fields.
- **Explain** — Select a single `SELECT` statement to inspect its plan. **History** keeps up to 80 recent runs. Click one to reopen its SQL in a new tab.

### Read one row at a time

Press **Ctrl+G** to select a cell. Use the arrow keys to move, **Page Up** or **Page Down** to move a screenful and **Ctrl+Home** or **Ctrl+End** for the first or last row. **Home** and **End** move to the first and last column. A click on a cell also copies its value.

Click a row number or press **Enter** on a selected cell to open **Row details**. Use **↑** and **↓** to browse the current sort and filter order. Long text previews end after 4,096 characters. The copy button beside a field copies its complete value. **Esc** returns to the selected cell.

[![Inspecting an order in Studio](Studio-row.png)](Studio-row.png)

**Ctrl+C** copies the selected value. **Ctrl+Shift+C** copies the row as tab-separated text without headers. Null fields are empty in a copied row. The copy icon in the results toolbar copies the entire filtered table with headers.

## Create your own database

![Choose your columns, primary key and required values in Studio](New-table.png)

1. Select **New database** and keep **Paged** selected. Click **Choose file…** and enter a new name such as `shop.oxdb`.
2. Select **Create table** in the empty results pane. Name the table `products` and keep the two suggested columns. The `id` primary key requires a unique whole number for each row.
3. Choose **Add column**. Name it `available` and select **Yes / No**. Check **Required** if every row must supply a value.
4. Choose **Create table**. Studio opens a preview of the empty table. To review the generated statement first, choose **Open as SQL** instead. This opens a draft without creating anything.

Use the **+** beside **Explorer** to add another table. **Open** switches to an existing database. Studio offers to save edited scripts before switching databases, closing a tab or quitting. Cancel to keep working. Switching databases clears the previous tabs and query history.

### Work with SQL

The **First table** example in a new database waits for you to run it. Highlight a statement to see the selected character count. **Copy SQL** copies the selection or the whole tab.

- **Preview** tests the SQL and rolls back every change. Leave out explicit transaction commands. Previews stay out of History.
- **Run query** applies the tab. **Run selected** applies just the selection. Each run is one transaction. If a statement fails, OxiginDB rolls back the run. Studio shows the last result.
- **Backup** saves a compact database copy under a new name. **Ctrl+S** saves the SQL text.

> **Pre-Preview** · Use test data and keep independent backups. Future versions may change the file format. Only one process can open a Classic file at a time. If the status bar says **Temporary**, save a backup before closing Studio.

### Choose a file format

| Format | How Studio uses memory |
|---|---|
| **Paged** · recommended default | Reads pages from disk when needed. Studio starts new databases with a 16 MiB page cache. |
| **Classic v1** | Loads all rows into memory when you open the file. The built-in Atelier example uses this original file format. |

Use **Open** for an existing file. Studio detects its format automatically and shows it at the left of the status bar. Hover over **Paged** to see the configured page cache size.

The page cache is only part of Studio’s memory use. Paged queries have a separate 16 MiB working budget for retained rows and groups. A query that exceeds this budget can fail. Select only the columns you need, filter on an indexed field and use `LIMIT 100` to restrict the rows returned. Filtering in the results pane happens after Studio receives the rows.

## Migrate data into a new database

![Select a configured source and preview the transfer](Migrate-Studio.png)

Configure a source in the environment that launches Studio. Keep connection strings out of scripts, screenshots and SQL. Use a read-only account for live databases.

| Source | Environment variable | Value |
|---|---|---|
| MySQL | `OXIGIN_MIGRATE_MYSQL_URL` | MySQL connection URL |
| PostgreSQL | `OXIGIN_MIGRATE_POSTGRES_URL` | PostgreSQL connection URL |
| Local bundle | `OXIGIN_IMPORT_BUNDLE` | Path to an OxiginDB import bundle |

1. Choose **Migrate** in Explorer or **Migrate…** in **New database**. The copy icon copies only the variable name. **Configured** means Studio found the setting. Select **Preview migration** to check the source. Builds without the live connectors can still import bundles.
2. Select each table to review its columns, primary key and indexes. Read the warnings and check that all listed tables belong in the new file.
3. Check the approval box and select **Choose new file…**. Enter an unused `.oxdb` name. The import creates a separate Paged database and leaves the current workspace open. If the schema or warnings change, review a fresh preview.
4. Check the report for the number of tables, rows and secondary indexes copied. Select **Open database** to inspect the new file or **Close** to return to the previous workspace.

## Remove or restore a database

Switch to a different database and close any other apps using the file. Select the **trash icon** beside **Open**, choose the closed `.oxdb` file and confirm the full path. Studio checks the file and moves it to a unique folder inside **OxiginDB Trash** beside the original. This local folder is separate from the Windows Recycle Bin.

Choose **Yes** at the restore prompt to undo immediately. Later, move the file back manually under an unused name. Studio refuses managed web database folders and linked paths. On non-Windows systems the drive must support hard links.

## Windows shortcuts

| Action | Keys |
|---|---|
| New database | **Ctrl+N** |
| Open an existing database | **Ctrl+Shift+O** |
| Create a table without SQL | **Ctrl+Shift+T** |
| Migrate data | **Ctrl+Shift+M** |
| Run selection or tab | **Ctrl+Enter** or **F5** |
| New query | **Ctrl+T** |
| Query builder | **Ctrl+J** |
| Close current tab | **Ctrl+W** |
| Find actions, tables and tabs | **Ctrl+K** |
| Switch to previous or next tab | **Ctrl+Page Up** or **Ctrl+Page Down** |
| Reopen the last closed script | **Ctrl+Shift+R** |
| Filter tables in Explorer | **Ctrl+Shift+F** |
| Filter results | **Ctrl+F** |
| Select a result cell | **Ctrl+G** |
| Open row details | **Enter** with a cell selected |
| Copy the selected value or row | **Ctrl+C** or **Ctrl+Shift+C** |
| Clear active search and return to SQL | **Esc** |
| Focus the SQL editor | **Ctrl+E** |
| Expand or restore results | **F6** |
| Show SQL suggestions | **Ctrl+Space** |
| Navigate, accept or dismiss suggestions | **↑** or **↓**, **Enter** or **Tab**, **Esc** |
| Open or save a SQL script | **Ctrl+O** or **Ctrl+S** |
| Toggle Explorer | **Ctrl+B** |
| Open help | **F1** |

[Project overview](../README.md) · [Console guide](../CLI.md) · [Web guide](../WEB.md)
