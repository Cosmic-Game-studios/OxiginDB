# OxiginDB local HTTP API

[OxiginWeb](WEB.md) serves SQL, schema inspection, index statistics and vector search at **`http://127.0.0.1:7433/api/v1`**. Keep the Web process running while your application uses the database. If you started Web with `--port`, substitute that port throughout.

The [OpenAPI 3.1 specification](docs/openapi.json) describes all ten operations, their JSON schemas and errors. For a coding agent, see the [OxiginMCP setup guide](MCP.md).

## Make a read-only request

1. Start `OxiginWeb` and sign in as Admin. Open the database you want to share.
2. Select **Agents & API**, choose **read** and select **Create key**. Store the key in a secret manager when it appears. Web displays it once.
3. Run this example in PowerShell 7.1 or later. Paste the key at the masked prompt. The example checks the database name and scope, then lists up to 20 tables.

```powershell
$api = 'http://127.0.0.1:7433/api/v1'
$headers = @{ Authorization = 'Bearer ' + (Read-Host 'OxiginDB API key' -MaskInput) }
try {
    Invoke-RestMethod -Uri "$api/status" -Headers $headers -NoProxy -MaximumRedirection 0
    $result = Invoke-RestMethod -Uri "$api/query" -Headers $headers -NoProxy -MaximumRedirection 0 `
        -Method Post -ContentType 'application/json' `
        -Body (@{ sql = 'SHOW TABLES'; limit = 20 } | ConvertTo-Json)
    $result | ConvertTo-Json -Depth 6
} finally {
    $headers.Clear()
}
```

Send exactly one `Authorization` header with the scheme `Bearer`, a space and the 64 hexadecimal characters of the key. Preserve letter case. Browser login tokens and cookies do not authorize API calls. Keep keys out of URLs, shell history, source files and logs.

## Access and lifetime

Each key grants access to one database. Switching databases in Web leaves existing keys bound to their original database. Use `GET /status` to confirm the binding. **Read** includes every table accessible through SQL. **Write** additionally permits changes, including destructive SQL, without an interactive confirmation.

Under **Agents & API**, choose a lifetime of 1 hour, 24 hours (default) or 7 days. The key list shows remaining minutes at page load. Requests do not extend a key's lifetime. Keys created here expire at that deadline or when Web stops, whichever comes first. Use **Revoke** on the issuing database to end access earlier. Signing out of Web leaves API keys active. The server accepts up to 64 active keys across databases.

For unattended startup, use `OxiginWeb --generate-key` to generate one key and exit. Protect the output. Supply separate, distinct keys to the Web process using `OXIGIN_API_KEY` for read access and `OXIGIN_WRITE_KEY` for write access. Both are optional and apply only to the initial database. Each launch registers configured keys for seven days. Remove or rotate the environment value before restarting Web to keep a revoked or expired startup key from being registered again. The in-memory key registry stores SHA-256 digests of these random keys. Protect the original launch environment.

