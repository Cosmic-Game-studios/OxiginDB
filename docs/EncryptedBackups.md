# Encrypted backups

An `.oxbak` holds one consistent Classic or Paged snapshot. The live database and a restored `.oxdb` remain **unencrypted**. Keep those files on protected storage.

## Run a recovery drill

Close the source in other applications. Open PowerShell in the [console](../CLI.md) directory. Choose unused names for both outputs.

```powershell
.\oxigindb.exe verify cinema.oxdb
.\oxigindb.exe backup cinema.oxdb cinema-01.oxbak
.\oxigindb.exe verify-backup cinema-01.oxbak
.\oxigindb.exe restore cinema-01.oxbak restored.oxdb
.\oxigindb.exe info restored.oxdb
.\oxigindb.exe --db restored.oxdb --sql "SELECT COUNT(*) FROM movies"
```

Check the expected rows before switching applications. Keep earlier backups separately and repeat the drill periodically. An authenticated archive can still contain older data or an unwanted deletion.

* `verify` checks a closed database without applying recovery. The backup command checks the source before opening it, verifies the resulting snapshot and reads back the encrypted archive before publishing it.
* `verify-backup` authenticates every block and checks the decrypted database in temporary storage. It leaves no restored database on success.
* `restore` runs the same checks before publishing a new file. A wrong passphrase, missing block, extra data or failed integrity check prevents publication. Both output commands refuse to overwrite existing files.

## Protect the passphrase

Use a unique, randomly generated passphrase from a password manager and keep a recoverable copy separate from the archive. There is no password reset. The hidden terminal prompt asks twice when creating a backup. Passphrases must be nonblank UTF-8 of 12 to 1024 bytes with no CR, LF or NUL. Spaces matter. OxiginDB does no Unicode normalization.

For automation, inject `OXIGIN_BACKUP_PASSPHRASE` from a secret manager into the specific process. It takes precedence over prompting. A noninteractive process without it fails. Child processes can inherit environment variables. Keep secrets out of command arguments, scripts and logs. Append `--json` to capture a `created` or `verified` path and the release.

## Plan for storage and memory

Use trusted local folders. Budget space for a full plaintext snapshot in the system temporary directory during backup and verification. Restore stages plaintext beside the destination. Staging files use private permissions. A crash can leave temporary files and deletion does not guarantee secure erasure. Protect the temporary volume too.

For scheduled backups, call `oxigindb::vault::backup(&db, path, passphrase)` with a live database, fresh path and passphrase bytes. It returns `Result<(), String>`. Run this synchronous operation on a worker and limit concurrency. Each job uses 64 MiB for key derivation and processes 1 MiB blocks. Database memory is additional. Classic loads its data in memory.

## Archive format v1

The 48-byte header contains `OXBK`, version byte 1, bytes `0d 0a 1a`, a random 16-byte salt, a random 16-byte nonce prefix and the nonzero plaintext length as a little-endian 64-bit integer. The size is visible.

[RustCrypto Argon2](https://docs.rs/argon2/0.5.3/argon2/) derives a 32-byte key using Argon2id v19, 65,536 KiB, three passes and four lanes, following the second profile in [RFC 9106 §4](https://www.rfc-editor.org/rfc/rfc9106.html#section-4).

[RustCrypto XChaCha20-Poly1305](https://docs.rs/chacha20poly1305/0.11.0/chacha20poly1305/) authenticates the complete header as associated data for every block. Each nonce combines the prefix and a zero-based 64-bit big-endian block number. Each ciphertext block carries a trailing 16-byte tag. The last block holds exactly the remaining bytes. The reader checks the file size and requires EOF after the last tag.

The OxiginDB framing has not been independently audited. Authentication alone cannot detect substitution of an older valid archive made with the same passphrase.
