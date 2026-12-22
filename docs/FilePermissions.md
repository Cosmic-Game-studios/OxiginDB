# Private database files

OxiginDB requests private permissions when creating a file, before it writes any data. Run it under the account that should manage the database. Keep the database, backups and temporary files in directories that only trusted accounts can modify. Permissions on a file alone cannot prevent someone with control over its directory from replacing the path.

## What this covers

| Output | Creation path |
| --- | --- |
| New Classic databases and saved recovery tails | [Classic log](../src/wal.rs) |
| New Paged databases, including migration targets | [Paged creation](../src/paged/file.rs) |
| Snapshots and copies, including staging files | [Classic snapshots](../src/snapshot.rs) and [Paged copies](../src/paged/copy.rs) |
| Encrypted backups, plaintext staging files and restored databases | [Vault](../src/vault.rs) |
| Migration verification data and saved preview plans | [Migration](../src/migration/mod.rs) and [Bridge](../src/bridge/migration.rs) |
| Replication transfers saved with `--output` | [Replica](../src/replica/main.rs) |

These paths share [one file creation helper](../src/private_file.rs). Existing files retain their permissions when reopened. A new copy receives fresh permissions even when the source has been shared. Files created by other programs, including shell redirection of standard output, follow those programs' rules.

## Platform behavior

**Unix.** Exclusive creation requests [mode `0600`](https://doc.rust-lang.org/std/os/unix/fs/trait.OpenOptionsExt.html#tymethod.mode), granting read and write access to the owner. A restrictive process mask can further reduce access. OxiginDB checks the new handle for group or other permission bits before writing. It leaves the process mask unchanged.

**Windows.** OxiginDB passes an explicit security descriptor to [CreateFileW](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-createfilew) with exclusive creation. The owner is the effective Windows user, including a thread impersonating another user. The [protected access list](https://learn.microsoft.com/en-us/windows/win32/secauthz/security-descriptor-control) disables inherited grants and gives that user full control. OxiginDB [checks the owner and access list](https://learn.microsoft.com/en-us/windows/win32/api/aclapi/nf-aclapi-getsecurityinfo) through the new handle before writing. Use an ACL-capable volume such as NTFS. Alternate data streams are rejected by the creation helper.

If OxiginDB cannot confirm these permissions, creation fails before writing database contents. An empty file may remain after a filesystem error. Choose a fresh name on a supported volume and inspect the original file before removing it.

## Operational limits

- Check permissions separately for older databases and files copied by external tools. A service running under a different account may need an explicit grant.
- File permissions do not encrypt data or isolate processes running as the same user. Privileged system accounts may still have access. Use an encrypted backup for confidential archives.
- Snapshots, recovery tails, replication streams, verification data and restored databases can contain plaintext. Protect temporary storage too. Cleanup after a crash may require manual review.
