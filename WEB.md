# OxiginDB Web · v0.7.0 · Pre-Preview

Open the Windows executable to run a database and its browser interface on the same computer. Leave the console open while you work. Press **Ctrl+C** in that console to stop the server.

## Start a workspace

Run these examples from the folder containing the executable. Pick one command per instance.

~~~powershell
# Launch the demo and open a browser as Admin
.\OxiginWeb.exe

# Start a separate database without example data or automatic sign-in
.\OxiginWeb.exe --db .\team.oxdb --no-open

# Let the OS choose an available port
.\OxiginWeb.exe --port 0
~~~

By default the server listens at [127.0.0.1 on port 7433](http://127.0.0.1:7433/) and uses `Daten\Web.oxdb` beside the executable. It adds demo data only when creating the default file. Use `--db PATH` for your own data. An explicit path opens an existing database or creates one in an existing directory. Relative paths resolve from your working directory. Close other OxiginDB programs using that file before you open it.

The sign-in screen and sidebar display the release. You can also run `./OxiginWeb.exe --version`. The console reports the startup file's storage mode. Web recognizes existing Paged and Classic v1 files automatically. A new startup file uses Classic v1.

## Build a visual query

Choose **Visual editor**. On the sample database, select columns from **orders** and **customers**, connect **customer_id** to **id**, and choose **Update preview**. **Open in editor** creates a draft. Inspect the SQL before selecting **Run**. [Visual editor guide](docs/Designer.md).

## Agents, vectors and indexing

1. Select the intended database first. Under **Agents & API**, create a read-only key, copy it once and store it privately. Use [OxiginMCP](MCP.md) for a coding agent or the [REST endpoints](API.md) for an application.
2. Open **Vector search** to store a passage, JSON metadata and an embedding. Supply vectors from the same external model when searching. The results show cosine similarity and source metadata. [Vector guide](VECTOR.md).
3. On Classic v1, review **Automatic indexing** under **Agents & API** to see how often a temporary index served a query. [Eligibility and memory limits](OPTIMIZE.md). Paged databases index primary keys automatically. Use `CREATE INDEX` for secondary disk indexes.

## Keyboard shortcuts

Choose **Quick command** in the header or press **Ctrl+K**. Search for a table, workspace page, open tab or action. Select with **↑** and **↓**, then press **Enter**. Try `orders` in the sample database. Entering a read-only SQL statement opens it in a new tab and runs it. Use **Esc** to close the menu.

[![Searching for commands and tables in Web](docs/Web-commands.png)](docs/Web-commands.png)

| Task | Shortcut |
| --- | --- |
| Open Quick command | Ctrl+K |
| Run the full read-only batch from the editor | Ctrl+Enter |
| Keep a SQL draft in this session | Ctrl+S in the editor |
| Select a result cell | Ctrl+G |
| Move in the current page | Arrow keys, Home and End |
| Copy the selected value | Ctrl+C |
| Inspect the selected row | Enter |
| Apply a row filter | Enter in Filter rows |

On macOS, use **⌘** in place of **Ctrl**. These shortcuts use a local browser script. If a browser reserves a shortcut, use the matching button. Basic navigation, queries, forms and CSV download work without JavaScript. Only display preferences such as row density go into tab storage. The server keeps SQL drafts in session memory.

## Work with your results

[![Inspecting an order in OxiginDB Web](docs/Web-demo.png)](docs/Web-demo.png)

- Type part of a name in **Find a table**. Press **Enter** to query the first matching table. Collapse the sidebar or the SQL editor to give the grid more space. Use **Compact rows** next to CSV for a denser view.
- Click a cell and choose **Copy value** to copy the full, unformatted value. **Copy row** places the row on the clipboard as tab-separated text. Use **CSV** for the filtered result in its current sort order.
- Select the arrow beside a table to see column names, data types and primary keys. Select its name to query it.
- The editor keeps up to 1,000 rows per result, subject to a 2 MiB size estimate. Each `SELECT` can produce one extra row to detect truncation. **At least 1001 rows** means the total may be higher. Use `COUNT(*)` for an exact count or a stable `ORDER BY` with `LIMIT` and `OFFSET` to fetch another page.
- Press Enter in **Filter rows** to filter the retained rows. Select a column heading to change the sort order. Each query tab keeps its own sort, filter, page and result view.
- Select a **row number** to see untruncated values, types, empty strings and SQL nulls. Use the arrows in the detail pane to move between rows, including across page boundaries.
- Drag the lower edge of the editor to resize it. Editor controls keep the current SQL when navigating inside the workspace. A notice identifies results from an earlier version of the draft. Reopen the last closed tab with the history icon next to **Help**. Restoring SQL never executes it.
- Web tabs in the same browser profile share a session. An outdated editor form will show a warning and skip the action. Save important scripts outside Web before signing out or stopping the server.

## Create and switch databases

![Tables, connected database, storage and local files](docs/Databases.png)

1. Sign in as Admin. If browser scripts are disabled, use **Save draft** before creating another database.
2. Click **New database** in the top bar. Enter a name such as `my_shop` without the extension.
3. Choose a storage mode. **Paged** is selected by default. It reads pages from disk on demand. Set the page cache to 4, 8, 16, 32 or 64 MiB. The file remembers your choice, with 16 MiB as the default. **Classic v1** uses the original file format and loads all rows into memory when opened.
4. Select **Create database**. OxiginDB creates a new, empty file and switches your session to it. An existing database is never overwritten. The sidebar and **Databases** page show the current mode and, for Paged, the configured cache size.
5. In **Databases**, use **Create your first table** to build a table visually or **Import CSV** to load records into a new table. The SQL editor still offers a separate example.
6. Click the current database name in the sidebar to switch back. Admins can reopen these databases after a server restart. Viewers remain on the startup database.

**Session limits.** Each database can have 12 open SQL tabs of up to 128 KiB each. On a switch, Web keeps the tabs and last closed query of up to eight inactive databases, subject to a combined 4 MiB limit. It drops the oldest inactive drafts first. Reopening restores the selected tab without running it. Results, plans, filters and query history are cleared. Moving a database to Trash invalidates its saved tabs. Stop Web before replacing a database file externally.

The page cache is one part of memory use. Query results, sorts, joins, analytics, imports and browser sessions can require additional memory. A row limit bounds the output of a query. Some operations still read more rows to compute that output.

[![An empty Paged database and the first table form](docs/Web.png)](docs/Web.png)

The default server keeps new databases in `Daten\Web.oxdb.databases\` beside the default file. With `--db PATH` the folder is `PATH.databases`. For example, `--db team.oxdb` keeps `my_shop` in `team.oxdb.databases\my_shop.oxdb`. Stop the server or switch every session away from a managed database before opening its file in Studio or the CLI. Keep this folder together with the startup file when moving your workspace.

### Build your first table

[Open the phone layout](docs/Mobile-Web.png)

1. Open **Databases**. In an empty database, the form opens automatically for Admins. Otherwise click **Create table**.
2. Name the table `projects`. Keep `id` as the integer primary key and `name` as a text column. Check **Required** if every row must have a name. Supply a unique key when inserting each row.
3. Choose **Add more columns** to add up to three further fields. For example, enter `active` and choose **True / false**. Leave unused rows blank. Names begin with a letter, allow up to 48 ASCII letters, digits or underscores and are saved in lowercase.
4. Choose **Create table**, then **Schema** to inspect the result. **Visual editor** helps build a query. **Connect a coding agent** opens the key setup page for the active database.

The form creates an empty table with one integer or text primary key. Use **Import CSV** for a separate, populated table or the SQL editor for larger schemas. The Databases overview counts user tables and rows. File size includes internal storage.

### Add a row without SQL

[![Adding a project in Data explorer](docs/Web-add-row.png)](docs/Web-add-row.png)

1. Choose **Add first row** after creating the table, or open **Data explorer**, select a table and choose **Add row**. This action is available to Admins.
2. Enter a unique `id`, for example `101`, and type `Field notes` in `name`. Leave an optional value blank for SQL `NULL`. Choose **Save empty text** to insert a zero-length string instead.
3. Choose **Review row**. Check the database, table, column types and values. **Edit** returns to the form. **Insert row** writes one record. **Cancel** discards the draft.
4. Choose **Query** to read the table. To add another record, return to **Data explorer**.

This form supports up to 240 columns and 128 KiB of input per row. Finish or cancel a reviewed row before switching databases. Avoid changing or replacing a table during review. Web rechecks its columns and indexes before insertion, but a table recreated with the same definition can look identical.

### Migrate from a bundle, MySQL or PostgreSQL

![Review the target schema before approving import](docs/Migrate-Web.png)

Web Admins can copy all tables from a configured source into a **new Paged database**. Keep the Web instance and its Admin token private. Anyone signed in as Admin can read configured sources through a migration.

1. In a private terminal, configure the source in the Web process environment before launch. Use `OXIGIN_IMPORT_BUNDLE` for the path to a typed OxiginDB bundle, `OXIGIN_MIGRATE_MYSQL_URL` for MySQL or `OXIGIN_MIGRATE_POSTGRES_URL` for PostgreSQL. Use a read-only account. Keep connection strings, paths and secrets out of the browser and agent prompts. Both live connectors require the `mysql` build feature.
2. Open **Databases → Migrate database**. Select the configured source and choose an unused database name without an extension. **Configured** means the variable is present. Select **Preview migration** to read the source.
3. Click **Refresh status** while the background worker runs. Review every proposed table, column type, primary key, index and warning. **Discard preview** returns to setup without creating a database.
4. Check the approval box and select **Approve and import**. Web reads a fresh snapshot and rechecks the reviewed schema and warnings. Rows may have changed since preview. A change to the plan requires another review. The verified file uses an 8 MiB page cache.
5. Keep the server running. Check **Databases → Check migration** or **Migration report** for verified table, row and secondary index counts. The active database stays open until you choose to switch. An existing file or reserved Trash name blocks the import.

Each session can have one preview or copy in progress. Two migration workers are available across the server. Web rejects previews over 256 KiB or 4,096 combined tables, columns, indexes and warnings. A partial preview cannot be approved. Closing the page does not cancel an approved import.

## Run from source

From the Rust source directory, run the web application and its tests with these commands. Add the `mysql` feature alongside `web` for live migrations.

~~~powershell
cargo run --release --locked --no-default-features --features web --bin OxiginWeb -- --no-open
cargo test --locked --no-default-features --features web --bin OxiginWeb
~~~

## Delete and restore a database

As Admin, revoke the database's API keys and switch every active session to another database. Select **Databases**, click **Delete**, type the exact name and confirm **Move to Trash**. **Restore** returns the file without replacing an existing database. The managed folder reserves names in its `.trash` subfolder. The startup database stays protected.

Trash retains the complete file on disk. It is recoverable and does not securely erase data or free disk space. Keep a separate backup.

## Choose who can make changes

By default, each launch generates two tokens and prints them in the console. Keep both private. Each token grants its role to anyone who can reach the local service and enter that token.

| Role | Access |
|---|---|
| Admin | Read and change data, run SQL batches, manage schema and import data |
| Viewer | Browse and export data, run read-only SQL such as SELECT and EXPLAIN |

The browser opens automatically with a one-time Admin link that expires after 60 seconds. Successful use consumes the code and redirects to the root page. For manual login, open the exact address printed in the console and paste a token into the sign-in form. Use **Sign out** before changing roles. Restarting invalidates generated tokens and all browser sessions.

Use **`--no-token-log`** to hide both role tokens. Only in this mode, Web accepts optional `OXIGIN_ADMIN_TOKEN` and `OXIGIN_VIEWER_TOKEN` values from a private launch environment. Generate a separate random 64-character hexadecimal value for each role with `OxiginWeb --generate-key` and protect its output. Use distinct values for API keys. Unspecified role tokens stay random and hidden. With both `--no-open` and `--no-token-log`, configure a token for each role you intend to use manually. Otherwise only configured API integrations can connect. Rotate configured secrets in the launch environment and restart if a credential leaks.

Web accepts browser credentials through the login form only. After five failed form sign-ins in 60 seconds, the whole local server temporarily rejects further sign-ins with HTTP 429 and a `Retry-After` delay. The one-time browser link is separate from the role tokens. Use `--no-open` to skip this link.

Check **Agents & API → Browser sessions** for remaining time. An Admin can **End other sessions** after confirming the loss of their drafts. This leaves the current session, login tokens, issued API keys and work already running intact. Revoke API keys separately. Expired and revoked sessions cannot start new work.

For two independent sessions on the same machine, open the printed address in separate browser profiles, or use one regular window and one private window. Windows in the same profile share a session. Each session has its own active database, worksheet tabs and history. Sessions connected to the same database see the same committed data. Reload stale pages after a database switch. Save important queries separately before signing out or stopping the server.

## Schedule encrypted backups

Backups are off by default. To enable them, configure the server environment before launching Web. Use a private, existing folder dedicated to one Web instance, with enough space for the archives. Save the passphrase separately. Losing it prevents recovery. Web never accepts a backup path or passphrase from the browser.

| Variable | Setting |
|---|---|
| `OXIGIN_BACKUP_DIR` | Absolute directory path. Setting this enables the scheduler. Linked destination folders are refused. |
| `OXIGIN_BACKUP_PASSPHRASE` | Required when enabled. Use a long, unique, single-line secret of 12–1,024 UTF-8 bytes. |
| `OXIGIN_BACKUP_DATABASES` | Optional comma-separated list of up to seven managed database names, spelled as in Web. The startup database is always included. |
| `OXIGIN_BACKUP_MINUTES` | Delay after each run, 5–10,080 minutes. Defaults to 1,440. |
| `OXIGIN_BACKUP_MAX_FILES` | Folder limit of 1–512 archives. Defaults to 64. Allow at least one full run. |

This PowerShell 7.1+ example assumes an existing backup folder and a separately generated Admin token. In a private shell, supply both secrets at the masked prompts.

~~~powershell
$env:OXIGIN_BACKUP_DIR = (Resolve-Path .\PrivateBackups).Path
$env:OXIGIN_BACKUP_PASSPHRASE = Read-Host 'Backup passphrase' -MaskInput
$env:OXIGIN_ADMIN_TOKEN = Read-Host 'Admin token' -MaskInput
try {
    .\OxiginWeb.exe --db .\team.oxdb --no-open --no-token-log
} finally {
    Remove-Item Env:OXIGIN_ADMIN_TOKEN, Env:OXIGIN_BACKUP_PASSPHRASE
}
~~~

The first run starts at launch. A single worker handles one database at a time and waits a full interval after each attempt. A run creates independent snapshots of the startup file and each explicitly selected managed database. Switching the active database does not change this list. Each archive uses a fresh name ending in `-startup.oxbak` or `-managed-NAME.oxbak`. File names reveal the managed names. A failed database can leave a partial set of valid archives.

As Admin, refresh **Agents & API → Encrypted backups** for the configured coverage, most recent result and age of the last complete run since launch. When the folder lacks room for a full run, the worker pauses until a later interval. It counts all `.oxbak` entries, scans up to 4,096 directory entries and never deletes older files. Verify and archive older backups elsewhere to free slots. The count limits files, not bytes. Monitor free space in both the destination and system temporary directory.

### Recover to a new file

Stop applications using the recovery destination. In a private PowerShell 7.1+ shell, set the original passphrase and choose a new output file. Replace the sample archive name with the actual one.

~~~powershell
$env:OXIGIN_BACKUP_PASSPHRASE = Read-Host 'Original backup passphrase' -MaskInput
try {
    .\oxigindb.exe verify-backup .\PrivateBackups\example.oxbak
    if ($LASTEXITCODE -eq 0) {
        .\oxigindb.exe restore .\PrivateBackups\example.oxbak .\recovered.oxdb
    }
} finally {
    Remove-Item Env:OXIGIN_BACKUP_PASSPHRASE
}
~~~

After a successful restore, inspect the new database separately with `OxiginWeb --db .\recovered.oxdb --port 0`. Verify expected tables and recent records before changing any live configuration. The archive is encrypted. The live database, private temporary snapshot and recovered file contain plaintext. Protect those locations too. See [encrypted backup details](docs/EncryptedBackups.md).

## Scope and limits

- The service binds to IPv4 loopback only. Keep it on a trusted local machine. This build uses local HTTP, shared role tokens and temporary sessions. It has no individual user directory, TLS termination, per-table permissions or audit trail. Avoid port forwarding and reverse proxies.
- Both roles can read the entire database. Keep tokens out of URLs, logs, screenshots and recorded terminals. Other services on the same host can receive browser cookies on other ports. Use a dedicated browser profile and avoid untrusted local services.
- Up to 32 sessions can be active. A session expires after 60 minutes of inactivity or 8 hours from login, whichever comes first. Sign out to release one immediately. Up to eight workspace requests run concurrently. Requests within one session are serialized.
- A form submission can contain up to 8 MiB **after URL encoding**, including all fields. The login form has a 4 KiB limit. CSV import uses form text. Editor and result limits apply separately. CSV export includes the retained result rows in the current filter and sort order.
- Browser forms send a same-origin POST. Workspace actions require a per-session CSRF value. A stale page from a different session may be rejected. Reload the page before resubmitting. After a lost connection, check the database before repeating a change.
