# Paged storage

Paged is the default choice when creating a database from the **New database** dialog in Web or Studio. It keeps records and index pages in one local `.oxdb` file. The same choice is available from the console.

| Choose | When it fits | What survives a restart |
| --- | --- | --- |
| **Paged** | The database can outgrow RAM, startup matters, or several programs must use one local file. | Rows, schemas, primary and secondary B-trees, exact column counts, integer totals and the default page cache size. |
| **Classic** | The live data fits comfortably in RAM and repeated scans or vector scoring dominate. | The transaction log. Opening rebuilds rows and declared indexes. Adaptive indexes and packed caches are temporary. |
| **Memory** | A short-lived experiment or test. | Nothing. |

This is a **Pre-Preview**. Use disposable data on a local disk with functioning file locks. Keep independent backups. Do not share a live file over a network drive, file synchronization service or cloud folder.

[![The New database dialog in Studio with Paged selected](docs/Storage-Studio.png)](docs/Studio.md)

[See the equivalent Web dialog](docs/Storage-Web.png)

## Start with a new file

```powershell
.\oxigindb.exe create-paged shop.oxdb 16
.\oxigindb.exe --db shop.oxdb --sql "CREATE TABLE orders(id INT PRIMARY KEY, region TEXT, amount INT)"
.\oxigindb.exe --db shop.oxdb --sql "INSERT INTO orders VALUES (1,'West',12),(2,'East',31),(3,'West',8)"
.\oxigindb.exe --db shop.oxdb --sql "CREATE INDEX by_region ON orders(region)"
.\oxigindb.exe --db shop.oxdb --sql "EXPLAIN SELECT id FROM orders WHERE region='West'"
.\oxigindb.exe --db shop.oxdb --sql "SELECT COUNT(*), SUM(amount) FROM orders"
.\oxigindb.exe info shop.oxdb --json
```

Every line starts a new process. Look for **Paged Index Seek** and the index name in the plan. The last query reads the stored totals and returns three orders totaling 51. A constraint failure or rollback discards the entire batch, including any updated indexes and totals.

The optional last argument to `create-paged` sets the default page cache in MiB, from 1 to 1024. The default is 16. Override it for one connection with `--cache-mib`. For example, `oxigindb --db shop.oxdb --cache-mib 4 --sql "SHOW TABLES"` uses a 4 MiB cache on that handle only.

## Copy a Classic database

1. Close the Classic database in other programs. Back up the original and allow space for a second file.
2. Run `oxigindb migrate-paged shop.oxdb shop-paged.oxdb 16` using a fresh destination name. Classic opens normally, so this one-time conversion requires RAM for the source and can perform normal recovery of an incomplete final log record.
3. Compare `SHOW TABLES`, important query results, row counts and `EXPLAIN` plans on both files. Switch applications to the new path after verification. The two files are independent.

Copies and snapshots do not overwrite existing destinations. A Paged snapshot reads one committed view, copies live rows and rebuilds indexes in the new file. It starts as an independent writable database without replication history or a follower role. Protect backups with the same permissions as the original.

Existing files retain their format. The original CLI `create` command, `Database::create` and missing paths initialized by `Database::open` use Classic for compatibility. Older versions do not support Paged.

## Use from Rust

```rust
use oxigindb::Database;

fn main() -> Result<(), String> {
    let path = "invoices.oxdb";
    let db = Database::create_paged(path, 8 * 1024 * 1024)?;
    db.execute("CREATE TABLE invoices(id INT PRIMARY KEY, cents INT)")?;
    db.execute("INSERT INTO invoices VALUES (1, 1500)")?;
    drop(db);

    let db = Database::open_existing(path)?;
    assert!(db.is_paged());
    assert_eq!(db.cache_bytes(), Some(8 * 1024 * 1024));
    println!("{:?}", db.execute("SELECT SUM(cents) FROM invoices")?.rows);
    Ok(())
}
```

Share one handle with `Arc<Database>` inside a service to reuse one page cache. Each independent open or process has its own cache. SQL batches are atomic. Use one request for a transaction, including any `BEGIN` and `COMMIT` statements.

## Parallel requests

Clone one `Arc<Database>` per worker. Independent SQL reads see a committed version acquired during each request. When several related queries must agree across threads, explicitly pin one view. It remains at the same version until dropped, even while other connections commit. A long-lived view delays page reclamation.

```rust
use oxigindb::{Database, Value};

fn read_twice(db: &Database) -> Result<(), String> {
    let count = db.prepare("SELECT COUNT(*) FROM invoices WHERE cents >= ?")?;
    let view = db.read_snapshot()?;
    let totals = view.execute("SELECT COUNT(*), SUM(cents) FROM invoices")?;
    let large = view.query(&count, &[Value::Int(1000)])?;
    println!("{:?} {:?}", totals.rows, large.rows);
    Ok(())
}
```

