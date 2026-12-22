//! Static API routes and matching MCP tool contracts. No URL, method or
//! authorization header can be supplied by a tool call.
use oxigindb::SqlBatch;
use serde_json::{Value, json};

pub struct Tool {
    pub name: &'static str,
    pub path: &'static str,
    pub write: bool,
    description: &'static str,
    required: &'static [&'static str],
    optional: &'static [&'static str],
}

pub const STATUS: Tool = Tool {
    name: "oxigindb_status",
    path: "status",
    write: false,
    description: "Identify the active database, API release and key scope before working with data.",
    required: &[],
    optional: &[],
};

const TOOLS: &[Tool] = &[
    STATUS,
    Tool {
        name: "oxigindb_schema",
        path: "schema",
        write: false,
        description: "Inspect tables, columns, data types and indexes before writing SQL.",
        required: &[],
        optional: &[],
    },
    Tool {
        name: "oxigindb_query",
        path: "query",
        write: false,
        description: "Run read-only OxiginDB SQL. Use SELECT, EXPLAIN SELECT, SHOW TABLES or DESCRIBE. Use ORDER BY with LIMIT and OFFSET for stable pages.",
        required: &["sql"],
        optional: &["limit"],
    },
    Tool {
        name: "oxigindb_list_vectors",
        path: "vectors",
        write: false,
        description: "List vector collections. Check the target collection and dimensions before searching.",
        required: &[],
        optional: &[],
    },
    Tool {
        name: "oxigindb_search_vectors",
        path: "vectors/search",
        write: false,
        description: "Find the closest stored vectors to a numeric embedding from the same model. Returns ranked matches.",
        required: &["collection", "embedding"],
        optional: &["k"],
    },
    Tool {
        name: "oxigindb_optimization",
        path: "optimization",
        write: false,
        description: "Inspect active adaptive indexes by table, column, row count and hits.",
        required: &[],
        optional: &[],
    },
    Tool {
        name: "oxigindb_execute",
        path: "execute",
        write: true,
        description: "Commit SQL changes to the current database. Can overwrite data or drop tables. Confirm the exact SQL with the user first.",
        required: &["sql"],
        optional: &[],
    },
    Tool {
        name: "oxigindb_upsert_vector",
        path: "vectors/upsert",
        write: true,
        description: "Insert or replace a vector, its text and metadata at a collection and ID. Confirm replacements first.",
        required: &["collection", "id", "embedding", "text"],
        optional: &["metadata"],
    },
    Tool {
        name: "oxigindb_delete_vector",
        path: "vectors/delete",
        write: true,
        description: "Delete one stored vector by collection and ID. Confirm the target first.",
        required: &["collection", "id"],
        optional: &[],
    },
];

pub fn available(write: bool) -> impl Iterator<Item = &'static Tool> {
    TOOLS.iter().filter(move |tool| write || !tool.write)
}

fn field_schema(key: &str) -> Value {
    match key {
        "sql" => {
            json!({"type":"string","minLength":1,"description":"SQL for the active database, up to 128 KiB. No shell commands."})
        }
        "limit" => {
            json!({"type":"integer","minimum":1,"maximum":1000,"description":"Maximum number of result rows to return. Start with 20."})
        }
        "collection" => {
            json!({"type":"string","minLength":1,"description":"Vector collection name, for example project_notes."})
        }
        "id" => {
            json!({"type":"string","minLength":1,"description":"Stable record ID within the collection."})
        }
        "embedding" => {
            json!({"type":"array","minItems":1,"maxItems":4096,"items":{"type":"number"},"description":"Finite, nonzero vector for cosine similarity. Supply the embedding directly."})
        }
        "text" => {
            json!({"type":"string","description":"Original text represented by this embedding."})
        }
        "metadata" => {
            json!({"type":"object","description":"Optional attributes such as a file name or section number."})
        }
        "k" => {
            json!({"type":"integer","minimum":1,"maximum":100,"description":"Maximum number of nearest matches."})
        }
        _ => unreachable!("Tool field not defined"),
    }
}

