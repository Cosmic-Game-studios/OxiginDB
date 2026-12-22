# OxiginDB Web · v0.3.0 · Pre-Preview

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

## Work with your results

[![Inspecting an order in OxiginDB Web](docs/Web-demo.png)](docs/Web-demo.png)

- Select the arrow beside a table to see column names, data types and primary keys. Select its name to query it.
- The editor keeps up to 1,000 rows per result, subject to a 2 MiB size estimate. Each `SELECT` can produce one extra row to detect truncation. **At least 1001 rows** means the total may be higher. Use `COUNT(*)` for an exact count or a stable `ORDER BY` with `LIMIT` and `OFFSET` to fetch another page.
- Press Enter in **Filter rows** to filter the retained rows. Select a column heading to change the sort order. Each query tab keeps its own sort, filter, page and result view.
- Select a **row number** to see untruncated values, types, empty strings and SQL nulls. Use the arrows in the detail pane to move between rows, including across page boundaries.
- Drag the lower edge of the editor to resize it. Editor controls keep the current SQL when navigating inside the workspace. A notice identifies results from an earlier version of the draft. Reopen the last closed tab with the history icon next to **Help**. Restoring SQL never executes it.
- Web tabs in the same browser profile share a session. An outdated editor form will show a warning and skip the action. Copy your SQL before switching databases, signing out or leaving the page.

## Create and switch databases

1. Sign in as Admin. Copy any SQL you want to keep. Switching databases resets the open query tabs and session history.
2. Click **New database** in the top bar. Enter a name such as `my_shop` without the extension.
3. Choose a storage mode. **Paged** is selected by default. It reads pages from disk on demand and saves a 16 MiB page cache setting in the file. **Classic v1** uses the original file format and loads all rows into memory when opened.
4. Select **Create database**. OxiginDB creates a new, empty file and switches your session to it. An existing database is never overwritten. The sidebar and **Databases** page show the current mode and, for Paged, the configured cache size.
5. Use **Import CSV** or review the first table example in the editor. Choose **Write controls → Apply changes** to run that example. The example stays unexecuted until you choose to apply it.
6. Click the current database name in the sidebar to switch back. Admins can reopen these databases after a server restart. Viewers remain on the startup database.

The page cache is one part of memory use. Query results, sorts, joins, analytics, imports and browser sessions can require additional memory. A row limit bounds the output of a query. Some operations still read more rows to compute that output.

[![A new empty database with an editable first table example](docs/Web.png)](docs/Web.png)

The default server keeps new databases in `Daten\Web.oxdb.databases\` beside the default file. With `--db PATH` the folder is `PATH.databases`. For example, `--db team.oxdb` keeps `my_shop` in `team.oxdb.databases\my_shop.oxdb`. Stop the server or switch every session away from a managed database before opening its file in Studio or the CLI. Keep this folder together with the startup file when moving your workspace.

From the Rust source directory, run the web application and its tests with these commands.

~~~powershell
cargo run --release --locked --no-default-features --features web --bin OxiginWeb -- --no-open
cargo test --locked --no-default-features --features web --bin OxiginWeb
~~~

## Delete and restore a database

As Admin, revoke the database's API keys and switch every active session to another database. Select **Databases**, click **Delete**, type the exact name and confirm **Move to Trash**. **Restore** returns the file without replacing an existing database. The managed folder reserves names in its `.trash` subfolder. The startup database stays protected.

Trash retains the complete file on disk. It is recoverable and does not securely erase data or free disk space. Keep a separate backup.

## Choose who can make changes

Each launch generates two tokens and prints them in the console. Keep both private. Each token grants its role to anyone who can reach the local service and enter that token.

| Role | Access |
|---|---|
| Admin | Read and change data, run SQL batches, manage schema and import data |
| Viewer | Browse and export data, run read-only SQL such as SELECT and EXPLAIN |

The browser opens automatically with a one-time Admin link that expires after 60 seconds. Successful use consumes the code and redirects to the root page. For manual login, open the exact address printed in the console and paste a token into the sign-in form. Use **Sign out** before changing roles. Restart the server to invalidate both tokens and all browser sessions.

For two independent sessions on the same machine, open the printed address in separate browser profiles, or use one regular window and one private window. Windows in the same profile share a session. Each session has its own active database, worksheet tabs and history. Sessions connected to the same database see the same committed data. Reload stale pages after a database switch. Save important queries separately before signing out or stopping the server.

## Scope and limits

- The service binds to IPv4 loopback only. Keep it on a trusted local machine. This build uses local HTTP, shared role tokens and temporary sessions. It has no individual user directory, TLS termination, per-table permissions or audit trail. Avoid port forwarding and reverse proxies.
- Both roles can read the entire database. Keep tokens out of URLs, logs, screenshots and recorded terminals. Other services on the same host can receive browser cookies on other ports. Use a dedicated browser profile and avoid untrusted local services.
- Up to 32 sessions can be active. A session expires after 60 minutes of inactivity. Sign out to release one immediately. Up to eight workspace requests run concurrently. Requests within one session are serialized.
- A form submission can contain up to 8 MiB **after URL encoding**, including all fields. The login form has a 4 KiB limit. CSV import uses form text. Editor and result limits apply separately. CSV export includes the retained result rows in the current filter and sort order.
- Browser forms send a same-origin POST. Workspace actions require a per-session CSRF value. A stale page from a different session may be rejected. Reload the page before resubmitting. After a lost connection, check the database before repeating a change.
