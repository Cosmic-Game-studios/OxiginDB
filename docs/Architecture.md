# OxiginDB architecture

OxiginDB is a Rust library with three applications. Each open database keeps its tables and indexes in memory. For a file-backed database, the `.oxdb` file is the transaction log. Opening the file rebuilds the in-memory state by replaying the log.

This design makes indexed reads independent of disk access once the database is open. It also means the working set must fit in memory, and startup time grows with the history of writes.

## Entry points

| Component | How it reaches the engine |
|---|---|
| [Rust library](../src/lib.rs) | Embed `oxigindb::Database` directly. Share one handle across threads with `Arc<Database>`. |
| [Console](../src/main.rs) | Run SQL locally or use `connect` to reach a `serve` process. The [TCP protocol](../src/net.rs) uses one authenticated, newline-delimited JSON request per connection on IPv4 loopback, by default on port 7432. |
| [Studio](../src/studio/main.rs) | The native egui application owns a database handle and runs queries on a worker thread. |
| [Web](../src/web/main.rs) | An Axum server listens on IPv4 loopback, by default on port 7433. Each browser session has a [workspace](../src/web/workspace.rs) and a selected database. The [catalog](../src/web/catalog.rs) lets sessions share open databases by name. |

The [HTTP API](../API.md) shares Web's open database handles. Each key pins one database until revocation or shutdown. The [MCP process](../src/mcp/main.rs) maps stdio requests to those loopback endpoints. The separate [MySQL bridge](../MYSQL.md) opens a single external connection for metadata or confirmed maintenance.

Studio and Web embed the library independently. Neither needs the TCP server. A database file has an exclusive lock for the lifetime of its open handle. To use one file from several clients, connect to the same server process. The TCP and HTTP services use separate protocols and credentials.

## How one request runs

```mermaid
flowchart TD
    A[SQL text] --> B[Parser]
    P[Prepared statement] -->|Bind values| C[Typed statement batch]
    B --> C
    C --> D{Write or explicit rollback?}
    D -->|No| E[Shared lock and query execution]
    D -->|Yes| F[Exclusive lock and undo records]
    F -->|File-backed commit| G[Append and sync one log frame]
    F -->|Execution error or rollback| H[Undo changes]
    G -->|Write error| H
```

The [parser](../src/parser.rs) builds a batch of [typed statements](../src/model.rs) before the database lock is acquired. A [prepared statement](../src/prepared.rs) caches a single parsed statement. For `SELECT` and `EXPLAIN`, the executor borrows typed parameters and the syntax tree for the duration of a read. Writes bind values into a private copy. Each execution resolves names, types and indexes against the current schema. Studio and Web share a parsed [`SqlBatch`](../src/batch.rs) across inspection, execution and explanation.

**One call to `Database::execute` is one transaction.** A batch can include reads and writes. Later statements see earlier changes in that batch. A successful commit returns the last statement’s result. Optional `BEGIN` and `COMMIT` or `ROLLBACK` must enclose the entire batch in one request. A rollback discards the changes and returns a status message.

Read-only requests can run concurrently. A writer holds the database-wide write lock through execution and log synchronization. The [engine](../src/engine.rs) records enough information to undo changes to rows, indexes and schema if any statement fails. Long reads can delay writers, and a writer blocks readers until it releases the lock.

## Rows and query plans

Each table stores rows in a `BTreeMap` keyed by an internal row ID. A primary key maps a user value to one ID. A secondary index maps a value to one or more IDs. Changing a primary key leaves the internal row ID unchanged.

The [query executor](../src/query.rs) resolves column references, chooses a scan or an indexed lookup, then evaluates the filter. An equality join uses an index on the right table when available or builds a temporary hash table. The SQL subset supports one inner or left equality join per query. Some `COUNT(*)` queries can use the table size or the number of index matches directly.

Run this batch in an empty database. The first step in the plan is `Index Seek`. Run `DROP INDEX by_region` and repeat just the `EXPLAIN` statement to see `Table Scan` instead.

```sql
CREATE TABLE orders (id INTEGER PRIMARY KEY, region TEXT);
INSERT INTO orders VALUES (1, 'North'), (2, 'West');
CREATE INDEX by_region ON orders(region);
EXPLAIN SELECT id FROM orders WHERE region = 'West';
```

[CSV import and profiling](../src/analytics.rs) operate on these same tables. An import commits table creation and inserts together. A profile holds a read lock and can distribute column calculations across Rayon workers. [JSON documents and key-value entries](../src/multimodel.rs) occupy reserved tables created on first write. Direct SQL can reach those tables, so avoid changing their schema.

## File lifecycle and recovery

| Rust API | Behavior |
|---|---|
| `Database::memory()` | Keeps state only in this process and skips the log. |
| `Database::create(path)` | Atomically reserves a new file. An existing path, even an empty file, causes an error. |
| `Database::open_existing(path)` | Requires an existing database with a valid header. |
| `Database::open(path)` | Opens an existing database or initializes a missing or empty file. |

The [log implementation](../src/wal.rs) writes a versioned file header. Each committed write batch adds a frame containing the mutations as serialized JSON, with a **128 MiB limit per payload**. The frame uses separate CRC32 checksums for its payload and its header. The header checksum includes the frame’s file offset. The writer calls `sync_all` before releasing the changes to readers.

On reopen, recovery checks each frame and replays its mutations in order. A recognizable, incomplete final frame is truncated to the last complete boundary. An impossible partial header, invalid payload prefix, checksum mismatch, invalid file version or replay error stops recovery. Before appending, the writer checks that the file length still matches the committed boundary. An unexpected length change disables further writes on that handle. If a failed append also fails to restore the previous file length and synchronize it, further writes are disabled. Reopen the database and verify the last transaction before retrying.

The log retains earlier values after updates and deletes. There is no automatic compaction. [`Database::snapshot`](../src/snapshot.rs) writes the current tables, rows and index definitions into a separate file without overwriting an existing destination. Other readers can continue during the copy, while writers wait. The backup writer reads the new frames back to verify their checksums and structure before publishing the snapshot. The original file and its history remain intact.

This pre-preview has no replication or automatic failover. Keep independent backups. Future builds may change the file format or replay semantics. The [integration tests](../tests/database.rs) demonstrate how to verify committed rows, indexes, locking and rollback through the public API.

## Automatic indexes and vector retrieval

The [adaptive index cache](../src/optimize.rs) belongs to each in-memory table. After repeated, selective scans it can build a sorted map from a hash to candidate row IDs. The executor rechecks predicates before returning matches. Mutations invalidate the cache. Temporary indexes never enter the transaction log or snapshots. See [eligibility and limits](../OPTIMIZE.md).

The [vector store](../src/vector.rs) uses a reserved SQL table with a composite key encoded in a single primary column. An exact cosine search restricts the scan to one collection and keeps a bounded heap of the highest scoring passages. [Vector conventions](../VECTOR.md) describe model selection and dimensions.
