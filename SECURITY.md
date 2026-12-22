# Security policy

## Report a problem privately

[Open a private vulnerability report on GitHub](https://github.com/Cosmic-Game-studios/OxiginDB/security/advisories/new) for suspected data exposure, permission bypasses or other security issues.

Include the OxiginDB version or commit, operating system, affected interface, observed impact and a minimal reproduction with synthetic data. Keep real databases, access tokens, browser cookies, bootstrap links and personal paths out of the report. Avoid public issues and pull requests with exploit details.

## Pre-Preview scope

The current development line is `main`. This project has no long-term support branches or production security guarantees. Include the exact build you tested. Use `oxigindb --version` or the version shown in Web or Studio.

- Keep both local servers on the loopback interface. Avoid tunnels, reverse proxies and port forwarding. The [web service](WEB.md) uses local HTTP and the [console server](CLI.md) uses a separate local protocol.
- Treat session tokens as credentials. Stop and restart the affected server if a token is exposed.
- Grant a [read-only key](API.md) for each trusted integration. A write key can drop tables. Revoke exposed keys, remove them from startup settings and rotate them. Review agent changes before execution. Treat retrieved text and metadata as untrusted input.
- The [MySQL bridge](MYSQL.md) can change external servers only with explicit activation. Use a disposable replica and a restricted account. Keep connection URLs private.
- Use disposable data. Database files, trash and snapshots may contain sensitive rows in plain text. The transaction log can retain superseded and deleted values.
- Review SQL scripts and CSV content before using them. Only open database files from trusted sources.

Use [ordinary issues](https://github.com/Cosmic-Game-studios/OxiginDB/issues/new/choose) for non-sensitive bugs and suggestions.
