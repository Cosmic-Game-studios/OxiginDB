# Exact vector search and source retrieval

OxiginDB stores text chunks together with their embeddings and JSON metadata. A search returns the closest chunks with their source references, ready for a retrieval-augmented generation (RAG) application. Your application supplies the embedding model and handles any answer generation.

## Try a persistent collection

The Rust example uses small hand-written vectors so the ranking is easy to verify. In a source checkout, save it as `examples/retrieve.rs` and run `cargo run --locked --no-default-features --example retrieve`. The example creates or opens `guide.oxdb` and writes two records under `manual-demo`. Use a fresh directory or a different filename if that database already contains your data.

```rust
use oxigindb::Database;
use serde_json::json;

fn main() -> Result<(), String> {
    let db = Database::open("guide.oxdb")?;
    db.vector_upsert(
        "manual-demo", "p2-a", &[1.0, 0.0, 0.0],
        "To start a new project, select New project.",
        &json!({"source": "guide.pdf", "page": 2}),
    )?;
    db.vector_upsert(
        "manual-demo", "p8-b", &[0.0, 1.0, 0.0],
        "Choose Export to save a copy.",
        &json!({"source": "guide.pdf", "page": 8}),
    )?;

    let hits = db.vector_search("manual-demo", &[0.2, 0.9, 0.0], 2)?;
    for hit in hits {
        println!("{:.4}  {}  {}  {}", hit.score, hit.id, hit.text, hit.metadata);
    }
    Ok(())
}
```

The first hit is `p8-b`, with cosine similarity about 0.9762. Its metadata identifies page 8. Running the program again replaces the same two IDs.

## Using real embeddings

1. Split a document into passages. Give each passage a stable ID and include its file or URL, page or section, and revision in the metadata.
2. Encode each passage using an embedding model. Call `vector_upsert` with its `&[f32]` coordinates, the passage text and the metadata.
3. Encode the question with the same model and preprocessing conventions. Call `vector_search` with the question vector. Use a separate collection when you change models, even if the dimension count stays the same.
4. Choose relevant hits, keeping the IDs and metadata with the text for citations. Similarity indicates direction in the embedding space. It does not verify a source or guarantee that the question has an answer.

## Rust API

All methods belong to `oxigindb::Database`. Each returns a `Result` with a string error. The two result structures are in `oxigindb::vector` and implement `serde::Serialize`.

| Method | Success value |
|---|---|
| `vector_upsert(collection, id, embedding, text, metadata)` | `()` after inserting or completely replacing one chunk |
| `vector_search(collection, embedding, k)` | `Vec<VectorHit>` with `id`, `score` as `f64`, `text` and `metadata` |
| `vector_delete(collection, id)` | `true` if a chunk was removed |
| `vector_collections()` | `Vec<CollectionInfo>` with `name`, `dimensions` and `count`, sorted by name |

Collection names and IDs are case-sensitive, nonblank UTF-8 strings. The first chunk fixes the dimension count until the last chunk is deleted. Embeddings require 1 to 4,096 finite coordinates and a nonzero norm. Vectors may have different lengths in different collections. Metadata is a JSON value with at most 120 nesting levels.

Choose `k` from 1 to 100. A valid query against an absent collection returns an empty list. A search returns at most `k` chunks, ordered by decreasing cosine similarity from +1 to −1. Equal scores are ordered by ascending ID. Negative scores are possible. There is no automatic cutoff.

## Storage and cost

The first insert creates the reserved SQL table `__oxigin_vectors_v1` in the same transaction. Each upsert stores all fields together. Classic replays these operations on open. Paged reads its persistent primary index on demand, and `Database::snapshot` copies live chunks. The log can retain superseded and deleted content. Use the vector API for writes. Direct SQL edits bypass embedding checks. An existing table with an incompatible schema is rejected. An exact match is treated as managed storage.

The primary index uses the byte length of the collection name, the name and the chunk ID as a compound key. A search seeks to the selected collection and scores every vector in that range. Search cost grows with both the chunk count in that collection and the vector dimensions. The top-k heap holds at most 100 candidates. The Paged path decodes one row at a time and retains a bounded set of candidates. Scores use double-precision arithmetic with a compensated dot product. Classic can reuse a packed, parallel scoring cache and holds a read lock during search. Paged searches use a consistent snapshot. For bulk ingestion, `Database::vector_upsert_batch` accepts 1–1,024 borrowed `VectorInput` records in one atomic transaction.

Embeddings use eight hexadecimal characters per 32-bit coordinate to preserve their exact bits in the existing SQL text format. A 1,536-dimensional embedding takes 12,288 bytes before row, text, metadata, index and log overhead. The database keeps its live working set in memory. This implementation uses exhaustive cosine scoring without an approximate nearest-neighbor index or an external service.
