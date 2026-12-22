//! Local machine API. Browser sessions and their login tokens never authorize API requests.
use super::{
    App, Database, Method, RELEASE, ROW_LIMIT, ROW_PROBE, Request, Response, State, StatusCode,
    matches_secret, one, secret, web_batch,
};
use axum::{Json, body::to_bytes, response::IntoResponse};
use oxigindb::{SqlBatch, Value};
use serde::Deserialize;
use serde_json::{Value as Data, json};
use std::sync::{Arc, Mutex};

const MAX_BYTES: usize = 1024 * 1024;
const MAX_KEYS: usize = 64;
const LOCKED: &str = "Key store unavailable.";

struct Key {
    id: String,
    token: String,
    grant: Grant,
    startup: bool,
}
#[derive(Clone)]
struct Grant {
    database: String,
    db: Arc<Database>,
    write: bool,
}
impl Grant {
    fn scope(&self) -> &'static str {
        if self.write { "write" } else { "read" }
    }
}

pub struct Summary {
    pub id: String,
    pub scope: &'static str,
    pub startup: bool,
}
#[derive(Default)]
pub struct Keys(Mutex<Vec<Key>>);

impl Keys {
    pub fn startup(&self, name: &str, db: &Arc<Database>) -> Result<(), String> {
        for (variable, write) in [("OXIGIN_API_KEY", false), ("OXIGIN_WRITE_KEY", true)] {
            if let Some(value) = std::env::var_os(variable) {
                let key = value
                    .into_string()
                    .map_err(|_| format!("Invalid {variable}."))?;
                self.register(name, db, write, key, true)?;
            }
        }
        Ok(())
    }

    fn register(
        &self,
        name: &str,
        db: &Arc<Database>,
        write: bool,
        token: String,
        startup: bool,
    ) -> Result<(), String> {
        if token.len() != 64 || !token.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err(
                "Each API key must be 64 hexadecimal characters. Use OxiginWeb --generate-key."
                    .into(),
            );
        }
        let mut keys = self.0.lock().map_err(|_| LOCKED)?;
        if keys.len() >= MAX_KEYS {
            return Err("Revoke an unused API key before creating another.".into());
        }
        if keys.iter().any(|k| matches_secret(&k.token, &token)) {
            return Err("Use different API keys for read and write access.".into());
        }
        let id = secret()?[..16].to_owned();
        keys.push(Key {
            id,
            token,
            grant: Grant {
                database: name.into(),
                db: db.clone(),
                write,
            },
            startup,
        });
        Ok(())
    }

    pub fn issue(&self, name: &str, db: &Arc<Database>, scope: &str) -> Result<String, String> {
        let write = match scope {
            "read" => false,
            "write" => true,
            _ => return Err("Choose read or write access.".into()),
        };
        let key = secret()?;
        self.register(name, db, write, key.clone(), false)?;
        Ok(key)
    }

    pub fn list(&self, db: &Arc<Database>) -> Result<Vec<Summary>, String> {
        Ok(self
            .0
            .lock()
            .map_err(|_| LOCKED)?
            .iter()
            .filter(|k| Arc::ptr_eq(&k.grant.db, db))
            .map(|k| Summary {
                id: k.id.clone(),
                scope: k.grant.scope(),
                startup: k.startup,
            })
            .collect())
    }

    pub fn revoke(&self, db: &Arc<Database>, id: &str) -> Result<(), String> {
        let mut keys = self.0.lock().map_err(|_| LOCKED)?;
        let index = keys
            .iter()
            .position(|k| k.id == id && Arc::ptr_eq(&k.grant.db, db))
            .ok_or("Key no longer available.")?;
        keys.remove(index);
        Ok(())
    }

    fn authorize(&self, header: &str) -> Option<Grant> {
        let (scheme, token) = header.split_once(' ')?;
        if !scheme.eq_ignore_ascii_case("Bearer") || token.len() != 64 {
            return None;
        }
        self.0
            .lock()
            .ok()?
            .iter()
            .find(|key| matches_secret(&key.token, token))
            .map(|k| k.grant.clone())
    }
}

pub fn error(status: StatusCode, message: &str) -> Response {
    let mut res = (status, Json(json!({"error":message}))).into_response();
    if status == StatusCode::UNAUTHORIZED {
        res.headers_mut().insert(
            "www-authenticate",
            super::HeaderValue::from_static("Bearer"),
        );
    }
    res
}

