//! Durable, exact cosine search over caller-supplied embeddings.
//!
//! The primary index narrows each search to one collection. Every vector in
//! that range is scored. Only the best k chunks are copied into the result.
//! Generate embeddings outside OxiginDB using the same model for all chunks
//! and queries in a collection. Include citations in the metadata object.
//!
//! ```
//! use oxigindb::Database;
//! use serde_json::json;
//!
//! let db = Database::memory();
//! db.vector_upsert("guide", "page-2", &[1., 0.], "Open the File menu.",
//!                  &json!({"source": "manual.pdf", "page": 2}))?;
//! let hits = db.vector_search("guide", &[0.9, 0.1], 3)?;
//! assert_eq!(hits[0].metadata["source"], "manual.pdf");
//! # Ok::<(), String>(())
//! ```

use crate::engine::{State, Table};
use crate::{Column, DataType, Database, Expr, LOCK_ERR, Op, Operand, Row, Statement, Value};
use ordered_float::OrderedFloat;
use serde::Serialize;
use serde_json::Value as Json;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};

const TABLE: &str = "__oxigin_vectors_v1";
const MAX_DIMS: usize = 4096;
const MAX_K: usize = 100;
const FIELDS: [(&str, DataType); 7] = [
    ("vector_key", DataType::Text),
    ("collection", DataType::Text),
    ("id", DataType::Text),
    ("dimensions", DataType::Int),
    ("embedding_hex", DataType::Text),
    ("chunk", DataType::Text),
    ("metadata", DataType::Text),
];

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct VectorHit {
    pub id: String,
    /// Cosine similarity in [-1, 1]. Larger values are closer.
    pub score: f64,
    pub text: String,
    pub metadata: Json,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CollectionInfo {
    pub name: String,
    pub dimensions: usize,
    pub count: usize,
}

fn table(state: &State) -> Result<Option<&Table>, String> {
    let Some(t) = state.tables.get(TABLE) else {
        return Ok(None);
    };
    if t.primary != Some(0)
        || t.columns.len() != FIELDS.len()
        || !t
            .columns
            .iter()
            .zip(FIELDS)
            .all(|(c, (name, ty))| c.name == name && c.ty == ty && !c.nullable)
    {
        return Err(format!(
            "Reserved table {TABLE} has an incompatible schema."
        ));
    }
    Ok(Some(t))
}

fn create() -> Statement {
    let columns = FIELDS
        .iter()
        .enumerate()
        .map(|(i, &(name, ty))| Column {
            name: name.into(),
            ty,
            primary: i == 0,
            nullable: false,
        })
        .collect();
    Statement::CreateTable {
        table: TABLE.into(),
        columns,
        if_not_exists: false,
    }
}

// Length-prefixed collection names keep arbitrary UTF-8 IDs and separators
// unambiguous. Appending the ID preserves ascending ID order within each range.
fn prefix(collection: &str) -> Result<String, String> {
    if collection.trim().is_empty() {
        return Err("A vector collection needs a name.".into());
    }
    Ok(format!("{}:{collection}:", collection.len()))
}

fn key(prefix: &str, id: &str) -> Result<Value, String> {
    if id.trim().is_empty() {
        return Err("A vector ID cannot be blank.".into());
    }
    Ok(Value::Text(format!("{prefix}{id}")))
}

fn matches_key(value: Value) -> Option<Expr> {
    Some(Expr::Compare(
        Operand::Column(FIELDS[0].0.into()),
        Op::Eq,
        Operand::Literal(value),
    ))
}

fn find<'a>(table: &'a Table, key: &Value) -> Option<&'a Row> {
    let id = table.lookup(0, key)?.next()?;
    table.rows.get(&id)
}

fn range<'a>(table: &'a Table, prefix: &'a str) -> impl Iterator<Item = &'a Row> {
    table
        .primary_from(Value::Text(prefix.into()))
        .map(|id| &table.rows[&id])
        .take_while(move |row| matches!(&row[0], Value::Text(key) if key.starts_with(prefix)))
}

