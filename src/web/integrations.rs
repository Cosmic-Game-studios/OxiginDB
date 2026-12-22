use super::view::{form, h, hidden, icon};
use super::{Database, Fields, Workspace, field};
use crate::api::Summary;
use oxigindb::vector::VectorHit;
use std::fmt::Write as _;

#[derive(Default)]
pub(super) struct Tools {
    origin: String,
    pub(super) reveal: Option<String>,
    keys: Vec<Summary>,
    trash: Vec<String>,
    collection: String,
    embedding: String,
    k: usize,
    hits: Option<Vec<VectorHit>>,
    draft: Fields,
}
impl Workspace {
    pub fn managed(&mut self, action: &str, result: Result<Option<String>, String>) {
        self.page = if action.starts_with("api_") {
            "agents"
        } else {
            "databases"
        }
        .into();
        self.issue = None;
        self.note = None;
        self.tools.reveal = None;
        match result {
            Err(e) => self.report_error(e),
            Ok(Some(key)) => self.tools.reveal = Some(key),
            Ok(None) => {
                self.note = Some(
                    match action {
                        "api_revoke" => "Key revoked for this server session.",
                        "database_restore" => "Database restored.",
                        _ => "Database moved to Trash. You can restore it below.",
                    }
                    .into(),
                )
            }
        }
    }

    pub fn access(
        &mut self,
        origin: &str,
        keys: Result<Vec<Summary>, String>,
        trash: Result<Vec<String>, String>,
    ) {
        self.tools.origin = origin.into();
        self.tools.keys.clear();
        self.tools.trash.clear();
        match keys {
            Ok(list) => self.tools.keys = list,
            Err(e) => self.report_error(e),
        }
        match trash {
            Ok(names) => self.tools.trash = names,
            Err(e) => self.report_error(e),
        }
    }
}

pub(super) fn action(
    ws: &mut Workspace,
    db: &Database,
    admin: bool,
    f: &Fields,
) -> Result<(), String> {
    let state = &mut ws.tools;
    ws.page = "vectors".into();
    let collection = field(f, "collection").trim();
    let id = field(f, "id").trim();
    if f.values().map(String::len).sum::<usize>() > 1024 * 1024 {
        return Err("Use a smaller chunk or embedding (1 MiB maximum).".into());
    }
    let embedding = || {
        serde_json::from_str::<Vec<f32>>(field(f, "embedding"))
            .map_err(|_| "Enter the embedding as a JSON array of numbers.".to_string())
    };
    match field(f, "action") {
        "vector_search" => {
            state.collection = collection.into();
            state.embedding = field(f, "embedding").into();
            state.hits = None;
            state.k = field(f, "k")
                .parse()
                .map_err(|_| "Enter a result count between 1 and 100.")?;
            let hits = db.vector_search(collection, &embedding()?, state.k)?;
            if hits
                .iter()
                .map(|h| h.text.len() + h.id.len() + h.metadata.to_string().len())
                .sum::<usize>()
                > 2 * 1024 * 1024
            {
                return Err("Matches exceed 2 MiB. Lower the result count.".into());
            }
            state.hits = Some(hits);
        }
        "vector_upsert" if admin => {
            state.draft = f
                .iter()
                .filter(|(k, _)| {
                    matches!(
                        k.as_str(),
                        "id" | "collection" | "embedding" | "text" | "metadata"
                    )
                })
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            let meta = match field(f, "metadata").trim() {
                "" => serde_json::json!({}),
                value => {
                    serde_json::from_str(value).map_err(|_| "Enter metadata as a JSON object.")?
                }
            };
            db.vector_upsert(collection, id, &embedding()?, field(f, "text"), &meta)?;
            state.collection = collection.into();
            state.draft.clear();
            state.hits = None;
            ws.note = Some(format!(
                "Saved {id} in {collection}. Run a search to check the match."
            ));
        }
        "vector_delete" if admin => {
            if id != field(f, "confirm") {
                return Err("Type the exact chunk ID to delete it.".into());
            }
            if !db.vector_delete(collection, id)? {
                return Err("This chunk no longer exists.".into());
            }
            state.hits = None;
            ws.note = Some("Chunk deleted. Run a new search to refresh matches.".into());
        }
        _ => return Err("This action requires an Admin session.".into()),
    }
    Ok(())
}

