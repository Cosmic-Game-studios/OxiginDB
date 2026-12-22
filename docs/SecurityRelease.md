**Major security update · Pre-Preview, before alpha**

Download the Windows x64 ZIP and extract it to a new folder writable only by your account. Save work, close older programs and back up your test data first. Keep the complete package together. Use `OxiginUpdate.exe --verify` to check the nine installed executables against the signed manifest.

- Create encrypted backups, verify them and restore to a fresh file. Web can run scheduled backups after you configure a destination and passphrase.
- Restrict new files to the creating account on supported filesystems. Existing permissions stay unchanged.
- Verify stored pages and indexes, preserve recoverable log fragments and refuse existing empty database files.
- Limit Web sessions and API key lifetimes. The loopback TCP server now requires an explicit read token. Enable writes separately.
- Receive signed Windows security updates automatically. Close and reopen apps to complete pending replacements. Set `OXIGIN_NO_UPDATES=1` to disable automatic checks.

Live files and temporary snapshots remain plaintext. Protect their volumes. Keep independent backup copies and test recovery. This build remains experimental and has no production security guarantee.

[Recovery drill](https://github.com/Cosmic-Game-studios/OxiginDB/blob/main/docs/EncryptedBackups.md) · [Signed updates](https://github.com/Cosmic-Game-studios/OxiginDB/blob/main/docs/SecurityUpdates.md) · [Upgrade notes](https://github.com/Cosmic-Game-studios/OxiginDB/blob/main/CHANGELOG.md)