For remote clients on the same host, [POST /snapshot](API.md#read-several-results-from-one-snapshot) and [oxigindb_snapshot](MCP.md) return up to 16 results from one Paged view. Run a second request to refresh.

**Normal writes.** A free writer slot goes straight to execution. Under contention, eligible callers prepare their own single-row changes concurrently. A leader collects up to 32 waiting requests on the same handle. It applies them in order inside one durable storage transaction, rechecking prior rows, schema and uniqueness. A stale change is evaluated again under the writer lock. If the combined attempt fails before commit and abort succeeds, independent retries isolate bad requests. Each successful write still has its own replication revision when replication is enabled. No artificial batching delay is added.

**Avoid the writer queue.** Use `stage_write` if you want to decide what to do when another writer owns publication. The intent owns its row images and holds no database lock while idle.

```rust
use oxigindb::Database;

fn offer(db: &Database) -> Result<(), String> {
    let mut pending = db.stage_write("UPDATE invoices SET cents=1600 WHERE id=1")?;
    match pending.try_commit()? {
        Some(result) => println!("Changed {} row", result.affected),
        None => println!("Busy. No change was submitted."),
    }
    Ok(())
}
```

Only `Ok(None)` permits resubmitting the same intent later. Recheck the application state on a conflict. Do not retry an uncertain storage failure blindly. The API option `nowait: true` returns HTTP 409 for a busy slot and drops the intent. Use backoff rather than spinning. Preparing, reading pages and committing durably still take time.

Staging covers one row per INSERT or an UPDATE or DELETE selecting one existing row by equality on a non-null primary or unique key. Limits include 64 KiB of estimated parsed input, 64 KiB per encoded row image, 1,024 columns, 1,024 indexes and 256 assignments. Standard execution also supports larger jobs, missing targets, schema changes and multi-statement transactions through the ordinary writer path.

`Database::commit_stats()` reports logical transactions and physical storage commits on this handle since open. Counts exclude other handles and are individually sampled. Here `syncs` counts committed storage transactions. Actual system calls depend on the storage backend. See [measurements](benchmarks/contention/README.md) and [correctness arguments](docs/Correctness.md).

## Query and memory behavior

See the [query optimizer guide](docs/QueryOptimizer.md) for eligibility rules, guarantees, limits and examples of `EXPLAIN` plans.

- **Cache and memory.** The setting is a target for the storage page cache. Process memory also includes the schema, transaction bookkeeping, request strings, decoded rows, results, application state and allocator overhead. The operating system may cache files separately. See the [measured working sets and file sizes](benchmarks/paged/README.md).
- **Reading.** Reads use snapshots. Ordered B-tree ranges can stop at a limit. Unordered ranges keep up to 16,384 candidate row IDs to restore insertion order, with a sequential fallback. An exact index-only `COUNT(*)` can skip reading the matching payloads. Without a filter or join, eligible counts and integer sums or averages use totals maintained on every write.
- **Results.** A SQL query budgets approximately 16 MiB for retained result rows, grouping or sort state. Over-budget queries return an error. For large exports use an indexed key, for example `SELECT * FROM orders WHERE id > 1000 ORDER BY id LIMIT 250`, advancing the last seen ID on each request. Separate requests can observe different commits.
- **Writing.** Updates, deletes and index creation scan in chunks of up to 256 rows targeting 256 KiB. Large individual records and the caller's full SQL or CSV input can exceed that target. Long transactions or old snapshots can hold disk space for older pages.
- **Indexes.** Primary keys are indexed automatically. Use `CREATE INDEX` for repeated filters and `CREATE UNIQUE INDEX` to enforce uniqueness. Each adds storage and write cost. Classic's learned hash indexes and column caches are separate mechanisms. Paged never creates a durable secondary index as a side effect of a read.
- **Analysis.** [Exact column profiles](ANALYTICS.md) can spill temporary distinct sets to disk. A same-type equality join without a suitable right-side index may use a separate 8 MiB temporary hash table. If the build is too large or skewed, nested loops can scan the right table repeatedly. [Vector search](VECTOR.md) streams the selected collection and keeps the best candidates. Cost grows with collection size.

## Failure testing

The [recovery test](src/paged/mod.rs) ends a child process before it can commit changes larger than its page cache or run destructors. It then verifies the prior row, unique index, transaction cursor and a subsequent durable write. The [replication tests](tests/paged_recovery.rs) check a corrupted transfer and independent follower cursors. These tests cover process termination and rejected input. They do not simulate power loss or every storage failure.

## Sharing and replicas

Independent local processes can read and write a Paged file. Read transactions keep their snapshot while later writes commit. Multiple writers prepare in parallel. One storage transaction publishes at a time per file. For remote nodes, use separate files and the [replication guide](REPLICATION.md). A primary can feed several read-only followers through explicit transfers. There is no distributed consensus, automatic failover or multi-primary write reconciliation.

File access grants database access. Use operating system permissions, restrict the [PostgreSQL interface](POSTGRES.md) to trusted local clients and prefer read-only [API keys](API.md). Files and replication streams are unencrypted. See [security guidance](SECURITY.md) and [implementation details](docs/Architecture.md).
