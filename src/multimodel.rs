//! String keys and JSON documents share the SQL engine's transactions,
//! primary indexes, snapshots and log. No secondary store is involved.
use crate::engine::{State, Table};
use crate::{Column, DataType, Database, Expr, LOCK_ERR, Op, Operand, Row, Statement, Value};
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;
use std::collections::BTreeSet;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KvEntry {
    pub key: String,
    pub value: String,
    pub expires_at_ms: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Document {
    pub collection: String,
    pub id: String,
    pub document: Json,
}

struct Store {
    name: &'static str,
    // The first field is the primary key. Each tuple contains name, type, nullable.
    fields: &'static [(&'static str, DataType, bool)],
}

const KV: Store = Store {
    name: "__oxigin_kv_v1",
    fields: &[
        ("key", DataType::Text, false),
        ("value", DataType::Text, false),
        ("expires_at_ms", DataType::Int, true),
    ],
};

const DOCS: Store = Store {
    name: "__oxigin_documents_v1",
    fields: &[
        ("doc_key", DataType::Text, false),
        ("collection", DataType::Text, false),
        ("id", DataType::Text, false),
        ("document", DataType::Text, false),
    ],
};

impl Store {
    // Validation and use always occur under the same database lock.
    fn table<'a>(&self, state: &'a State) -> Result<Option<&'a Table>, String> {
        let Some(table) = state.tables.get(self.name) else {
            return Ok(None);
        };
        let valid = table.primary == Some(0)
            && table.columns.len() == self.fields.len()
            && table
                .columns
                .iter()
                .zip(self.fields)
                .all(|(c, &(name, ty, nullable))| {
                    c.name == name && c.ty == ty && c.nullable == nullable
                });
        if !valid {
            return Err(format!(
                "Reserved table {} has an incompatible schema. No changes were made.",
                self.name
            ));
        }
        Ok(Some(table))
    }

    fn create(&self) -> Statement {
        let columns = self
            .fields
            .iter()
            .enumerate()
            .map(|(i, &(name, ty, nullable))| Column {
                name: name.into(),
                ty,
                nullable,
                primary: i == 0,
            })
            .collect();
        Statement::CreateTable {
            table: self.name.into(),
            columns,
            if_not_exists: false,
        }
    }

    fn matches(&self, key: Value) -> Expr {
        Expr::Compare(
            Operand::Column(self.fields[0].0.into()),
            Op::Eq,
            Operand::Literal(key),
        )
    }

    fn read<T: Default>(
        &self,
        db: &Database,
        f: impl FnOnce(&Table) -> Result<T, String>,
    ) -> Result<T, String> {
        let inner = db.inner.read().map_err(|_| LOCK_ERR)?;
        match self.table(&inner.state)? {
            Some(table) => f(table),
            None => Ok(T::default()),
        }
    }

    fn get<T>(
        &self,
        db: &Database,
        key: Value,
        decode: impl FnOnce(&Row) -> Result<Option<T>, String>,
    ) -> Result<Option<T>, String> {
        if let Some(disk) = &db.disk {
            return disk.read(|tx| {
                if self.table(&tx.layout()?)?.is_none() {
                    return Ok(None);
                }
                match tx.get(self.name, &key)? {
                    Some(row) => decode(&row),
                    None => Ok(None),
                }
            });
        }
        self.read(db, |table| match find(table, &key) {
            Some(row) => decode(row),
            None => Ok(None),
        })
    }

    // The limit counts live, matching results, not raw records visited.
    fn paged_list<T>(
        &self,
        tx: &mut crate::paged::Tx<'_>,
        prefix: &str,
        limit: usize,
        mut decode: impl FnMut(&Row) -> Result<Option<T>, String>,
    ) -> Result<Vec<T>, String> {
        let mut results = Vec::new();
        if self.table(&tx.layout()?)?.is_some() && limit > 0 {
            tx.prefix(self.name, prefix, |row| {
                if let Some(item) = decode(row)? {
                    results.push(item);
                }
                Ok(results.len() < limit)
            })?;
        }
        Ok(results)
    }

    // Bind all user data as typed values. The one write lock covers lookup,
    // optional table creation and the durable commit, including on first use.
    fn put(&self, db: &Database, row: Row) -> Result<(), String> {
        if let Some(disk) = &db.disk {
            return disk.write(|tx| {
                let exists = self.table(&tx.layout()?)?.is_some();
                let replace = exists && tx.get(self.name, &row[0])?.is_some();
                tx.execute(&self.put_batch(row, exists, replace))?;
                Ok(())
            });
        }
        let mut inner = db.inner.write().map_err(|_| LOCK_ERR)?;
        let table = self.table(&inner.state)?;
        let replace = table.and_then(|t| find(t, &row[0])).is_some();
        let batch = self.put_batch(row, table.is_some(), replace);
        Database::execute_locked(&mut inner, &batch, false)?;
        Ok(())
    }

    fn put_batch(&self, row: Row, exists: bool, replace: bool) -> Vec<Statement> {
        let mut batch = Vec::with_capacity(2);
        if replace {
            let mut cells = row.into_iter();
            let key = cells.next().unwrap();
            let assignments = self.fields[1..]
                .iter()
                .zip(cells)
                .map(|(&(name, _, _), value)| (name.into(), value))
                .collect();
            batch.push(Statement::Update {
                table: self.name.into(),
                assignments,
                filter: Some(self.matches(key)),
            });
        } else {
            if !exists {
                batch.push(self.create());
            }
            batch.push(Statement::Insert {
                table: self.name.into(),
                columns: vec![],
                rows: vec![row],
            });
        }
        batch
    }

    fn delete(
        &self,
        db: &Database,
        key: Value,
        visible: impl FnOnce(&Row) -> Result<bool, String>,
    ) -> Result<bool, String> {
        let delete = |key| Statement::Delete {
            table: self.name.into(),
            filter: Some(self.matches(key)),
        };
        if let Some(disk) = &db.disk {
            return disk.write(|tx| {
                if self.table(&tx.layout()?)?.is_none() {
                    return Ok(false);
                }
                let Some(row) = tx.get(self.name, &key)? else {
                    return Ok(false);
                };
                let existed = visible(&row)?;
                tx.execute(&[delete(key)])?;
                Ok(existed)
            });
        }
        let mut inner = db.inner.write().map_err(|_| LOCK_ERR)?;
        let Some(row) = self.table(&inner.state)?.and_then(|t| find(t, &key)) else {
            return Ok(false);
        };
        let existed = visible(row)?;
        Database::execute_locked(&mut inner, &[delete(key)], false)?;
        Ok(existed)
    }
}