struct Chunk<'a> {
    collection: &'a str,
    id: &'a str,
    dimensions: usize,
    data: &'a str,
    text: &'a str,
    metadata: &'a str,
}

fn chunk(row: &Row) -> Result<Chunk<'_>, String> {
    use Value::{Int, Text};
    let [
        Text(key),
        Text(collection),
        Text(id),
        Int(n),
        Text(data),
        Text(text),
        Text(metadata),
    ] = row.as_slice()
    else {
        return Err("Invalid stored vector row.".into());
    };
    let valid_key = key.split_once(':').is_some_and(|(len, rest)| {
        !len.starts_with(['0', '+'])
            && len.parse::<usize>() == Ok(collection.len())
            && rest
                .strip_prefix(collection)
                .and_then(|r| r.strip_prefix(':'))
                == Some(id.as_str())
    });
    if !valid_key || id.trim().is_empty() || collection.trim().is_empty() {
        return Err("Invalid stored vector key.".into());
    }
    if !(1..=MAX_DIMS as i64).contains(n) || data.len() != *n as usize * 8 {
        return Err("Invalid stored vector dimensions.".into());
    }
    Ok(Chunk {
        collection,
        id,
        dimensions: *n as usize,
        data,
        text,
        metadata,
    })
}

fn check_dimensions(expected: usize, received: usize) -> Result<(), String> {
    if expected != received {
        return Err(format!(
            "Collection requires {expected} dimensions. Received {received}."
        ));
    }
    Ok(())
}

// All finite f32 products, squared norms and products of two squared norms
// fit comfortably in f64, even for subnormals and at the dimension limit.
fn squared_norm(embedding: &[f32]) -> Result<f64, String> {
    if !(1..=MAX_DIMS).contains(&embedding.len()) {
        return Err(format!("Use an embedding with 1 to {MAX_DIMS} dimensions."));
    }
    let norm = embedding
        .iter()
        .map(|&x| f64::from(x) * f64::from(x))
        .sum::<f64>();
    if !norm.is_finite() {
        return Err("Embedding coordinates must be finite.".into());
    }
    if norm == 0.0 {
        return Err("A zero vector has no cosine similarity.".into());
    }
    Ok(norm)
}

// Fixed-width hex stores every f32 bit exactly in the existing TEXT type.
// A search reads the digits directly, with no JSON parsing or vector allocation
// in the candidate loop. The encoding is independent of host byte order.
const HEX: &[u8; 16] = b"0123456789abcdef";
const NIBBLE: [u8; 256] = {
    let mut lookup = [u8::MAX; 256];
    let mut i = 0;
    while i < 16 {
        lookup[HEX[i] as usize] = i as u8;
        i += 1;
    }
    lookup
};

fn encode(embedding: &[f32]) -> String {
    let mut data = String::with_capacity(embedding.len() * 8);
    for value in embedding {
        for byte in value.to_be_bytes() {
            data.push(HEX[(byte >> 4) as usize] as char);
            data.push(HEX[(byte & 15) as usize] as char);
        }
    }
    data
}

fn cosine(data: &str, query: &[f32], query_norm: f64) -> Result<f64, String> {
    let mut dot = 0.0_f64;
    let mut correction = 0.0;
    let mut norm = 0.0;
    let mut invalid = 0;
    let (coordinates, tail) = data.as_bytes().as_chunks::<8>();
    debug_assert!(tail.is_empty() && coordinates.len() == query.len());
    for (digits, &q) in coordinates.iter().zip(query) {
        let mut bits = 0_u32;
        for &byte in digits {
            let digit = NIBBLE[usize::from(byte)];
            invalid |= digit;
            bits = (bits << 4) | u32::from(digit);
        }
        let x = f64::from(f32::from_bits(bits));
        norm += x * x;
        // Compensate for cancellation between terms of opposite signs.
        let term = x * f64::from(q);
        let next = dot + term;
        correction += if dot.abs() >= term.abs() {
            (dot - next) + term
        } else {
            (term - next) + dot
        };
        dot = next;
    }
    if invalid > 15 || norm == 0.0 || !norm.is_finite() {
        return Err("Stored embedding contains invalid, nonfinite or all-zero coordinates.".into());
    }
    Ok(((dot + correction) / (norm * query_norm).sqrt()).clamp(-1., 1.))
}