pub async fn handle(State(app): State<App>, req: Request) -> Response {
    let Some(grant) = one(req.headers(), "authorization").and_then(|h| app.keys.authorize(h))
    else {
        return error(StatusCode::UNAUTHORIZED, "A valid bearer key is required.");
    };
    if req.uri().query().is_some() {
        return error(StatusCode::BAD_REQUEST, "Send parameters in a JSON body.");
    }
    let Some(op) = req.uri().path().strip_prefix("/api/v1/").map(str::to_owned) else {
        return error(StatusCode::NOT_FOUND, "Unknown API operation.");
    };
    let method = match op.as_str() {
        "schema" | "status" | "vectors" | "optimization" => Method::GET,
        "query" | "snapshot" | "vectors/search" => Method::POST,
        "execute" | "vectors/upsert" | "vectors/delete" if grant.write => Method::POST,
        "execute" | "vectors/upsert" | "vectors/delete" => {
            return error(
                StatusCode::FORBIDDEN,
                "This operation requires a write key.",
            );
        }
        _ => return error(StatusCode::NOT_FOUND, "Unknown API operation."),
    };
    if req.method() != method {
        return error(StatusCode::METHOD_NOT_ALLOWED, "Wrong HTTP method.");
    }
    let bytes = match tokio::time::timeout(
        super::Duration::from_secs(10),
        to_bytes(req.into_body(), MAX_BYTES),
    )
    .await
    {
        Ok(Ok(b)) => b,
        Err(_) => return error(StatusCode::REQUEST_TIMEOUT, "Request body timed out."),
        Ok(Err(_)) => {
            return error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "Use a request of at most 1 MiB.",
            );
        }
    };
    if method == Method::GET && !bytes.is_empty() {
        return error(StatusCode::BAD_REQUEST, "GET does not take a body.");
    }
    let Ok(slot) = app.slots.clone().try_acquire_owned() else {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "All query workers are busy.",
        );
    };
    match tokio::task::spawn_blocking(move || {
        let _slot = slot;
        let Some(result) = run(&grant, &op, &bytes)? else {
            return Ok(None);
        };
        let encoded = serde_json::to_vec(&result).map_err(|_| "Cannot encode the response.")?;
        if encoded.len() > MAX_BYTES {
            return Err(
                "Response exceeds 1 MiB. Request fewer rows, columns or matches.".to_string(),
            );
        }
        Ok(Some(encoded))
    })
    .await
    {
        Ok(Ok(None)) => error(
            StatusCode::CONFLICT,
            "Writer busy. Nothing was committed. Retry later.",
        ),
        Ok(Ok(Some(bytes))) => ([("content-type", "application/json")], bytes).into_response(),
        Ok(Err(message)) => error(StatusCode::UNPROCESSABLE_ENTITY, &message),
        Err(_) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Database operation interrupted. Check changes before retrying.",
        ),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Query {
    sql: String,
    #[serde(default = "default_limit")]
    limit: usize,
}
fn default_limit() -> usize {
    100
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    queries: Vec<Query>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Execute {
    sql: String,
    #[serde(default)]
    nowait: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Upsert {
    collection: String,
    id: String,
    embedding: Vec<f32>,
    text: String,
    #[serde(default)]
    metadata: serde_json::Map<String, Data>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Search {
    collection: String,
    embedding: Vec<f32>,
    #[serde(default = "default_k")]
    k: usize,
}
fn default_k() -> usize {
    5
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Delete {
    collection: String,
    id: String,
}

fn parse<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, String> {
    serde_json::from_slice(bytes)
        .map_err(|_| "Invalid JSON or unexpected fields. Check the API schema.".into())
}

fn scalar(value: &Value) -> Data {
    match value {
        Value::Text(x) => json!(x),
        Value::Int(x) => json!(x),
        Value::Real(x) => json!(x.0),
        Value::Null => Data::Null,
        Value::Bool(x) => json!(x),
    }
}

fn batch(sql: &str) -> Result<(SqlBatch, bool), String> {
    if sql.len() > 128 * 1024 {
        return Err("SQL is limited to 128 KiB.".into());
    }
    web_batch(sql)
}

fn read_query(
    q: &Query,
    db: &Database,
    view: Option<&oxigindb::ReadSnapshot<'_>>,
) -> Result<Data, String> {
    if !(1..=ROW_LIMIT).contains(&q.limit) {
        return Err("Use a row limit between 1 and 1000.".into());
    }
    let (sql, tightened) = batch(&q.sql)?;
    if !sql.is_read_only() {
        return Err("Only read-only SQL is allowed on /query and /snapshot.".into());
    }
    let result = match view {
        Some(v) => v.execute_batch(&sql)?,
        None => sql.execute(db)?,
    };
    let total = result.rows.len();
    let rows = result
        .rows
        .iter()
        .take(q.limit)
        .map(|row| row.iter().map(scalar).collect::<Vec<_>>())
        .collect::<Vec<_>>();
    Ok(json!({
        "columns": result.columns, "rows": rows, "total": total,
        "total_capped": tightened && total == ROW_PROBE,
        "truncated": total > q.limit, "plan": result.plan
    }))
}

// None is reserved for a writer slot that was never acquired. An error
// during or after commit must never be reported as safe to retry.
fn run(grant: &Grant, op: &str, bytes: &[u8]) -> Result<Option<Data>, String> {
    let db = &grant.db;
    Ok(Some(match op {
        "status" => json!({"database":grant.database,"scope":grant.scope(),"release":RELEASE}),
        "schema" => {
            let schema = db.schema()?;
            let tables=schema.tables.iter().map(|t|{
                let columns=t.columns.iter().map(|c|json!({"name":c.name,"type":c.ty.to_string(),"primary":c.primary,"nullable":c.nullable})).collect::<Vec<_>>();
                let indexes=t.indexes.iter().map(|(name,col,unique)|json!({"name":name,"column":col,"unique":unique})).collect::<Vec<_>>();
                json!({"name":t.name,"rows":t.rows,"columns":columns,"indexes":indexes})
            }).collect::<Vec<_>>();
            json!({"tables":tables,"bytes":schema.bytes})
        }
        "optimization" => json!({"indexes":db.optimization_stats()?}),
        "vectors" => json!({"collections":db.vector_collections()?}),
        "query" => read_query(&parse(bytes)?, db, None)?,
        "snapshot" => {
            let q: Snapshot = parse(bytes)?;
            if !(1..=16).contains(&q.queries.len())
                || q.queries.iter().map(|x| x.sql.len()).sum::<usize>() > 128 * 1024
            {
                return Err("Use 1 to 16 queries and at most 128 KiB of SQL in total.".into());
            }
            let view = db.read_snapshot()?;
            let mut rows = Vec::with_capacity(q.queries.len());
            let mut used = 0;
            for query in &q.queries {
                let result = read_query(query, db, Some(&view))?;
                used += serde_json::to_vec(&result)
                    .map_err(|_| "Cannot encode a query response.")?
                    .len();
                if used > MAX_BYTES {
                    return Err("Snapshot response exceeds 1 MiB. Request fewer results.".into());
                }
                rows.push(result);
            }
            Data::Object(serde_json::Map::from_iter([(
                "results".into(),
                Data::Array(rows),
            )]))
        }
        "execute" if grant.write => {
            let q: Execute = parse(bytes)?;
            let (sql, _) = batch(&q.sql)?;
            if sql.is_read_only() {
                return Err("Use /query for read-only SQL.".into());
            }
            let result = if q.nowait {
                let Some(result) = db.stage_batch(&sql)?.try_commit()? else {
                    return Ok(None);
                };
                result
            } else {
                sql.execute(db)?
            };
            json!({"affected":result.affected,"plan":result.plan})
        }
        "vectors/search" => {
            let q: Search = parse(bytes)?;
            json!({"hits":db.vector_search(&q.collection,&q.embedding,q.k)?})
        }
        "vectors/upsert" if grant.write => {
            let q: Upsert = parse(bytes)?;
            db.vector_upsert(
                &q.collection,
                &q.id,
                &q.embedding,
                &q.text,
                &Data::Object(q.metadata),
            )?;
            json!({"stored":true})
        }
        "vectors/delete" if grant.write => {
            let q: Delete = parse(bytes)?;
            json!({"deleted":db.vector_delete(&q.collection,&q.id)?})
        }
        _ => return Err("Access denied.".into()),
    }))
}