fn find<'a>(table: &'a Table, key: &Value) -> Option<&'a Row> {
    let id = table.lookup(0, key)?.next()?;
    table.rows.get(&id)
}

fn prefixed<'a>(table: &'a Table, prefix: &'a str) -> impl Iterator<Item = &'a Row> {
    table
        .primary_from(Value::Text(prefix.into()))
        .map(|id| &table.rows[&id])
        .take_while(move |row| matches!(&row[0],Value::Text(key) if key.starts_with(prefix)))
}

fn required(s: &str, label: &str) -> Result<(), String> {
    if s.is_empty() {
        return Err(format!("{label} cannot be empty."));
    }
    Ok(())
}

fn now_ms() -> Result<i64, String> {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "The system clock is before the Unix epoch.")?;
    elapsed
        .as_millis()
        .try_into()
        .map_err(|_| "The system clock is out of range.".into())
}

fn kv_fields(row: &Row) -> Result<(&str, &str, Option<i64>), String> {
    let [Value::Text(key), Value::Text(value), expiry] = row.as_slice() else {
        return Err("Invalid stored key-value row.".into());
    };
    match expiry {
        Value::Int(deadline) => Ok((key, value, Some(*deadline))),
        Value::Null => Ok((key, value, None)),
        _ => Err("Invalid stored key expiration.".into()),
    }
}

fn entry(row: &Row, now: i64) -> Result<Option<KvEntry>, String> {
    let (key, value, expires_at_ms) = kv_fields(row)?;
    if expires_at_ms.is_some_and(|deadline| deadline <= now) {
        return Ok(None);
    }
    Ok(Some(KvEntry {
        key: key.into(),
        value: value.into(),
        expires_at_ms,
    }))
}

fn purge(now: i64) -> Statement {
    Statement::Delete {
        table: KV.name.into(),
        filter: Some(Expr::Compare(
            Operand::Column("expires_at_ms".into()),
            Op::Le,
            Operand::Literal(Value::Int(now)),
        )),
    }
}

