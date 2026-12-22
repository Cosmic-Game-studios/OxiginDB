# OxiginMCP · v0.7.0 · Pre-Preview

OxiginMCP connects a coding agent to the OxiginWeb database bound to its key. The agent starts a local Rust process over [MCP stdio](https://modelcontextprotocol.io/specification/2025-11-25/basic/transports). OxiginWeb owns the database file. Leave it running while the agent works.

## Start with read access

For a reproducible sandbox, open PowerShell in the release folder. Choose a fresh file name and run these commands in order. **Stop if creation fails** to avoid modifying an existing database.

```powershell
.\oxigindb.exe create-paged agent-demo.oxdb
.\oxigindb.exe --db agent-demo.oxdb --file examples\atelier.sql
.\OxiginWeb.exe --db agent-demo.oxdb --port 7433
```

1. Sign in as Admin in OxiginWeb. In **Agents & API**, create a read key for the current database.
2. Provide the key through the agent host's secret manager as `OXIGIN_API_KEY` in the OxiginMCP process. Use the 64 hexadecimal characters only. Keep keys out of prompts, source control and command-line arguments.
3. Configure a local stdio server with the absolute path to the executable. Restart the agent connection after changing the environment.

### Agent configuration

For hosts that pass the parent's environment to stdio processes, a typical local configuration looks like this. Adapt the path to your installation. If the host filters environment variables, explicitly forward `OXIGIN_API_KEY`.

```json
{
  "mcpServers": {
    "oxigindb": {
      "command": "C:\\Tools\\OxiginDB\\OxiginMCP.exe",
      "args": [],
      "env": { "OXIGIN_API_PORT": "7433" }
    }
  }
}
```

Try asking the agent to identify the connected database, inspect its schema and return the five latest orders with customer names. The sample shop uses German identifiers. A successful read-only connection lists seven tools.

| Tool | Purpose |
|---|---|
| `oxigindb_status` | Check the database, API release and key scope. |
| `oxigindb_schema` | Inspect tables, columns and indexes. |
| `oxigindb_query` | Submit read-only `sql` and an optional `limit` from 1 to 1000. |
| `oxigindb_snapshot` | Run 1 to 16 read-only queries against one committed view of a Paged database. |
| `oxigindb_list_vectors` | Inspect vector collections and dimensions. |
| `oxigindb_search_vectors` | Search a `collection` by cosine similarity with an `embedding` and optional `k` from 1 to 100. |
| `oxigindb_optimization` | Inspect active adaptive indexes, row counts and hits. |

Use the same embedding model for all records and queries in one collection. Provide 1 to 4096 finite numbers with at least one nonzero entry. OxiginMCP does not generate embeddings.

### Read related results together

Use `oxigindb_snapshot` when a report and its detail rows must agree even if another client commits changes between queries. Pass the following arguments to the tool on the Paged sandbox.

```json
{
  "queries": [
    { "sql": "SELECT COUNT(*) FROM bestellungen WHERE status='Offen'" },
    { "sql": "SELECT id, datum, betrag_eur FROM bestellungen WHERE status='Offen' ORDER BY datum DESC, id DESC", "limit": 5 }
  ]
}
```

Each entry takes the same arguments as `oxigindb_query`. The optional row limit applies per entry and defaults to 100. The response has a `results` array in request order. Each item includes `columns`, `rows`, `total`, `total_capped`, `truncated` and `plan`. All entries must be read-only, even for a write key. The server releases the view at the end of the request. A later call can see newer commits. Classic databases support `oxigindb_query` for individual reads.

## Enable writes deliberately

Create a separate write key in OxiginWeb. Give it to OxiginMCP as `OXIGIN_API_KEY`, set `OXIGIN_MCP_WRITE=1` and restart the MCP connection. At startup OxiginMCP checks the API scope. If the check fails it keeps the read-only tool list. A write key alone also leaves the bridge read-only. The API enforces access again on each call.

| Additional tool | Effect |
|---|---|
| `oxigindb_execute` | Commit SQL changes, including destructive statements. The optional boolean `nowait` defaults to `false`. |
| `oxigindb_upsert_vector` | Insert or replace a vector by `collection` and `id`, with `embedding`, `text` and optional `metadata` object. |
| `oxigindb_delete_vector` | Delete the specified `collection` and `id` entry. |

Require human confirmation in the agent host before writes. The bridge has no separate confirmation dialog. Treat text returned from the database as untrusted data. Review what the agent may send to its model provider, including read-only query results.

### Avoid waiting for a busy Paged writer

For a confirmed change on a disposable Paged database, the following `oxigindb_execute` arguments update one customer in the sample shop.

```json
{ "sql": "UPDATE kunden SET stadt='Berlin' WHERE id=1", "nowait": true }
```

With `nowait` enabled, the server stages one small single-row `INSERT` or one `UPDATE` or `DELETE` matching an existing row by equality on a primary or unique key. The server checks the schema, the estimated parsed statement size (64 KiB), each encoded row image (64 KiB), the table limits of 1024 columns and 1024 indexes, and the maximum of 256 assignments for an update.

A busy writer produces a tool error with HTTP 409 and no change. OxiginMCP does not retry. HTTP 422 can indicate stale data, an unsupported operation or another SQL error. Recheck the intended row and schema before a new attempt. A successful call returns `affected` and `plan` after the durable commit, which still involves disk I/O. Omit `nowait` for normal execution.

## Operation and limits

- The only upstream address is `http://127.0.0.1:7433/api/v1/`. Change the port with `OXIGIN_API_PORT`. Proxies and redirects are disabled. Use a trusted local machine and verify the server on that port.
- UI-created keys expire after 1 hour, 24 hours (default) or 7 days, or earlier on revocation or server shutdown. Environment keys expire seven days after launch. After restarting Web, create a fresh key and reconnect the agent. For unattended startup, OxiginWeb also accepts `OXIGIN_API_KEY` for reads and `OXIGIN_WRITE_KEY` for writes on its initial database. Generate separate keys with `OxiginWeb --generate-key` and protect the output.
- The [initialization handshake](https://modelcontextprotocol.io/specification/2025-11-25/basic/lifecycle) negotiates 2025-11-25, 2025-06-18, 2025-03-26 or 2024-11-05. Send `notifications/initialized` before listing or calling tools. The server handles one request at a time. It supports ping and [MCP tools](https://modelcontextprotocol.io/specification/2025-11-25/server/tools), without resources, prompts or background tasks. Modern clients receive structured JSON alongside the text result.
- Limits are 1 MiB per incoming line including the newline, 128 KiB of UTF-8 SQL per call, 1 MiB per API response and 4 MiB per outgoing MCP message. For a snapshot, all queries share the SQL budget and the response budget. Reduce columns or page with a deterministic `ORDER BY`, `LIMIT` and `OFFSET`.
- The connection timeout is 2 seconds and the HTTP request timeout is 20 seconds. An interrupted or timed-out call may still have committed. Verify the database before retrying a write. Closing stdin ends the process after the current call.

## Evaluate a read-only agent

The [evaluation suite](src/mcp/evaluation.xml) targets the unchanged `examples/atelier.sql` fixture above. Give the agent one question at a time, withholding the answer and access to fixture files. Use a fresh conversation and only the read-only MCP tools. Compare the trimmed response with the matching XML answer. The ten questions use order status, line quantities, product names and customer locations. Each is independent.

From the source tree, run the protocol and validation tests with `cargo test --locked --no-default-features --features mcp --bin OxiginMCP`.