impl Tool {
    fn output_schema(&self) -> Value {
        let text = json!({"type":"string"});
        let integer = json!({"type":"integer"});
        let boolean = json!({"type":"boolean"});
        let objects =
            |fields: Value| json!({"type":"array","items":{"type":"object","properties":fields}});
        let fields = match self.path {
            "status" => {
                json!({"database":text,"scope":{"type":"string","enum":["read","write"]},"release":text})
            }
            "schema" => json!({"bytes":integer,"tables":objects(json!({
                "name":text,"rows":integer,
                "columns":objects(json!({"name":text,"type":text,"nullable":boolean,"primary":boolean})),
                "indexes":objects(json!({"name":text,"column":text,"unique":boolean}))
            }))}),
            "optimization" => {
                json!({"indexes":objects(json!({"table":text,"column":text,"rows":integer,"hits":integer}))})
            }
            "query" => {
                json!({"columns":{"type":"array","items":text},"rows":{"type":"array","items":{"type":"array"}},"total":integer,"total_capped":boolean,"truncated":boolean,"plan":text})
            }
            "vectors" => {
                json!({"collections":objects(json!({"name":text,"dimensions":integer,"count":integer}))})
            }
            "vectors/search" => {
                json!({"hits":objects(json!({"id":text,"text":text,"metadata":{"type":"object"},"score":{"type":"number"}}))})
            }
            "vectors/upsert" => json!({"stored":boolean}),
            "vectors/delete" => json!({"deleted":boolean}),
            "execute" => json!({"affected":integer,"plan":text}),
            _ => unreachable!("Unknown API endpoint"),
        };
        let required: Vec<_> = fields.as_object().unwrap().keys().collect();
        json!({"type":"object","properties":fields,"required":required})
    }

    pub fn is_get(&self) -> bool {
        self.required.is_empty() && self.optional.is_empty()
    }

    pub fn spec(&self, modern: bool) -> Value {
        let mut properties = json!({});
        for &name in self.required.iter().chain(self.optional) {
            properties[name] = field_schema(name);
        }
        let mut spec = json!({
            "name":self.name,
            "description":self.description,
            "inputSchema":{"type":"object","properties":properties,"required":self.required,"additionalProperties":false},
            "annotations":{
                "readOnlyHint":!self.write, "destructiveHint":self.write,
                "idempotentHint":self.path!="execute", "openWorldHint":false
            }
        });
        if modern {
            spec["outputSchema"] = self.output_schema();
        }
        spec
    }

    pub fn validate(&self, args: &Value) -> Result<(), String> {
        let values = args
            .as_object()
            .ok_or("Tool arguments must be a JSON object.")?;
        for &key in self.required {
            if !values.contains_key(key) {
                return Err(format!("Missing required field '{key}'."));
            }
        }
        for (key, value) in values {
            let key = key.as_str();
            if !self.required.contains(&key) && !self.optional.contains(&key) {
                return Err(
                    "Unexpected field. Use the fields listed in the tool's input schema.".into(),
                );
            }
            match key {
                "sql" => {
                    let sql = value.as_str().ok_or("SQL must be a string.")?;
                    if sql.len() > 128 * 1024 {
                        return Err("SQL exceeds 128 KiB. Split it into smaller requests.".into());
                    }
                    let batch = SqlBatch::parse(sql)?;
                    if !self.write && !batch.is_read_only() {
                        return Err("This tool accepts read-only SQL. Remove all writes and transaction commands.".into());
                    }
                }
                "limit" if !value.as_u64().is_some_and(|n| (1..=1000).contains(&n)) => {
                    return Err("limit must be an integer from 1 to 1000.".into());
                }
                "k" if !value.as_u64().is_some_and(|n| (1..=100).contains(&n)) => {
                    return Err("k must be an integer from 1 to 100.".into());
                }
                "collection" | "id" if !value.as_str().is_some_and(|s| !s.trim().is_empty()) => {
                    return Err(format!("'{key}' must be a nonempty string."));
                }
                "text" if !value.is_string() => return Err("text must be a string.".into()),
                "metadata" if !value.is_object() => {
                    return Err("metadata must be a JSON object.".into());
                }
                "embedding" => {
                    let items = value
                        .as_array()
                        .ok_or("embedding must be a numeric array.")?;
                    if !(1..=4096).contains(&items.len()) {
                        return Err("Embeddings require 1 to 4096 dimensions.".into());
                    }
                    if !items.iter().all(|n| n.as_f64().is_some_and(f64::is_finite))
                        || !items.iter().any(|n| n.as_f64() != Some(0.))
                    {
                        return Err(
                            "Supply a finite, nonzero embedding from the collection's model."
                                .into(),
                        );
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
}