// Length in UTF-8 bytes keeps the compound key unambiguous even if either
// component contains arbitrary delimiters. Within a collection, IDs are sorted.
fn collection_prefix(collection: &str) -> Result<String, String> {
    required(collection, "Collection name")?;
    Ok(format!("{}:{collection}:", collection.len()))
}

fn doc_key(collection: &str, id: &str) -> Result<Value, String> {
    required(id, "Document ID")?;
    Ok(Value::Text(collection_prefix(collection)? + id))
}

fn document_fields(row: &Row) -> Result<(&str, &str, &str), String> {
    let [
        key,
        Value::Text(collection),
        Value::Text(id),
        Value::Text(text),
    ] = row.as_slice()
    else {
        return Err("Invalid document row.".into());
    };
    if *key != doc_key(collection, id)? {
        return Err("Inconsistent document key.".into());
    }
    Ok((collection, id, text))
}

fn document(row: &Row) -> Result<Document, String> {
    let (collection, id, text) = document_fields(row)?;
    let document: Json =
        serde_json::from_str(text).map_err(|e| format!("Invalid stored JSON: {e}"))?;
    if !document.is_object() {
        return Err("A stored document must be a JSON object.".into());
    }
    Ok(Document {
        collection: collection.into(),
        id: id.into(),
        document,
    })
}

fn path_value<'a>(mut value: &'a Json, path: &str) -> Option<&'a Json> {
    for part in path.split('.') {
        value = match value {
            Json::Object(map) => map.get(part)?,
            Json::Array(items) if part.bytes().all(|b| b.is_ascii_digit()) => {
                items.get(part.parse::<usize>().ok()?)?
            }
            _ => return None,
        };
    }
    Some(value)
}

// Bound recursion for programmatically constructed values too. Keep every
// stored document within serde_json's default reader depth.
fn check_depth(value: &Json, remaining: usize) -> Result<(), String> {
    if remaining == 0 {
        return Err("Document nesting exceeds 120 levels.".into());
    }
    match value {
        Json::Object(map) => map.values().try_for_each(|v| check_depth(v, remaining - 1)),
        Json::Array(items) => items.iter().try_for_each(|v| check_depth(v, remaining - 1)),
        _ => Ok(()),
    }
}

impl Database {
    /// Replace a string value. None clears an earlier expiration.
    pub fn kv_set(&self, key: &str, value: &str, ttl_seconds: Option<u64>) -> Result<(), String> {
        required(key, "Key")?;
        let deadline = match ttl_seconds {
            None => Value::Null,
            Some(0) => return Err("TTL must be a positive number of seconds.".into()),
            Some(seconds) => {
                let now = now_ms()?;
                Value::Int(
                    seconds
                        .checked_mul(1000)
                        .and_then(|n| i64::try_from(n).ok())
                        .and_then(|ms| now.checked_add(ms))
                        .ok_or("TTL is out of range.")?,
                )
            }
        };
        KV.put(
            self,
            vec![Value::Text(key.into()), Value::Text(value.into()), deadline],
        )
    }

    pub fn kv_get(&self, key: &str) -> Result<Option<KvEntry>, String> {
        required(key, "Key")?;
        KV.get(self, Value::Text(key.into()), |row| entry(row, now_ms()?))
    }

    /// Literal, case-sensitive prefix. The limit applies after expiration.
    pub fn kv_list(&self, prefix: &str, limit: usize) -> Result<Vec<KvEntry>, String> {
        if let Some(disk) = &self.disk {
            return disk.read(|tx| {
                let now = now_ms()?;
                KV.paged_list(tx, prefix, limit, |row| entry(row, now))
            });
        }
        KV.read(self, |table| {
            let now = now_ms()?;
            prefixed(table, prefix)
                .filter_map(|row| entry(row, now).transpose())
                .take(limit)
                .collect()
        })
    }

    /// Return true only if a live key was removed.
    pub fn kv_delete(&self, key: &str) -> Result<bool, String> {
        required(key, "Key")?;
        KV.delete(self, Value::Text(key.into()), |row| {
            let now = now_ms()?;
            Ok(kv_fields(row)?.2.is_none_or(|deadline| deadline > now))
        })
    }

