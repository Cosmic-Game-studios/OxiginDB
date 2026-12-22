# Automatic security updates for Windows x64

The official 0.7.0 Pre-Preview ZIP is the first package with this update channel. Earlier installations need one manual upgrade. The channel covers the Windows applications and the benchmark executable. Source builds, embedded Rust libraries, non-Windows systems and separately installed services need their own upgrade process.

## Install and verify

1. Save open queries, close all processes and [back up](EncryptedBackups.md) test data. Keep an independent copy. Check existing file permissions before moving older databases.
2. Download the [Windows package](https://github.com/Cosmic-Game-studios/OxiginDB/releases/tag/v0.7.0-pre-preview) and its checksum from the project's release page. Compare the ZIP with the published SHA-256 using `Get-FileHash`. The initial installation depends on a trusted download. A checksum delivered alongside a file can detect accidental corruption.
3. Extract the entire folder to a private, writable location. Keep all nine executables and `oxigin-channel.json` together. Do not mix builds or run the updater as an administrator.
4. Open PowerShell in that folder and run the offline verification.

```powershell
.\OxiginUpdate.exe --verify
.\OxiginUpdate.exe --check
```

The first command validates the local signed manifest and all nine executable hashes. The second contacts the official channel over HTTPS and reports the available release or pending replacement. Releases in this line share an application version. Use the signed release sequence and commit to distinguish security rebuilds. Documentation and source in an installed folder remain those of the original ZIP. Download a newer ZIP for a refreshed copy.

## Automatic operation

When a bundled application starts, it can launch the verified updater in the background. Long-running applications repeat the check every six hours. Recent successful checks are shared within the installation. Help, version and token-generation commands skip this step. There is no system service and no startup task. A closed application cannot start a new check on its own.

The updater contacts the public GitHub feed and release assets. It sends no database, SQL, file paths or login tokens. Normal network metadata such as an IP address is visible to the hosting service. Access requires a working HTTPS connection to GitHub and its content delivery hosts.

A newer signed release is staged in the application folder. The updater verifies all lengths and SHA-256 digests before replacement. It accepts only the fixed executable list and rejects local binaries that match neither signed release. It writes one synchronized temporary file per replacement and renames it into place. It never runs migration SQL, opens database files, elevates privileges or stops a running application. A partially completed upgrade can temporarily leave a mix of old and new binaries.

Close and reopen affected programs to finish an update. A background worker retries blocked replacements for up to six hours. A subsequent launch can finish updating the helper itself. The application version running in memory changes on restart. For long-running servers, schedule a controlled restart and confirm the installed sequence with `--verify`. A successful backup and a tested recovery path remain necessary.

### Controls and recovery

- Set `OXIGIN_NO_UPDATES=1` before launch or place a file called `oxigin-updates.off` in the installation folder to disable automatic checks. An update already in progress may finish. Manual commands remain available.
- Run `OxiginUpdate.exe --apply` for a foreground check and installation. If programs are busy, close them and reopen a bundled application to finish. Use `--verify` to confirm all files now match.
- A network failure, signature mismatch, invalid bundle, missing file or modified executable can prevent delivery. A blocked feed can hide newer releases. Check [published releases](https://github.com/Cosmic-Game-studios/OxiginDB/releases) periodically, especially after an outage.
- If the local manifest, staged package or binaries are damaged, preserve data separately, close the programs and reinstall into a clean directory. Avoid clearing the sequence or overwriting newer files with an old archive.

## How a patch is approved

GitHub [Dependabot security updates](https://docs.github.com/en/code-security/dependabot/dependabot-security-updates/about-dependabot-security-updates) propose eligible dependency fixes. The [merge policy](../.github/workflows/security-patches.yml) checks the source, commit signature, successful CI result, reviews, matching base and head, and [lockfile changes](../tools/dependabot_patch.py). Only a single Dependabot commit changing the root Cargo.lock can qualify. It must preserve the package graph, stay within patch versions and resolve a reviewed Rust advisory. Package additions, changed sources, minor or major upgrades, unresolved advisories and changes requiring manual review stay out of automatic delivery. Patch releases still carry supply-chain risk.

After an eligible merge the workflow explicitly requests a fresh [signed release](../.github/workflows/security-release.yml). A scheduled check retries unpublished automated merges. GitHub can [disable scheduled workflows after repository inactivity](https://docs.github.com/en/actions/how-tos/manage-workflow-runs/disable-and-enable-workflows). Application bugs, unsupported dependencies, failed builds and signing incidents need maintainer intervention. No service is promised indefinitely.

The release job runs tests on Windows and Linux including live MySQL and PostgreSQL migration fixtures. A separate hosted runner uses a GitHub [deployment environment restricted to main](https://docs.github.com/en/actions/reference/workflows-and-actions/deployments-and-environments) to sign the manifest with Ed25519. The signing step does not run the downloaded applications. The workflow checks the uploaded asset digests before moving the security feed forward.

The [Rust client](../src/updates.rs) checks the exact signed message with [ed25519-dalek](https://docs.rs/ed25519-dalek/2.2.0/ed25519_dalek/struct.VerifyingKey.html#method.verify_strict). The pinned verification key in hex is `271acd04deebd3c7ac1203a8a32d1581e664612adf505e5d75ab2d358f45d784`. The client checks the channel, release tag, file names, size limits and sequence. Losing or rotating the signing key requires a new trusted installation. Protect repository write access and the release environment. The design trusts approved main-branch code, build infrastructure, the initial installation and the local operating system. A user who controls the application directory can bypass local checks.