pub(super) fn render(ws: &Workspace, db: &Database, admin: bool, token: &str) -> String {
    let content = match ws.page.as_str() {
        "vectors" => vectors(ws, db, admin, token),
        "databases" => Ok(databases(ws, db, admin, token)),
        _ => agents(ws, db, admin, token),
    }
    .unwrap_or_else(|e| format!(r#"<p class="error">{}</p>"#, h(&e)));
    format!(r#"<div class="ix">{content}</div>"#)
}

fn agents(ws: &Workspace, db: &Database, admin: bool, token: &str) -> Result<String, String> {
    let state = &ws.tools;
    let mut keys = String::new();
    if admin {
        if let Some(key) = &state.reveal {
            let _ = write!(
                keys,
                r#"<div class="ix-reveal" role="status"><strong>Copy this key now</strong><p>It appears only once. Store it in a secret manager.</p><code data-new-key>{}</code></div>"#,
                h(key)
            );
        }
        let _ = write!(
            keys,
            r#"<div class="ix-title">{}<h2>API keys</h2><span class="ix-pill">{}</span></div>
        <p>Each key connects only to <b>{}</b>. Anyone with a write key can change data and drop tables.</p>
        {}<div class="ix-inline"><select name="scope" aria-label="Key permissions"><option value="read">Read only</option><option value="write">Read and write</option></select><button class="btn primary">{} Create key</button></div></form>"#,
            icon("agents"),
            state.keys.len(),
            h(&ws.db_name),
            form(token, "api_issue"),
            icon("plus")
        );
        for key in state.keys.iter().rev() {
            let _ = write!(
                keys,
                r#"<div class="ix-item"><div><b>{}</b><small>ID {} · {}</small></div>{}{}<button class="btn ix-danger">Revoke</button></form></div>"#,
                if key.scope == "write" {
                    "Read and write"
                } else {
                    "Read only"
                },
                h(&key.id),
                if key.startup {
                    "Environment"
                } else {
                    "Session"
                },
                form(token, "api_revoke"),
                hidden("key_id", &key.id)
            );
        }
        keys.push_str("<p>Session keys expire when the server stops. Remove environment keys from the launch configuration to keep them revoked after a restart.</p>");
    } else {
        keys.push_str("<h2>API keys</h2><p>Sign in as Admin to create or revoke credentials.</p>");
    }
    let mut info = String::new();
    if admin {
        let _ = write!(
            info,
            r#"<section class="panel"><div class="ix-title">{}<h2>Connect an agent</h2></div>
        <p>Start <code>OxiginMCP</code> as a stdio server in your coding agent. Pass the key in its environment.</p>
        <pre>OXIGIN_API_KEY=&lt;your key&gt;
OXIGIN_API_PORT={}</pre>
        <p>Tools start in read-only mode. To allow changes, use a write key and set <code>OXIGIN_MCP_WRITE=1</code>.</p>
        <details open><summary>REST API</summary><pre>GET {}/api/v1/status
Authorization: Bearer &lt;your key&gt;</pre><p>See API.md and docs/openapi.json for the full contract.</p></details></section>"#,
            icon("agents"),
            state
                .origin
                .rsplit_once(':')
                .and_then(|(_, p)| p.parse::<u16>().ok())
                .unwrap_or(80),
            h(&state.origin)
        );
    }
    let indexing = indexing_panel(db)?;
    Ok(format!(
        r#"<div class="ix-grid"><div class="ix-stack"><section class="panel">{keys}</section>
        {indexing}</div>
        <div class="ix-stack">{info}<section class="panel"><div class="ix-title">{}<h2>MySQL Bridge</h2></div>
        <p>Set <code>OXIGIN_MYSQL_URL</code> in a private terminal and run <code>OxiginBridge</code> for a read-only inventory. Use <code>--help</code> for single-table maintenance.</p>
        <p>Maintenance can lock or rebuild tables. Test on a copy first and review MYSQL.md.</p></section></div></div>"#,
        icon("database")
    ))
}

fn indexing_panel(db: &Database) -> Result<String, String> {
    if db.is_paged() {
        return Ok(format!(
            r#"<section class="panel"><div class="ix-title">{}<h2>Disk indexes</h2><span class="ix-pill">Paged</span></div>
            <p>OxiginDB indexes primary keys automatically. Use <code>CREATE INDEX</code> to store a secondary index for a frequently filtered column.</p></section>"#,
            icon("analytics")
        ));
    }
    let indexes = db.optimization_stats()?;
    let mut rows = String::new();
    for index in &indexes {
        let _ = write!(
            rows,
            r#"<div class="ix-item"><code>{}.{}</code><span>{} rows · {} lookups</span></div>"#,
            h(&index.table),
            h(&index.column),
            index.rows,
            index.hits
        );
    }
    if rows.is_empty() {
        rows.push_str("<p>No adaptive indexes yet. Repeat a selective equality filter on a table with at least 1,024 rows to train the optimizer.</p>")
    }
    Ok(format!(
        r#"<section class="panel"><div class="ix-title">{}<h2>Automatic indexing</h2><span class="ix-pill">On</span></div>
        <p>Frequently used filters can get a temporary index. Writes clear it automatically.</p>{rows}</section>"#,
        icon("analytics")
    ))
}

fn databases(ws: &Workspace, db: &Database, admin: bool, token: &str) -> String {
    let mut live = String::new();
    let mut trash = String::new();
    for (i, name) in ws.db_names.iter().enumerate() {
        let active = *name == ws.db_name;
        let _ = write!(
            live,
            r#"<div class="ix-item"><div><b>{} {}</b><small>{}</small>"#,
            icon("database"),
            h(name),
            if i == 0 {
                "Startup database"
            } else {
                "Managed database"
            }
        );
        if active {
            let _ = write!(
                live,
                r#"<small>{}</small></div><span class="ix-pill">Connected</span>"#,
                crate::catalog::storage_label(db)
            );
        } else {
            live.push_str("</div>");
        }
        if !active && admin {
            let _ = write!(
                live,
                r#"{}{}<button class="btn">Open</button></form>"#,
                form(token, "database_open"),
                hidden("database", name)
            );
            if i > 0 {
                let _ = write!(
                    live,
                    r#"<button class="btn ix-danger" popovertarget="trash-{i}">Delete</button>
                <div popover class="db-modal" id="trash-{i}"><h2>Move {} to Trash?</h2><p>The database stays on disk until you remove it manually. Restore it from Databases.</p>
                {}{}<label>Type <strong>{}</strong> to confirm<input name="confirm" required autocomplete="off"></label>
                <div class="ix-inline"><button type="button" class="btn" popovertarget="trash-{i}">Cancel</button><button class="btn ix-danger">Move to Trash</button></div></form></div>"#,
                    h(name),
                    form(token, "database_trash"),
                    hidden("database", name),
                    h(name)
                );
            }
        }
        live.push_str("</div>");
    }
    for name in &ws.tools.trash {
        let _ = write!(
            trash,
            r#"<div class="ix-item"><b>{}</b>{}{}<button class="btn">Restore</button></form></div>"#,
            h(name),
            form(token, "database_restore"),
            hidden("database", name)
        );
    }
    if !admin {
        return format!(
            r#"<section class="panel"><h2>Current database</h2>{live}<p>Only administrators can manage databases.</p></section>"#
        );
    }
    if trash.is_empty() {
        trash.push_str("<p>Trash is empty.</p>")
    }
    format!(
        r#"<div class="ix-grid"><section class="panel"><div class="ix-title"><h2>Local databases</h2><button class="btn primary" popovertarget="db-new">{} New database</button></div><p>Opening a database closes your current SQL tabs. Copy any unsaved SQL first.</p>{live}</section>
    <section class="panel"><h2>Trash</h2><p>To delete a managed database, revoke its keys and switch all sessions to another database. The startup database is protected.</p>{trash}</section></div>"#,
        icon("plus")
    )
}

fn vectors(ws: &Workspace, db: &Database, admin: bool, token: &str) -> Result<String, String> {
    let state = &ws.tools;
    let collections = db.vector_collections()?;
    let name = if state.collection.is_empty() {
        collections.first().map_or("knowledge", |c| &c.name)
    } else {
        &state.collection
    };
    let mut options = String::new();
    let mut list = String::new();
    for c in &collections {
        let _ = write!(options, r#"<option value="{}">"#, h(&c.name));
        let _ = write!(
            list,
            r#"<div class="ix-item"><b>{}</b><span>{} dimensions · {} chunks</span></div>"#,
            h(&c.name),
            c.dimensions,
            c.count
        );
    }
    if list.is_empty() {
        list.push_str(
            "<p>Your first saved chunk creates a collection and fixes its dimensions.</p>",
        )
    }
    let mut matches = String::new();
    if let Some(hits) = &state.hits {
        let _ = write!(
            matches,
            r#"<div class="ix-title"><h2>Closest matches</h2><span class="ix-pill">{}</span></div><p>Ranked by cosine similarity, from −1 to 1.</p>"#,
            hits.len()
        );
        if hits.is_empty() {
            matches.push_str("<p>No chunks found. Check the collection name or save a chunk.</p>")
        }
        for (i, hit) in hits.iter().enumerate() {
            let _ = write!(
                matches,
                r#"<article><div class="ix-hit"><b>{}. {}</b><meter min="-1" max="1" value="{}" aria-label="Cosine similarity"></meter><code>{:.4}</code></div><div class="ix-copy">{}</div><pre>{}</pre>"#,
                i + 1,
                h(&hit.id),
                hit.score,
                hit.score,
                h(&hit.text),
                h(&hit.metadata.to_string())
            );
            if admin {
                let _ = write!(
                    matches,
                    r#"<details><summary>Delete chunk</summary>{}{}{}<label>Type the chunk ID to confirm<input name="confirm" required autocomplete="off"></label><button class="btn ix-danger">Delete permanently</button></form></details>"#,
                    form(token, "vector_delete"),
                    hidden("id", &hit.id),
                    hidden("collection", name)
                );
            }
            matches.push_str("</article>");
        }
    } else {
        matches.push_str(r#"<div class="ix-title"><h2>Retrieval guide</h2></div>
        <p>Use the same embedding model for your text and your query. OxiginDB returns the closest passages with their source metadata.</p>
        <div class="ix-flow"><span>Embedding</span>→<span>Search</span>→<span>Sources</span></div>
        <details open><summary>Try a three-dimensional example</summary><p>Save a short text with ID <code>intro</code> in a new collection using <code>[1, 0, 0]</code>. Search with <code>[0.9, 0.1, 0]</code> to see a close match.</p></details>"#);
    }
    let mut add = String::new();
    if admin {
        let draft = |k| h(field(&state.draft, k));
        let _ = write!(
            add,
            r#"<section class="panel"><div class="ix-title">{}<h2>Save a chunk</h2></div>
            <p>Saving an existing ID replaces that chunk.</p>
            {}<div class="ix-fields"><label>Collection<input name="collection" list="ix-list" required value="{}"></label>
            <label>Chunk ID<input name="id" placeholder="intro" required value="{}"></label></div>
            <label>Text<textarea name="text" rows="2" required placeholder="Passage to return to the agent">{}</textarea></label>
            <label>Embedding<textarea name="embedding" rows="2" spellcheck="false" required placeholder="[1, 0, 0]">{}</textarea></label>
            <label>Metadata (JSON)<textarea name="metadata" rows="2" spellcheck="false" placeholder='{{"source":"manual.pdf","page":2}}'>{}</textarea></label>
            <button class="btn">{} Save chunk</button></form></section>"#,
            icon("plus"),
            form(token, "vector_upsert"),
            if state.draft.is_empty() {
                h(name)
            } else {
                draft("collection")
            },
            draft("id"),
            draft("text"),
            draft("embedding"),
            draft("metadata"),
            icon("check")
        );
    }
    Ok(format!(
        r#"<datalist id="ix-list">{options}</datalist><div class="ix-grid"><div class="ix-stack">
    <section class="panel"><div class="ix-title">{}<h2>Search by vector</h2></div><p>Paste a numeric embedding from your model.</p>
    {}<div class="ix-fields ix-query"><label>Collection<input name="collection" list="ix-list" required value="{}"></label><label>Top K<input name="k" type="number" min="1" max="100" required value="{}"></label></div>
    <label>Query embedding<textarea rows="3" name="embedding" required spellcheck="false" placeholder="[0.9, 0.1, 0]">{}</textarea></label>
    <button class="btn primary">{} Find matches</button></form></section>{add}</div>
    <div class="ix-stack"><section class="panel">{matches}</section><section class="panel"><h2>Collections</h2>{list}</section></div></div>"#,
        icon("vectors"),
        form(token, "vector_search"),
        h(name),
        if state.k == 0 { 5 } else { state.k },
        h(&state.embedding),
        icon("search")
    ))
}