    /// Remove expired rows in one transaction. Reads never write to the log.
    pub fn kv_purge_expired(&self) -> Result<usize, String> {
        if let Some(disk) = &self.disk {
            return disk.write(|tx| {
                if KV.table(&tx.layout()?)?.is_none() {
                    return Ok(0);
                }
                Ok(tx.execute(&[purge(now_ms()?)])?.affected)
            });
        }
        let mut inner = self.inner.write().map_err(|_| LOCK_ERR)?;
        let Some(table) = KV.table(&inner.state)? else {
            return Ok(0);
        };
        let now = now_ms()?;
        let mut expired = false;
        for row in table.rows.values() {
            if kv_fields(row)?.2.is_some_and(|t| t <= now) {
                expired = true;
                break;
            }
        }
        if !expired {
            return Ok(0);
        }
        Ok(Self::execute_locked(&mut inner, &[purge(now)], false)?.affected)
    }

    /// Insert or fully replace a JSON object at the given collection and ID.
    pub fn doc_put(&self, collection: &str, id: &str, document: &Json) -> Result<(), String> {
        let key = doc_key(collection, id)?;
        if !document.is_object() {
            return Err("A document must be a JSON object.".into());
        }
        check_depth(document, 120)?;
        let text = serde_json::to_string(document)
            .map_err(|e| format!("Cannot serialize document: {e}"))?;
        DOCS.put(
            self,
            vec![
                key,
                Value::Text(collection.into()),
                Value::Text(id.into()),
                Value::Text(text),
            ],
        )
    }

    pub fn doc_get(&self, collection: &str, id: &str) -> Result<Option<Document>, String> {
        let key = doc_key(collection, id)?;
        DOCS.get(self, key, |row| document(row).map(Some))
    }

    /// Return documents by ascending ID. A filter matches exact JSON values
    /// at a dot-separated path, with zero-based numeric array indices.
    pub fn doc_list(
        &self,
        collection: &str,
        filter: Option<(&str, &Json)>,
        limit: usize,
    ) -> Result<Vec<Document>, String> {
        let prefix = collection_prefix(collection)?;
        if let Some((path, _)) = filter
            && path.split('.').any(str::is_empty)
        {
            return Err("A document path cannot contain empty segments.".into());
        }
        let decode = |row: &Row| {
            let doc = document(row)?;
            let matches = filter
                .is_none_or(|(path, expected)| path_value(&doc.document, path) == Some(expected));
            Ok(matches.then_some(doc))
        };
        if let Some(disk) = &self.disk {
            return disk.read(|tx| DOCS.paged_list(tx, &prefix, limit, decode));
        }
        DOCS.read(self, |table| {
            prefixed(table, &prefix)
                .filter_map(|row| decode(row).transpose())
                .take(limit)
                .collect()
        })
    }

    pub fn doc_delete(&self, collection: &str, id: &str) -> Result<bool, String> {
        DOCS.delete(self, doc_key(collection, id)?, |_| Ok(true))
    }

