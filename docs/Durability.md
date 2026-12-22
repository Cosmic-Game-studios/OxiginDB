# Checking and recovering an OxiginDB file

## Check a closed database first

Stop writers, close all connections and preserve a separate copy of the original file. Run the read-only check on a trusted local file.

```text
oxigindb verify orders.oxdb
```

The equivalent Rust call is `Database::verify_file("orders.oxdb")`. It opens an existing file for reading. A missing file, an empty file, an incompatible format, a lock conflict or an incomplete transaction fails the check. It never creates a database, removes a tail or repairs pages. A Paged database that did not shut down cleanly can require recovery before a read-only check can succeed.

Use `Database::open_existing` to open a known file for normal use. **A normal open can write recovery information.** For a suspected failure, work on a disposable copy. `Database::open` also creates a new Classic file if the path is missing. Starting in 0.7, an existing zero-byte file is rejected even by `open`. Use `Database::create` or `Database::create_paged` with a fresh name to start a new database.

## Recovery procedure

1. Keep the original file and any recovery suffix files together. Record the reported error. If storage is failing, have it examined before attempting recovery.
2. Open a separate working copy with `Database::open_existing`. If it fails, keep the evidence and restore a verified backup to a fresh path. Avoid deleting bytes manually or replacing a database that another process may still hold open.
3. Check `db.recovered_tail()?` after a successful Classic open. A returned path identifies bytes preserved from an incomplete final transaction. Treat the file as confidential. It may contain plaintext rows. Never append it to the database.
4. Run `db.verify_integrity()?` on the working copy. Compare critical records against an independent source, especially for transactions whose acknowledgement was interrupted. Close the copy and check it again with `verify_file`.
5. Keep the original until the recovered state has been reviewed and backed up. A Paged logical snapshot contains current tables and indexes. Replication identity and retained history stay with the original database. Establish a fresh replication baseline when replacing a primary from a logical snapshot.

## What is checked

| Check | Classic | Paged |
| --- | --- | --- |
| Closed file, `Database::verify_file(path)` | Checks header, offset-bound frame headers, lengths, CRCs and typed statements. Replays every complete frame into a temporary in-memory state and rejects any trailing fragment. | Invokes redb read-only verification of the committed trees and then performs the logical checks below. |
| Live database, `db.verify_integrity()` | Holds the writer lock, repeats full replay and compares the rebuilt rows, schemas and persistent indexes with live state. A failed check disables appends on this handle. | Pins a consistent read snapshot, decodes all rows, recomputes counts and integer sums, verifies each index posting and checks the retained replication sequence. |

Both operations return `Result<(), String>`. A memory-only database has no file to verify. Classic needs enough memory to reconstruct the database. Live Classic verification temporarily holds a second state. Paged verification streams records, with additional lookups for indexed rows. Large values, the schema, the page cache and any current replication frame also consume memory. Live Paged verification uses the current read snapshot and can read cached pages. For a physical check, close connections and run `verify_file`.

Paged table and index roots must be distinct, nonzero and within the allocated range. Row keys must be canonical, and row IDs must precede the next allocated ID. A posting must encode the exact indexed value of its referenced row, with the correct row ID and no payload. Equal posting and row counts, combined with unique tree keys, exclude missing postings. Duplicate non-null values in unique indexes are rejected. The final count also includes the catalog and retained replication records, exposing unexpected extra records.

## Crash and I/O behavior

Classic writes one frame per transaction, even when several commits share a flush. A partial final frame is eligible for recovery only after every prior frame has replayed successfully. The available header fields and partial JSON must be consistent with a possible interrupted append. Before shortening the log, the engine saves and syncs the exact suffix to a private, newly named sibling such as `orders.oxdb.tail-643-<unique>`. The number is the original byte offset. If preservation fails the engine refuses to shorten the log. Complete bad checksums, malformed records and replay errors stop recovery. The suffix contains only the bytes still present at open time. Missing bytes cannot be reconstructed this way.

Paged retains redb's multi-writer, two-phase durable publication. Opening an existing file verifies committed page checksums and can rebuild allocation state. Allow time for this scan when opening a large database. Invalid outer headers and incomplete page lengths are refused before opening the store. A new row or posting cannot replace an existing key. Snapshots check the source's logical state and verify the closed temporary Paged target before publication.

After an I/O failure during a Classic append, or a failed Paged commit, further writes on that handle are disabled. Classic attempts to roll back an interrupted append only when the observed file size is consistent with that write. If the commit outcome is unknown, check the reopened database before repeating a transaction. A successful return assumes a local filesystem, reliable locking and storage that honors flushes. On Unix, new database and recovery-file directory entries are synchronized too. A directory sync error may leave the newly created file in place.

Integrity checks detect many accidental changes. They cannot establish provenance, recover missing complete transactions from a valid older file, detect every possible corruption, or guarantee that application data is correct. Keep independently verified backups and test recovery on isolated copies.