// Bound recursion before serialization, including values created directly
// by Rust callers. This keeps stored metadata within serde_json's read limit.
fn validate_depth(value: &Json, levels: usize) -> Result<(), String> {
    if levels == 0 {
        return Err("Vector metadata exceeds 120 levels of nesting.".into());
    }
    match value {
        Json::Array(values) => values
            .iter()
            .try_for_each(|v| validate_depth(v, levels - 1)),
        Json::Object(map) => map.values().try_for_each(|v| validate_depth(v, levels - 1)),
        _ => Ok(()),
    }
}

// Ascending order is best first. The max-heap exposes the worst retained hit.
// IDs are unique in a collection, so equal scores break ties on ID alone.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Candidate<'a> {
    score: Reverse<OrderedFloat<f64>>,
    id: &'a str,
    text: &'a str,
    metadata: &'a str,
}

impl Database {
    /// Insert or fully replace a chunk. The first chunk sets the dimensions.
    /// The embedding, text and associated metadata commit together.
    pub fn vector_upsert(
        &self,
        collection: &str,
        id: &str,
        embedding: &[f32],
        text: &str,
        metadata: &Json,
    ) -> Result<(), String> {
        let prefix = prefix(collection)?;
        let key = key(&prefix, id)?;
        squared_norm(embedding)?;
        validate_depth(metadata, 120)?;
        let metadata =
            serde_json::to_string(metadata).map_err(|e| format!("Invalid vector metadata: {e}"))?;
        let row = vec![
            key,
            Value::Text(collection.into()),
            Value::Text(id.into()),
            Value::Int(embedding.len() as i64),
            Value::Text(encode(embedding)),
            Value::Text(text.into()),
            Value::Text(metadata),
        ];

        // Keep creation, dimension checks and the upsert under one write lock.
        let mut inner = self.inner.write().map_err(|_| LOCK_ERR)?;
        let mut batch = Vec::with_capacity(2);
        let mut update = false;
        if let Some(t) = table(&inner.state)? {
            if let Some(first) = range(t, &prefix).next() {
                check_dimensions(chunk(first)?.dimensions, embedding.len())?;
            }
            if let Some(existing) = find(t, &row[0]) {
                check_dimensions(chunk(existing)?.dimensions, embedding.len())?;
                update = true;
            }
        } else {
            batch.push(create());
        }
        if update {
            let mut cells = row.into_iter();
            let filter = matches_key(cells.next().unwrap());
            let assignments = FIELDS[1..]
                .iter()
                .zip(cells)
                .map(|(&(name, _), v)| (name.into(), v))
                .collect();
            batch.push(Statement::Update {
                table: TABLE.into(),
                assignments,
                filter,
            });
        } else {
            batch.push(Statement::Insert {
                table: TABLE.into(),
                columns: vec![],
                rows: vec![row],
            });
        }
        Self::execute_locked(&mut inner, &batch, false)?;
        Ok(())
    }