    /// Collection names are derived from the currently stored documents.
    pub fn doc_collections(&self) -> Result<Vec<String>, String> {
        if let Some(disk) = &self.disk {
            return disk.read(|tx| {
                let mut names = BTreeSet::new();
                if DOCS.table(&tx.layout()?)?.is_some() {
                    tx.prefix(DOCS.name, "", |row| {
                        let (name, _, _) = document_fields(row)?;
                        if !names.contains(name) {
                            names.insert(name.to_owned());
                        }
                        Ok(true)
                    })?;
                }
                Ok(names.into_iter().collect())
            });
        }
        DOCS.read(self, |table| {
            let names: BTreeSet<_> = table
                .rows
                .values()
                .filter_map(|r| match &r[1] {
                    Value::Text(name) => Some(name),
                    _ => None,
                })
                .collect();
            Ok(names.into_iter().cloned().collect())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn paged_values_and_documents_preserve_order_filters_and_ttl() -> Result<(), String> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stores.oxdb");
        let db = Database::create_paged(&path, 4 * 1024 * 1024)?;
        assert!(db.kv_get("missing")?.is_none());
        assert!(!db.kv_delete("missing")?);
        assert_eq!(db.kv_purge_expired()?, 0);
        assert!(db.doc_get("c", "i")?.is_none());
        assert!(!db.doc_delete("c", "i")?);
        assert!(db.doc_collections()?.is_empty());
        assert!(db.schema()?.tables.is_empty());

        for key in ["p%_3", "pXX", "p%_1", "p%_2", "p%_0"] {
            db.kv_set(key, key, None)?;
        }
        db.kv_set("p%_3", "renewed", Some(3600))?;
        let renewed = db.kv_get("p%_3")?.unwrap();
        assert!(renewed.expires_at_ms.is_some());
        db.execute("UPDATE __oxigin_kv_v1 SET expires_at_ms=1 WHERE key < 'p%_2'")?;
        let text = "Ω'; DROP TABLE __oxigin_kv_v1; --";
        db.doc_put("α:b", "c", &json!({"note":text}))?;
        db.doc_put("α", "b:c", &json!({"a":[{"n":"3"}]}))?;
        db.doc_put("α", "b:d", &json!({}))?;
        let updated = json!({"a":[{"n":3}], "other": null, "note":text});
        db.doc_put("α", "b:d", &updated)?;
        db.doc_put("α", "b:e", &json!({"a":[{"n":3}]}))?;
        drop(db);

        let db = Database::open_existing(&path)?;
        assert_eq!(db.kv_get("p%_3")?, Some(renewed));
        assert!(db.kv_get("p%_1")?.is_none());
        assert!(db.kv_list("", 0)?.is_empty());
        assert_eq!(db.kv_list("p%_", 1)?[0].key, "p%_2");
        assert_eq!(db.kv_list("p%_", usize::MAX)?.len(), 2);
        assert!(!db.kv_delete("p%_0")?);
        assert_eq!(db.kv_purge_expired()?, 1);
        assert_eq!(db.kv_purge_expired()?, 0);
        db.kv_set("p%_3", text, None)?;
        assert!(db.kv_delete("p%_2")?);
        assert!(!db.kv_delete("p%_2")?);
        assert_eq!(db.doc_collections()?, ["α", "α:b"]);
        assert_eq!(db.doc_get("α:b", "c")?.unwrap().document["note"], text);
        assert!(db.doc_list("α", None, 0)?.is_empty());
        let docs = db.doc_list("α", Some(("a.0.n", &json!(3))), 1)?;
        assert_eq!(docs.len(), 1);
        assert_eq!(docs[0].id, "b:d");
        assert_eq!(docs[0].document, updated);
        assert_eq!(db.doc_list("α", Some(("other", &Json::Null)), 10)?, docs);
        assert!(db.doc_delete("α:b", "c")?);
        assert!(!db.doc_delete("α:b", "c")?);
        drop(db);

        let db = Database::open_existing(&path)?;
        assert_eq!(db.doc_collections()?, ["α"]);
        assert_eq!(db.doc_list("α", None, 10)?.len(), 3);
        assert_eq!(db.kv_list("", 10)?.len(), 2);
        let permanent = db.kv_get("p%_3")?.unwrap();
        assert_eq!(permanent.value, text);
        assert!(permanent.expires_at_ms.is_none());
        Ok(())
    }

    #[test]
    fn paged_stores_check_schemas_and_constraints_before_changes() -> Result<(), String> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("reserved.oxdb");
        let db = Database::create_paged(&path, 4 * 1024 * 1024)?;
        db.execute(
            "CREATE TABLE __oxigin_kv_v1(key TEXT PRIMARY KEY, value TEXT NOT NULL, expires_at_ms TEXT);
             CREATE TABLE __oxigin_documents_v1(doc_key TEXT PRIMARY KEY, collection TEXT NOT NULL,
                id TEXT NOT NULL, document TEXT);
             INSERT INTO __oxigin_kv_v1 VALUES ('k','old','0');
             INSERT INTO __oxigin_documents_v1 VALUES ('1:c:i','c','i',NULL)",
        )?;
        assert!(db.kv_get("k").is_err());
        assert!(db.kv_list("", 0).is_err());
        assert!(db.kv_delete("k").is_err());
        assert!(db.kv_set("k", "new", None).is_err());
        assert!(db.kv_purge_expired().is_err());
        assert!(db.doc_get("c", "i").is_err());
        assert!(db.doc_list("c", None, 1).is_err());
        assert!(db.doc_delete("c", "i").is_err());
        assert!(db.doc_collections().is_err());
        assert!(db.doc_put("c", "i", &json!({})).is_err());
        assert!(db.schema()?.tables.iter().all(|t| t.rows == 1));
        db.execute("DROP TABLE __oxigin_kv_v1")?;
        db.kv_set("a", "one", None)?;
        db.kv_set("b", "two", None)?;
        db.execute("CREATE UNIQUE INDEX only_one ON __oxigin_kv_v1(value)")?;
        assert!(db.kv_set("b", "one", None).is_err());
        assert_eq!(db.kv_get("b")?.unwrap().value, "two");
        Ok(())
    }

    #[test]
    fn misses_and_invalid_requests_leave_an_empty_store_untouched() {
        let db = Database::memory();
        assert!(db.kv_get("missing").unwrap().is_none());
        assert!(!db.kv_delete("missing").unwrap());
        assert_eq!(db.kv_purge_expired().unwrap(), 0);
        assert!(db.doc_get("c", "id").unwrap().is_none());
        assert!(!db.doc_delete("c", "id").unwrap());
        assert!(db.doc_collections().unwrap().is_empty());
        assert!(db.kv_set("", "v", None).is_err());
        assert!(db.kv_set("k", "v", Some(0)).is_err());
        assert!(db.kv_set("k", "v", Some(u64::MAX)).is_err());
        assert!(db.doc_put("", "id", &json!({})).is_err());
        assert!(db.doc_put("c", "", &json!({})).is_err());
        assert!(db.doc_put("c", "id", &json!([1])).is_err());
        assert!(db.doc_list("c", Some(("a..b", &Json::Null)), 10).is_err());
        let mut deep = Json::Null;
        for _ in 0..120 {
            deep = Json::Object([("next".into(), deep)].into_iter().collect());
        }
        assert!(db.doc_put("c", "id", &deep).is_err());
        assert!(db.schema().unwrap().tables.is_empty());
    }

    #[test]
    fn literal_prefixes_and_expiration_are_applied_before_limit() {
        let db = Database::memory();
        for key in ["p%_3", "pXX", "a", "p%_1", "p%_2", "p%_0"] {
            db.kv_set(key, key, None).unwrap();
        }
        let before = now_ms().unwrap();
        db.kv_set("p%_3", "renewed", Some(60)).unwrap();
        let deadline = db.kv_get("p%_3").unwrap().unwrap().expires_at_ms.unwrap();
        assert!((before + 60000..=now_ms().unwrap() + 60000).contains(&deadline));
        db.kv_set("p%_3", "permanent", None).unwrap();
        assert_eq!(db.kv_get("p%_3").unwrap().unwrap().expires_at_ms, None);
        // Set deterministic past timestamps instead of sleeping in a test.
        db.execute("UPDATE __oxigin_kv_v1 SET expires_at_ms=1 WHERE key < 'p%_2'")
            .unwrap();
        assert!(db.kv_get("p%_0").unwrap().is_none());
        assert!(db.kv_list("", 0).unwrap().is_empty());
        assert_eq!(db.kv_list("p%_", 1).unwrap()[0].key, "p%_2");
        assert_eq!(db.kv_list("p%_", 10).unwrap().len(), 2);
        assert!(!db.kv_delete("p%_0").unwrap());
        assert_eq!(db.kv_purge_expired().unwrap(), 2);
        assert_eq!(db.kv_purge_expired().unwrap(), 0);
        assert_eq!(db.schema().unwrap().tables[0].rows, 3);
        assert!(db.kv_delete("p%_2").unwrap());
        assert!(!db.kv_delete("p%_2").unwrap());
    }

    #[test]
    fn collection_keys_and_document_paths_are_unambiguous() {
        let db = Database::memory();
        db.doc_put("a:b", "c", &json!({"items":[{"x":3}]})).unwrap();
        db.doc_put("a", "b:c", &json!({"items":[{"x":"3"}]}))
            .unwrap();
        db.doc_put("a", "b:d", &json!({"items":[{"x":3}],"n":null}))
            .unwrap();
        db.doc_put("a", "b:e", &json!({"items":[{"x":3}]})).unwrap();
        assert_eq!(db.doc_collections().unwrap(), ["a", "a:b"]);
        let first = db.doc_list("a", Some(("items.0.x", &json!(3))), 1).unwrap();
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].id, "b:d");
        assert_eq!(
            db.doc_list("a", Some(("n", &Json::Null)), 10).unwrap(),
            first
        );
        assert_eq!(db.doc_list("a", None, 10).unwrap().len(), 3);
        assert_eq!(
            db.doc_get("a:b", "c").unwrap().unwrap().document["items"][0]["x"],
            json!(3)
        );
        db.doc_put("a", "b:c", &json!({"updated":true})).unwrap();
        assert_eq!(
            db.doc_get("a", "b:c").unwrap().unwrap().document,
            json!({"updated":true})
        );
        assert!(db.doc_delete("a:b", "c").unwrap());
        assert!(!db.doc_delete("a:b", "c").unwrap());
        assert_eq!(db.doc_collections().unwrap(), ["a"]);
    }

    #[test]
    fn user_data_is_bound_literally_across_replay_and_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("live.oxdb");
        let copy = dir.path().join("copy.oxdb");
        let text = "a'; DROP TABLE keep; -- %_\nΩ";
        let doc = json!({"name":text,"price":0.12345678901234567});
        let db = Database::open(&path).unwrap();
        db.execute("CREATE TABLE keep(id INT)").unwrap();
        db.kv_set(text, "first", None).unwrap();
        db.kv_set(text, text, Some(300)).unwrap();
        let key = db.kv_get(text).unwrap().unwrap();
        db.doc_put(text, text, &json!({})).unwrap();
        db.doc_put(text, text, &doc).unwrap();
        db.snapshot(&copy).unwrap();
        drop(db);
        for file in [path, copy] {
            let db = Database::open(file).unwrap();
            assert!(db.execute("SELECT id FROM keep").is_ok());
            assert_eq!(db.kv_get(text).unwrap().unwrap(), key);
            assert_eq!(db.doc_get(text, text).unwrap().unwrap().document, doc);
            assert_eq!(db.doc_list(text, None, 10).unwrap().len(), 1);
        }
    }

    #[test]
    fn incompatible_user_tables_and_failed_changes_are_preserved() {
        let db = Database::memory();
        db.execute(
            "
            CREATE TABLE __oxigin_kv_v1(key TEXT, value TEXT, expires_at_ms INTEGER);
            INSERT INTO __oxigin_kv_v1 VALUES ('k','old',0);
            CREATE TABLE __oxigin_documents_v1(doc_key TEXT PRIMARY KEY);
            INSERT INTO __oxigin_documents_v1 VALUES ('1:c:i');
        ",
        )
        .unwrap();
        assert!(db.kv_set("k", "new", None).is_err());
        assert!(db.kv_delete("k").is_err());
        assert!(db.kv_purge_expired().is_err());
        assert!(db.doc_put("c", "i", &json!({})).is_err());
        assert!(db.doc_delete("c", "i").is_err());
        assert_eq!(
            db.execute("SELECT value FROM __oxigin_kv_v1").unwrap().rows,
            vec![vec![Value::Text("old".into())]]
        );
        assert_eq!(
            db.execute("SELECT * FROM __oxigin_documents_v1")
                .unwrap()
                .rows
                .len(),
            1
        );
        let db = Database::memory();
        db.kv_set("a", "one", None).unwrap();
        db.kv_set("b", "two", None).unwrap();
        db.execute("CREATE UNIQUE INDEX only_one ON __oxigin_kv_v1(value)")
            .unwrap();
        assert!(db.kv_set("b", "one", None).is_err());
        assert_eq!(db.kv_get("b").unwrap().unwrap().value, "two");
    }

    #[test]
    fn concurrent_first_use_and_replacement_are_atomic() {
        check_concurrent_writes(Database::memory(), 10);
    }

    #[test]
    fn paged_first_use_and_replacement_are_atomic() -> Result<(), String> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("concurrent.oxdb");
        check_concurrent_writes(Database::create_paged(&path, 4 * 1024 * 1024)?, 2);
        let db = Database::open_existing(path)?;
        assert_eq!(db.kv_list("", 10)?.len(), 1);
        assert_eq!(db.doc_list("c", None, 10)?.len(), 1);
        Ok(())
    }

    fn check_concurrent_writes(db: Database, rounds: usize) {
        let gate = std::sync::Barrier::new(8);
        std::thread::scope(|s| {
            for worker in 0..8 {
                let (db, gate) = (&db, &gate);
                s.spawn(move || {
                    gate.wait();
                    for n in 0..rounds {
                        db.kv_set("shared", &worker.to_string(), None).unwrap();
                        assert!(db.kv_get("shared").unwrap().is_some());
                        db.doc_put("c", "shared", &json!({"worker":worker,"rev":n}))
                            .unwrap();
                        assert!(db.doc_get("c", "shared").unwrap().is_some());
                    }
                });
            }
        });
        assert_eq!(db.kv_list("", 10).unwrap().len(), 1);
        let docs = db.doc_list("c", None, 10).unwrap();
        assert_eq!(docs.len(), 1);
        assert_eq!(docs[0].document["rev"], rounds - 1);
    }
}
