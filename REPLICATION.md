# Replicate a Paged database

Use `OxiginReplica` to copy one writable primary to one or more read-only followers. A full snapshot starts each follower. Later transfers contain only changes since that follower's last applied transaction.

Replication is asynchronous. You run each transfer or schedule it yourself. A primary commit can succeed while all followers are offline. There is no automatic failover, quorum, conflict resolution or background service. Keep independent backups because deletes also replicate.

Use matching builds on trusted machines. Each machine needs its own local [Paged database](CLI.md#paged-storage). For an existing Classic database, [migrate a copy](CLI.md#copy-classic-data-to-paged) before enabling replication.

## Try it locally in PowerShell

Start in a private working directory with the two executables and unused file names. Run one step at a time and stop if a command fails. Use files to preserve binary data across PowerShell versions.

Create a primary with an initial row, then enable tracking. The first cursor has revision zero even when the primary already contains data.

```powershell
.\oxigindb.exe create-paged primary.oxdb
.\oxigindb.exe --db primary.oxdb --sql "CREATE TABLE books (id INT PRIMARY KEY, title TEXT); INSERT INTO books VALUES (1, 'Orbits')"
.\OxiginReplica.exe enable primary.oxdb
.\OxiginReplica.exe send primary.oxdb --output initial.oxrep
```

Apply the snapshot to a **freshly created** Paged database. Do not enable replication on the destination. Applying the snapshot sets its role and cursor.

```powershell
.\oxigindb.exe create-paged follower.oxdb
.\OxiginReplica.exe apply follower.oxdb --input initial.oxrep
.\oxigindb.exe --db follower.oxdb --sql "SELECT * FROM books"
```

Add a row to the primary. Read the follower's cursor to request the next transfer. After applying it, the follower should show both books.

```powershell
.\oxigindb.exe --db primary.oxdb --sql "INSERT INTO books VALUES (2, 'Gravity')"
$after = .\OxiginReplica.exe cursor follower.oxdb
if ($LASTEXITCODE -ne 0) { throw "Cannot read the follower cursor" }
.\OxiginReplica.exe send primary.oxdb --after $after --output changes-1.oxrep
if ($LASTEXITCODE -ne 0) { throw "Transfer failed" }
.\OxiginReplica.exe apply follower.oxdb --input changes-1.oxrep
.\oxigindb.exe --db follower.oxdb --sql "SELECT * FROM books ORDER BY id"
```

The same initial snapshot can seed several fresh followers. Let each follower request updates from its own cursor. Protect transfer files like the database itself. They contain plaintext data, potentially including deleted values in the change history.

## Pull from another host over SSH

The CLI opens no network listener. Use an authenticated, encrypted channel between trusted hosts. The stream checksum detects accidental damage. It provides no sender authentication. Never apply data from an untrusted source.

These Bash examples assume an enabled primary at `/srv/db/primary.oxdb`, a configured SSH alias `trusted-primary` with a verified host key and a remote account permitted to run the export. Install both executables on the command search path. The remote shell must keep stdout free of greetings and logs.

Run the initial pull on the follower. Keep stderr separate from the binary pipe.

```bash
set -euo pipefail
oxigindb create-paged follower.oxdb
ssh -T -o BatchMode=yes -o StrictHostKeyChecking=yes trusted-primary \
  'OxiginReplica send /srv/db/primary.oxdb' |
  OxiginReplica apply follower.oxdb
```

Run this update on the same follower whenever it needs to catch up. The format check limits the text passed to the remote shell.

```bash
set -euo pipefail
after=$(OxiginReplica cursor follower.oxdb)
[[ $after =~ ^[0-9a-f]{32}:[0-9]+$ ]] || exit 1
ssh -T -o BatchMode=yes -o StrictHostKeyChecking=yes trusted-primary \
  "OxiginReplica send /srv/db/primary.oxdb --after $after" |
  OxiginReplica apply follower.oxdb
```

## Command reference

Every `PATH` must already be a Paged database. The tool uses a temporary 16 MiB page cache per open handle, leaving the database's saved setting intact. `--help` and `--version` work without a database.

| Command | Effect |
|---|---|
| `enable PATH` | Start recording primary changes. Repeating this on the primary returns its current cursor. |
| `cursor PATH` | Print the primary's latest revision or a follower's last applied revision as a cursor. |
| `send PATH [--after CURSOR] [--output FILE]` | Send a consistent full snapshot or all changes after the supplied cursor. A file destination must be new. |
| `apply PATH [--input FILE]` | Read one complete transfer from stdin or a file. Commit the changes and cursor together. |
| `prune PATH CURSOR` | Discard primary history up to and including this cursor. Print the pruning boundary. |

`send` reserves stdout for raw bytes and reports the exported cursor on stderr. With `--output`, stdout stays empty. The other four commands print one cursor on stdout. Errors go to stderr and return exit code 1. A successful export alone does not establish that a follower received anything.

## Retention and recovery

A cursor consists of a 32-character lowercase hexadecimal primary ID, a colon and a decimal revision. The revision advances with each recorded write transaction. Treat the entire string as one value when resuming.

The primary keeps change history on disk until you prune it. Collect the **applied** cursors from every follower. Confirm they all share the primary ID and select the lowest revision numerically. Pass that complete cursor to `OxiginReplica prune primary.oxdb CURSOR`. The primary cannot check whether a follower still needs the history. A follower at the boundary can resume. One behind it needs a new snapshot from the primary.

| Situation | What to do |
|---|---|
| Transfer interrupted or checksum rejected | Discard the incomplete stream. Check the follower cursor and request the transfer again. An invalid stream cannot commit partial changes. |
| Transfer completed but status was lost | Read the follower cursor before retrying. It may have advanced. |
| Cursor mismatch | Check the primary ID and use the exact current follower cursor. A different primary or an out-of-order transfer cannot advance this follower. |
| Missing history or a replaced primary | Create a new Paged file and apply a fresh snapshot. Verify the new copy before redirecting readers. The old follower stays intact. |
| Frame exceeds 32 MiB | Split large mutations into smaller statements. The limit applies to each serialized statement, including encoding overhead. |

Use a single writable source per primary ID. Never run two independent writable copies of a primary file or resume the same lineage after restoring an older primary. An ID and revision cannot distinguish divergent writes at the same sequence number.

The [CLI](src/replica/main.rs) delegates snapshot generation, history retention and transactional apply to the [Paged replication implementation](src/paged/replication.rs). Embedded Rust callers can use these same methods on `Database`.