    /// Score every chunk in this collection and return up to k hits, ordered
    /// by descending cosine similarity and then ascending, case-sensitive ID.
    pub fn vector_search(
        &self,
        collection: &str,
        embedding: &[f32],
        k: usize,
    ) -> Result<Vec<VectorHit>, String> {
        if !(1..=MAX_K).contains(&k) {
            return Err(format!("Choose a result count from 1 to {MAX_K}."));
        }
        let prefix = prefix(collection)?;
        let query_norm = squared_norm(embedding)?;
        let inner = self.inner.read().map_err(|_| LOCK_ERR)?;
        let Some(t) = table(&inner.state)? else {
            return Ok(vec![]);
        };
        let mut best = BinaryHeap::with_capacity(k);
        for row in range(t, &prefix) {
            let item = chunk(row)?;
            check_dimensions(item.dimensions, embedding.len())?;
            let score = cosine(item.data, embedding, query_norm)?;
            let candidate = Candidate {
                score: Reverse(OrderedFloat(score)),
                id: item.id,
                text: item.text,
                metadata: item.metadata,
            };
            if best.len() < k {
                best.push(candidate);
            } else if let Some(mut worst) = best.peek_mut()
                && candidate < *worst
            {
                *worst = candidate;
            }
        }
        best.into_sorted_vec()
            .into_iter()
            .map(|hit| {
                let metadata = serde_json::from_str(hit.metadata)
                    .map_err(|e| format!("Invalid stored vector metadata: {e}"))?;
                Ok(VectorHit {
                    id: hit.id.into(),
                    score: hit.score.0.into_inner(),
                    text: hit.text.into(),
                    metadata,
                })
            })
            .collect()
    }

    /// Delete one chunk. Removing the last chunk releases the collection name
    /// and allows its next insert to choose a different dimensionality.
    pub fn vector_delete(&self, collection: &str, id: &str) -> Result<bool, String> {
        let key = key(&prefix(collection)?, id)?;
        let mut inner = self.inner.write().map_err(|_| LOCK_ERR)?;
        let Some(existing) = table(&inner.state)?.and_then(|t| find(t, &key)) else {
            return Ok(false);
        };
        chunk(existing)?;
        let delete = Statement::Delete {
            table: TABLE.into(),
            filter: matches_key(key),
        };
        Ok(Self::execute_locked(&mut inner, &[delete], false)?.affected == 1)
    }

