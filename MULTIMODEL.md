# String keys and JSON documents

The same OxiginDB database can hold SQL tables, expiring string keys and collections of JSON objects. Classic commits changes through the transaction log. Paged writes rows and primary indexes together in a disk transaction. A snapshot includes all three data models.

## Try the Rust API

Run the [complete example](examples/catalog.rs) in a checkout. It operates in memory and leaves no data file behind.

```sh
cargo run --locked --no-default-features --example catalog
```

```rust
use oxigindb::Database;
use serde_json::json;

fn main() -> Result<(), String> {
    let db = Database::memory();
    db.kv_set("session:42", "active", Some(900))?;
    for item in db.kv_list("session:", 25)? {
        println!("{} = {}", item.key, item.value);
    }

    let product = json!({
        "title": "Field notebook",
        "stock": {"available": true},
        "colors": ["blue", "green"]
    });
    db.doc_put("products", "P-102", &product)?;
    let available = db.doc_list("products", Some(("stock.available", &json!(true))), 20)?;
    for item in available {
        println!("{} {}", item.id, item.document["title"]);
    }
    Ok(())
}
```

Use `Database::open("catalog.oxdb")?` for persistence. With either constructor you can share a database handle using `Arc<Database>`. Each mutation runs in a single transaction, including the existence check for insert or replacement. Separate method calls commit independently.

## String keys

Every method returns a Rust `Result` with a string error. The success values are shown below.

| Method | Success value |
|---|---|
| `kv_set(key, value, ttl_seconds)` | `()` after insert or replacement. Pass `None` to remove any previous deadline. |
| `kv_get(key)` | `Option<KvEntry>` for a live key |
| `kv_list(prefix, limit)` | `Vec<KvEntry>` ordered by key. An empty prefix matches every live key. |
| `kv_delete(key)` | `true` if a live key was deleted. An expired row is removed and yields `false`. |
| `kv_purge_expired()` | Number of expired rows removed |

Keys are nonempty UTF-8 strings. Values can be empty. Prefixes are literal and case-sensitive, including `%` and `_`. The primary index seeks to the start of the prefix and stops at the end of the range or after the requested number of live results.

`KvEntry` contains `key`, `value` and `expires_at_ms`. Pass a positive whole number of seconds in `Some(seconds)`. The database stores an absolute Unix time in milliseconds so the deadline survives reopening. Wall-clock changes can affect expiration. Reads hide expired values immediately. Reclaim expired rows with `kv_purge_expired()`. This scans the key table and can hold up writers. There is no background cleanup task.

## JSON collections

| Method | Success value |
|---|---|
| `doc_put(collection, id, &document)` | `()` after inserting or completely replacing an object |
| `doc_get(collection, id)` | `Option<Document>` |
| `doc_list(collection, filter, limit)` | `Vec<Document>` ordered by ID |
| `doc_delete(collection, id)` | `true` if a document was removed |
| `doc_collections()` | Sorted names of collections containing at least one document |

Each `Document` contains `collection`, `id` and a `serde_json::Value` named `document`. Both names and IDs must be nonempty strings. A document must be a JSON object and may contain nested objects, arrays and scalar values. The maximum depth is 120 levels including the root and scalar leaves.

Pass `None` for all documents or `Some(("colors.0", &json!("blue")))` for a typed equality test on the first array item. Paths are case-sensitive. A missing field differs from JSON `null`. Empty path segments are invalid. Literal dots inside object field names cannot be addressed with this path syntax. A limit of zero returns an empty list.

The primary index locates the collection or a single document. Filtering by a nested field parses candidate documents in ID order until the limit is reached or the collection ends. JSON subfields have no secondary indexes. Collection discovery scans the document table.

## Reserved SQL tables

The first successful write creates the corresponding table in the same transaction. Reads on an unused store return empty results. Reserve both names exclusively for OxiginDB.

| Table | Columns in order |
|---|---|
| `__oxigin_kv_v1` | `key TEXT PRIMARY KEY`, `value TEXT NOT NULL`, `expires_at_ms INTEGER` |
| `__oxigin_documents_v1` | `doc_key TEXT PRIMARY KEY`, `collection TEXT NOT NULL`, `id TEXT NOT NULL`, `document TEXT NOT NULL` |

The API rejects a conflicting table with an incompatible schema. A table with the exact reserved name and schema is treated as managed storage. Document keys encode the UTF-8 byte length of the collection followed by the collection and ID, separated by colons. User values enter the engine as typed data.

SQL queries can inspect these tables, including expired rows. Direct SQL edits can bypass document validation and key expiration rules. Use the methods above for writes. The transaction log can retain superseded and deleted values. To create a compact copy of current rows, purge expired keys first and then call `db.snapshot("compact.oxdb")?` with a new path.

OxiginDB exposes its own API for these use cases. Redis and MongoDB wire protocols, distributed replication, automatic eviction and multi-document query operators are outside this implementation.