Use `OxiginWeb --no-open --no-token-log` to start without an automatic browser login or console role tokens. To allow manual sign-in, supply distinct browser credentials as described in [Web session settings](WEB.md#choose-who-can-make-changes). Never reuse an API key as a browser credential. API URLs reject query parameters. An existing operation may finish after key revocation or expiry.

## Operations

Append these paths to the base URL. Omit query strings and GET bodies. POST requests require a UTF-8 JSON object, `Content-Type: application/json` and no `Content-Encoding` header. Unknown request fields are rejected. Successful requests return HTTP 200 with a JSON object.

| Method and path | Minimum access | Result |
|---|---|---|
| `GET /status` | Read | `database`, `scope` and `release` |
| `GET /schema` | Read | Tables, row counts, columns, declared indexes and database file size in bytes |
| `GET /optimization` | Read | Active [automatic indexes](OPTIMIZE.md), their row counts at construction and query hits. Paged databases use disk indexes and return an empty list. |
| `POST /query` | Read | Last read result as `columns`, `rows`, `total`, `total_capped`, `truncated` and `plan` |
| `POST /snapshot` | Read | 1–16 query results in one consistent Paged view |
| `POST /execute` | Write | Final statement's `affected` count and `plan` |
| `GET /vectors` | Read | Collection names, dimensions and record counts |
| `POST /vectors/search` | Read | Ranked hits with `id`, `score`, `text` and `metadata` |
| `POST /vectors/upsert` | Write | `stored` is true after an insert or complete replacement |
| `POST /vectors/delete` | Write | `deleted` indicates whether a record was removed |

### Read SQL and page through results

This request uses the English Web demo. The [MCP guide](MCP.md) uses a separate fixture with German table names. Check `GET /schema` when connecting to another database.

```json
{
  "sql": "SELECT id, status, amount FROM orders ORDER BY id DESC LIMIT 25 OFFSET 0",
  "limit": 25
}
```

Every statement in a `/query` request must be read-only. Each row is an array of JSON values in column order. The API returns integers, floating-point numbers, strings, booleans and nulls. Use a decoder that preserves 64-bit integers for large IDs.

Web limits each `SELECT` in a batch to 1,001 result rows, including in mixed batches on `/execute`. It preserves smaller SQL limits and offsets. The optional JSON `limit` caps rows sent after execution. It defaults to 100 and accepts 1 through 1,000.

- `total` counts rows in the last result after SQL pagination and before the JSON cap.
- `total_capped` is true when the server reduced the last query's SQL limit and reached 1,001 rows. In this case `total` is a lower bound. Use a separate `SELECT COUNT(*)` with the same filter for an exact count.
- `truncated` is true when the response omits rows. For example, an unbounded query matching 1,500 rows with a JSON limit of 100 returns 100 rows, `total: 1001`, `total_capped: true` and `truncated: true`.

Use a stable, unique sort order and advance `OFFSET` by the number of rows received. Each request reads its own database state, so concurrent changes can shift page boundaries.

### Read several results from one snapshot

Send this body to `POST /snapshot` on a Paged database. It returns one entry in `results` per query, in request order. Each entry has the same fields as a `/query` response. Both queries below see the same version, even if another user commits in between.

```json
{"queries":[{"sql":"SELECT COUNT(*) FROM orders"},{"sql":"SELECT * FROM orders ORDER BY id DESC","limit":10}]}
```

Include 1–16 read-only query objects with up to 128 KiB of SQL combined. A request that fails returns an error without partial results. The entire response must fit in 1 MiB. The server releases the view at the end of the request.

### Commit a change

On Paged, `{"sql":"INSERT INTO api_notes VALUES (2,'Check inventory')","nowait":true}` tries the writer slot once. A **409** means the slot was busy and this request made no changes. Back off before submitting a fresh request. Successful writes still wait for durable storage. The [staging limits](PAGED.md#parallel-requests) apply. Omit `nowait` for standard execution and automatic grouping. Check the database before retrying ambiguous failures.

Send the following body to `POST /execute` only in a scratch database. It creates a table and inserts one record. The two statements share a transaction. The response reports the final statement's affected row count.

```json
{
  "sql": "CREATE TABLE api_notes (id INTEGER PRIMARY KEY, title TEXT NOT NULL); INSERT INTO api_notes VALUES (1, 'First note');"
}
```

Keep all statements of a transaction in one request. Send read-only batches to `/query`. Use the dedicated APIs when modifying records in reserved `__oxigin_` tables. Direct SQL can bypass the checks for those records.

### Store and search vectors

Use a fresh collection for this example. Send this object to `POST /vectors/upsert`. Reusing the same collection and ID replaces the entire record. Omitting `metadata` stores an empty object.

```json
{
  "collection": "manual-demo",
  "id": "p8-b",
  "embedding": [0, 1, 0],
  "text": "Choose Export to save a copy.",
  "metadata": {"source": "guide.pdf", "page": 8}
}
```

Send this body to `POST /vectors/search` to retrieve up to two matches.

```json
{"collection": "manual-demo", "embedding": [0.2, 0.9, 0], "k": 2}
```

The stored record scores approximately 0.9762. Hits are ordered by decreasing cosine similarity, then ascending ID. An absent collection returns an empty `hits` array. The optional `k` defaults to 5 and accepts 1 through 100.

Supply 1 to 4,096 finite 32-bit coordinates with at least one nonzero component. The first record sets the dimension until the collection becomes empty. Use the same embedding model for all records and searches in a collection. See [vector search](VECTOR.md) for storage details.

To remove the example record, send `{"collection":"manual-demo","id":"p8-b"}` to `POST /vectors/delete`.

## Limits and errors

Request bodies and serialized successful responses each have a **1 MiB** limit. SQL strings are limited to **128 KiB** of UTF-8 after decoding. If a response is too large, request fewer columns, rows or matches.

API errors use the shape `{"error":"A valid bearer key is required."}`. Branch on the HTTP status code. Error messages may change.

| HTTP status | Meaning and recovery |
|---|---|
| 400 | Remove the query string or GET body. |
| 401 | The key is missing, invalid, expired or revoked. Check its lifetime and the single bearer header. The response includes `WWW-Authenticate: Bearer`. |
| 403 | Check the exact loopback host and port, the origin if sent, and the key's write permission. Cross-site requests are blocked. |
| 404 | Check the operation path under `/api/v1/`. |
| 405 | Use the method listed for the operation. |
| 408 | Finish sending the request body within 10 seconds. |
| 413 | The server could not read the body within the request limit. |
| 415 | Set the JSON media type and remove any content encoding. |
| 422 | Check the JSON fields, SQL endpoint, database error, vector dimensions or response size. |
| 500 | The database task was interrupted. Verify the resulting state before retrying. |
| 503 | All query workers are busy. Wait before retrying. |

If a connection drops or a write times out, check the affected record before resending. The server may have committed the change before the client received a response.