    /// Return nonempty collections in ascending name order.
    pub fn vector_collections(&self) -> Result<Vec<CollectionInfo>, String> {
        let inner = self.inner.read().map_err(|_| LOCK_ERR)?;
        let Some(t) = table(&inner.state)? else {
            return Ok(vec![]);
        };
        let mut collections = BTreeMap::new();
        for row in t.rows.values() {
            let item = chunk(row)?;
            let info = collections
                .entry(item.collection)
                .or_insert_with(|| CollectionInfo {
                    name: item.collection.into(),
                    dimensions: item.dimensions,
                    count: 0,
                });
            check_dimensions(info.dimensions, item.dimensions)?;
            info.count += 1;
        }
        Ok(collections.into_values().collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn exact_scores_ties_and_top_k_are_deterministic() -> Result<(), String> {
        let db = Database::memory();
        for (id, v) in [
            ("z", [4., 0.]),
            ("b", [0., -1.]),
            ("m", [3., 4.]),
            ("a", [-1., 0.]),
            ("n", [1., 0.]),
            ("p", [0., 1.]),
        ] {
            db.vector_upsert("notes", id, &v, id, &json!({"source":id}))?;
        }
        let all = db.vector_search("notes", &[2., 0.], 100)?;
        assert_eq!(
            all.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
            ["n", "z", "m", "b", "p", "a"]
        );
        assert_eq!(
            all.iter().map(|h| h.score).collect::<Vec<_>>(),
            [1., 1., 0.6, 0., 0., -1.]
        );
        for k in 1..=6 {
            assert_eq!(db.vector_search("notes", &[2., 0.], k)?, all[..k]);
        }
        assert_eq!(all[2].text, "m");
        assert_eq!(all[2].metadata["source"], "m");
        Ok(())
    }

    #[test]
    fn bounded_ranking_matches_independent_full_sort() -> Result<(), String> {
        let db = Database::memory();
        let query = [1., -3., 2.];
        let mut reference = Vec::new();
        for i in (0..221).rev() {
            let id = format!("chunk-{i:03}");
            let vector = [
                (i % 31) as f32 - 15.,
                (i % 17) as f32 - 8.,
                (i % 5) as f32 + 1.,
            ];
            db.vector_upsert("library", &id, &vector, "", &Json::Null)?;
            let [x, y, z] = vector.map(f64::from);
            let cosine = (x - 3. * y + 2. * z) / ((x * x + y * y + z * z) * 14.).sqrt();
            reference.push((id, cosine));
        }
        reference.sort_by(|(a, x), (b, y)| y.total_cmp(x).then(a.cmp(b)));
        for k in [1, 3, 7, 33, 100] {
            let results = db.vector_search("library", &query, k)?;
            assert_eq!(results.len(), k);
            for (hit, (id, score)) in results.iter().zip(&reference) {
                assert_eq!(&hit.id, id);
                assert!((hit.score - score).abs() < 1e-14);
            }
        }
        Ok(())
    }

    #[test]
    fn validation_never_commits_partial_rows() -> Result<(), String> {
        let db = Database::memory();
        assert!(db.vector_search("new", &[1.], 1)?.is_empty());
        assert!(!db.vector_delete("new", "a")?);
        for bad in [
            vec![],
            vec![0., -0.],
            vec![f32::NAN],
            vec![1., f32::INFINITY],
            vec![f32::NEG_INFINITY],
            vec![1.; 4097],
        ] {
            assert!(db.vector_upsert("t", "bad", &bad, "", &Json::Null).is_err());
            assert!(db.vector_search("t", &bad, 1).is_err());
        }
        for k in [0, 101, usize::MAX] {
            assert!(db.vector_search("t", &[1.], k).is_err());
        }
        assert!(db.vector_upsert(" ", "a", &[1.], "", &Json::Null).is_err());
        assert!(db.vector_upsert("t", "", &[1.], "", &Json::Null).is_err());
        let mut deep = Json::Null;
        for _ in 0..120 {
            deep = Json::Array(vec![deep]);
        }
        assert!(db.vector_upsert("t", "a", &[1.], "", &deep).is_err());
        assert!(db.schema()?.tables.is_empty());

        db.vector_upsert("t", "a", &[1.], "original", &Json::Null)?;
        for id in ["a", "b"] {
            assert!(
                db.vector_upsert("t", id, &[1., 0.], "wrong", &Json::Null)
                    .is_err()
            );
        }
        assert!(db.vector_search("t", &[1., 0.], 2).is_err());
        let hits = db.vector_search("t", &[-1.], 1)?;
        assert_eq!(hits[0].text, "original");
        assert_eq!(hits[0].score, -1.);
        assert!(db.vector_delete("t", "a")?);
        assert!(db.vector_collections()?.is_empty());
        db.vector_upsert("t", "b", &[1., 0.], "new", &Json::Null)?;
        assert_eq!(db.vector_collections()?[0].dimensions, 2);
        Ok(())
    }

    #[test]
    fn finite_extremes_and_cancellation_remain_searchable() -> Result<(), String> {
        let db = Database::memory();
        for (name, coordinate) in [("high", f32::MAX), ("low", f32::from_bits(1))] {
            let v = vec![coordinate; MAX_DIMS];
            db.vector_upsert(name, "one", &v, "", &Json::Null)?;
            let score = db.vector_search(name, &v, 1)?[0].score;
            assert!((score - 1.).abs() < 1e-12);
        }
        db.vector_upsert("mixed", "one", &[f32::MAX, 1., f32::MAX], "", &Json::Null)?;
        assert!(db.vector_search("mixed", &[f32::MAX, 1., -f32::MAX], 1)?[0].score > 0.);
        Ok(())
    }

    #[test]
    fn metadata_and_replacements_survive_replay_and_snapshot() -> Result<(), String> {
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("vectors.oxdb");
        let copy = dir.path().join("snapshot.oxdb");
        let db = Database::create(&original)?;
        let name = "Ä:1";
        let id = "x'; DROP TABLE keep;--";
        let text = "Chapter 7\nA quoted 'line' with Ω.";
        let metadata = json!({"source":"handbook.pdf","page":7,"spans":[[5,32]]});
        db.execute("CREATE TABLE keep(x INT)")?;
        db.vector_upsert(name, id, &[-1., 0.], "old", &Json::Null)?;
        db.vector_upsert(name, id, &[3., 4.], text, &metadata)?;
        db.vector_upsert(name, "temporary", &[1., 0.], "removed", &Json::Null)?;
        db.vector_upsert("Ä", &format!("1:{id}"), &[1.], "other", &Json::Null)?;
        assert!(db.vector_delete(name, "temporary")?);
        assert!(!db.vector_delete(name, "temporary")?);
        db.snapshot(&copy)?;
        drop(db);
        for path in [original, copy] {
            let db = Database::open_existing(path)?;
            assert_eq!(
                db.vector_collections()?,
                vec![
                    CollectionInfo {
                        name: "Ä".into(),
                        dimensions: 1,
                        count: 1
                    },
                    CollectionInfo {
                        name: name.into(),
                        dimensions: 2,
                        count: 1
                    },
                ]
            );
            assert_eq!(
                db.vector_search(name, &[1., 0.], 10)?,
                vec![VectorHit {
                    id: id.into(),
                    score: 0.6,
                    text: text.into(),
                    metadata: metadata.clone()
                }]
            );
            assert_eq!(db.vector_search("Ä", &[1.], 10)?[0].text, "other");
            db.execute("SELECT * FROM keep")?;
        }
        Ok(())
    }

    #[test]
    fn incompatible_tables_and_unrelated_corrupt_rows_are_isolated() -> Result<(), String> {
        let db = Database::memory();
        db.execute(
            "CREATE TABLE __oxigin_vectors_v1(id INT); INSERT INTO __oxigin_vectors_v1 VALUES (7)",
        )?;
        assert!(db.vector_upsert("t", "1", &[1.], "", &Json::Null).is_err());
        assert!(db.vector_delete("t", "1").is_err());
        assert!(db.vector_search("t", &[1.], 1).is_err());
        assert!(db.vector_collections().is_err());
        assert_eq!(
            db.execute("SELECT id FROM __oxigin_vectors_v1")?.rows,
            vec![vec![Value::Int(7)]]
        );

        let db = Database::memory();
        for name in ["a", "b", "c"] {
            db.vector_upsert(name, "1", &[1.], name, &Json::Null)?;
        }
        for data in ["gggggggg", "7f800000", "7fc00000", "00000000", "0000"] {
            db.execute(&format!(
                "UPDATE __oxigin_vectors_v1 SET embedding_hex='{data}' WHERE collection='b'"
            ))?;
            assert!(db.vector_search("b", &[1.], 1).is_err());
            for name in ["a", "c"] {
                assert_eq!(db.vector_search(name, &[1.], 1)?[0].text, name);
            }
        }
        Ok(())
    }

    #[test]
    fn concurrent_first_upserts_agree_on_dimensions() {
        let db = Database::memory();
        let barrier = std::sync::Barrier::new(8);
        let successes = std::thread::scope(|s| {
            let writers = (0..8)
                .map(|i| {
                    let (db, barrier) = (&db, &barrier);
                    s.spawn(move || {
                        barrier.wait();
                        db.vector_upsert(
                            "shared",
                            &i.to_string(),
                            &vec![1.; 1 + i % 2],
                            "",
                            &Json::Null,
                        )
                    })
                })
                .collect::<Vec<_>>();
            writers
                .into_iter()
                .map(|w| w.join().unwrap())
                .filter(Result::is_ok)
                .count()
        });
        assert_eq!(successes, 4);
        let info = db.vector_collections().unwrap();
        assert_eq!(info.len(), 1);
        assert_eq!(info[0].count, 4);
        assert_eq!(
            db.vector_search("shared", &vec![1.; info[0].dimensions], 10)
                .unwrap()
                .len(),
            4
        );
    }
}
