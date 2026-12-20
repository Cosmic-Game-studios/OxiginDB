//! Server-rendered document and key browsers. All state changes use the
//! workspace's POST handlers. Native details elements keep local edits local.
use super::Workspace;
use oxigindb::{
    Database,
    multimodel::{Document, KvEntry},
};
use std::{
    fmt::Write as _,
    time::{SystemTime, UNIX_EPOCH},
};

const LIMIT: usize = 100;

fn h(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(c),
        }
    }
    out
}

fn icon(name: &str) -> String {
    let shape = match name {
        "add" => "M12 5v14M5 12h14",
        "clock" => "M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0M12 7v5l3 2",
        "delete" => "M3 6h18M9 6V3h6v3M5 6l1 15h12l1-15M10 10v7m4-7v7",
        "edit" => "M14 5l5 5M4 20l5-1L21 7l-4-4L5 15z",
        "search" => "M17 10a7 7 0 1 1-14 0 7 7 0 0 1 14 0M15 15l6 6",
        "filter" => "M3 5h18M6 12h12M9 19h6",
        "key" => "M14 14a6 6 0 1 0-4-4l-7 7v4h4v-3h3v-1zM16 8h.1",
        "down" => "M6 9l6 6 6-6",
        "save" => "M4 12l5 5L20 6",
        "infinity" => {
            "M12 12C9 7 8 7 6 7a5 5 0 0 0 0 10c2 0 3 0 6-5s4-5 6-5a5 5 0 0 1 0 10c-2 0-3 0-6-5"
        }
        _ => {
            "M9 3H7a2 2 0 0 0-2 2v4l-2 3 2 3v4a2 2 0 0 0 2 2h2M15 3h2a2 2 0 0 1 2 2v4l2 3-2 3v4a2 2 0 0 1-2 2h-2"
        }
    };
    format!(
        r#"<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="{shape}"/></svg>"#
    )
}

fn fields(action: &str, csrf: &str) -> String {
    format!(
        r#"<input type="hidden" name="action" value="{action}"><input type="hidden" name="csrf" value="{}">"#,
        h(csrf)
    )
}

fn command(action: &str, csrf: &str, button: &str) -> String {
    format!(
        r#"<form method="post" action="/">{fields}{button}</form>"#,
        fields = fields(action, csrf)
    )
}

fn scoped_fields(action: &str, csrf: &str, collection: &str) -> String {
    format!(
        r#"{}<input type="hidden" name="scope" value="{}">"#,
        fields(action, csrf),
        h(collection)
    )
}

fn remove(collection: Option<&str>, id: &str, csrf: &str) -> String {
    let (hidden, field, label) = if let Some(name) = collection {
        (scoped_fields("delete_doc", csrf, name), "id", "document")
    } else {
        (fields("delete_key", csrf), "key", "key")
    };
    format!(
        r#"<details class="st-remove"><summary>{} Delete</summary><form method="post" action="/">{}
        <input type="hidden" name="{field}" value="{}">
        <span>Delete this {label}?</span><button class="btn">Confirm delete</button></form></details>"#,
        icon("delete"),
        hidden,
        h(id)
    )
}

fn empty(heading: &str, description: &str) -> String {
    format!(
        r#"<div class="st-empty"><strong>{}</strong><span>{}</span></div>"#,
        h(heading),
        h(description)
    )
}

fn count(n: usize) -> String {
    if n > LIMIT {
        format!("{LIMIT}+")
    } else {
        n.to_string()
    }
}

pub fn render(ws: &Workspace, db: &Database, admin: bool, csrf: &str) -> String {
    let page = if ws.page == "keys" {
        keys(ws, db, admin, csrf)
    } else {
        documents(ws, db, admin, csrf)
    };
    let content=page.unwrap_or_else(|e|format!(r#"<section class="panel st-error" role="alert"><strong>Unable to load records</strong><p>{}</p></section>"#,h(&e)));
    format!(r#"<div class="store">{content}</div>"#)
}

fn keys(ws: &Workspace, db: &Database, admin: bool, csrf: &str) -> Result<String, String> {
    let entries = db.kv_list(&ws.prefix, LIMIT + 1)?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64;
    let mut html = format!(
        r#"
        <section class="panel st-toolbar">
            <form method="post" action="/" class="st-find">{}
                <label class="st-search">{}<input name="prefix" aria-label="Key prefix" value="{}" placeholder="Search by key prefix" autocomplete="off"></label>
                <button class="btn">Search</button>
            </form>"#,
        fields("list_keys", csrf),
        icon("search"),
        h(&ws.prefix)
    );
    if !ws.prefix.is_empty() {
        html.push_str(&command(
            "list_keys",
            csrf,
            r#"<button class="btn">Clear</button>"#,
        ));
    }
    if admin {
        let purge = format!(
            r#"<button class="btn">{} Purge expired</button>"#,
            icon("clock")
        );
        let _ = write!(
            html,
            r#"<div class="st-push">{}</div>"#,
            command("purge", csrf, &purge)
        );
    }
    let class = if admin { "st-split st-keys" } else { "" };
    let _ = write!(
        html,
        r#"</section><div class="{class}"><section class="panel st-results">
        <div class="st-head"><h2>Live keys</h2><span class="st-count">{}</span><span class="st-push st-sub">Sorted by key</span></div>"#,
        count(entries.len())
    );
    if entries.is_empty() {
        html.push_str(&if !ws.prefix.is_empty() {
            empty(
                "No matching keys",
                "Clear the prefix or search for a different one.",
            )
        } else if admin {
            empty("No live keys", "Save a key and value to start this list.")
        } else {
            empty("No live keys", "Ask an admin to add a key.")
        });
    } else {
        html.push_str(r#"<div class="st-row st-labels"><span>Key</span><span>Value</span><span>Expires in</span></div><div class="st-scroll">"#);
        for entry in entries.iter().take(LIMIT) {
            key_row(&mut html, entry, admin, csrf, now);
        }
        html.push_str("</div>");
    }
    if entries.len() > LIMIT {
        html.push_str(r#"<p class="st-tip">Showing the first 100 live keys. Narrow the prefix to see more.</p>"#);
    }
    html.push_str("</section>");
    if admin {
        let _ = write!(
            html,
            r#"<section class="panel st-newkey"><div class="st-head">{}<h2>Set key</h2></div>
        <form method="post" action="/" class="st-form">{}
            <label>Key<input name="key" placeholder="session:42" autocomplete="off" required></label>
            <label>Value<textarea rows="4" name="value" spellcheck="false" placeholder="Enter a string"></textarea></label>
            <label>Time to live <span class="st-sub">· seconds</span><input type="number" name="ttl" min="1" step="1" placeholder="No expiration"></label>
            <button class="btn primary">{} Save key</button>
            <small>A matching key will be replaced. Leave the lifetime blank to keep it permanently.</small>
        </form></section>"#,
            icon("key"),
            fields("set_key", csrf),
            icon("save")
        );
    }
    html.push_str("</div>");
    Ok(html)
}

fn key_row(html: &mut String, item: &KvEntry, admin: bool, csrf: &str, now: i64) {
    let seconds = item
        .expires_at_ms
        .map(|t| (t.saturating_sub(now).max(0) as u64).div_ceil(1000).max(1));
    let ttl = seconds.map_or_else(String::new, |s| s.to_string());
    let expiry = match seconds {
        None => format!(
            r#"<span class="st-expire">{} Never</span>"#,
            icon("infinity")
        ),
        Some(s) => {
            let time = match s {
                0..60 => format!("{s}s"),
                60..3600 => format!("{}m {}s", s / 60, s % 60),
                3600..86400 => format!("{}h {}m", s / 3600, s % 3600 / 60),
                _ => format!("{}d", s / 86400),
            };
            format!(
                r#"<span class="st-expire st-timed" title="{s} seconds at page load">{} {time}</span>"#,
                icon("clock")
            )
        }
    };
    let key = h(&item.key);
    let value = h(&item.value);
    let preview = if value.is_empty() {
        r#"<i class="st-sub">Empty string</i>"#.into()
    } else {
        h(&item.value.chars().take(100).collect::<String>())
    };
    let _ = write!(
        html,
        r#"<details class="st-record"><summary class="st-row"><span class="st-key" title="{key}">{key}</span><span>{preview}</span>{expiry}{}</summary><div class="st-expanded"><strong>{key}</strong>"#,
        icon("down")
    );
    if admin {
        let _ = write!(
            html,
            r#"<form method="post" action="/" class="st-form">{}
          <input type="hidden" name="key" value="{key}">
          <label>Value<textarea name="value" rows="3" spellcheck="false">
{value}</textarea></label>
          <div class="st-inline"><label>Seconds from save<input name="ttl" type="number" min="1" step="1" value="{ttl}" placeholder="No expiration"></label>
          <button class="btn primary">{} Save changes</button></div></form>{}"#,
            fields("set_key", csrf),
            icon("save"),
            remove(None, &item.key, csrf)
        );
    } else {
        let _ = write!(html, "<pre>{value}</pre>");
    }
    html.push_str("</div></details>");
}

fn documents(ws: &Workspace, db: &Database, admin: bool, csrf: &str) -> Result<String, String> {
    let names = db.doc_collections()?;
    let filter = ws.doc_filter.as_ref().map(|(p, v)| (p.as_str(), v));
    let (path, value) = filter.map_or((String::new(), String::new()), |(p, v)| {
        (h(p), h(&v.to_string()))
    });
    let options = names
        .iter()
        .map(|name| format!(r#"<option value="{}"></option>"#, h(name)))
        .collect::<String>();
    let mut html = format!(
        r#"<section class="panel st-toolbar">
        <form method="post" action="/" class="st-collection">{}
            <label>Collection<input name="collection" autocomplete="off" list="st-collections" value="{}" required></label>
            <datalist id="st-collections">{options}</datalist><button class="btn">Open</button>
        </form>
        <form method="post" action="/" class="st-filter">{}
            <label>Field path<input name="path" value="{path}" placeholder="location.city" autocomplete="off"></label>
            <label>Equals<input name="value" value="{value}" placeholder="Text or JSON" autocomplete="off"></label>
            <button class="btn">{} Filter</button>
        </form>"#,
        fields("collection", csrf),
        h(&ws.collection),
        fields("doc_filter", csrf),
        icon("filter")
    );
    if filter.is_some() {
        html.push_str(&command(
            "doc_filter",
            csrf,
            r#"<button class="btn">Clear</button>"#,
        ));
    }
    let docs = match db.doc_list(&ws.collection, filter, LIMIT + 1) {
        Ok(docs) => docs,
        Err(e) => {
            let _ = write!(
                html,
                r#"</section><section class="panel st-error" role="alert">{}</section>"#,
                h(&e)
            );
            return Ok(html);
        }
    };
    let draft = ws.editor_doc.as_ref();
    let creating = admin
        && (draft.is_some_and(|(id, _)| id.is_empty()) || (docs.is_empty() && filter.is_none()));
    let failed = admin && ws.issue.is_some() && draft.is_some();
    let current = if creating {
        None
    } else {
        draft
            .and_then(|(id, _)| docs.iter().take(LIMIT).find(|d| d.id == *id))
            .or_else(|| docs.first())
    };
    let _ = write!(
        html,
        r#"</section>
        <div class="st-split st-documents">
          <section class="panel st-results">
          <div class="st-head"><h2 class="st-truncate">{}</h2><span class="st-count">{}</span></div>"#,
        h(&ws.collection),
        count(docs.len())
    );
    if admin {
        let _ = write!(
            html,
            r#"<div class="st-create">{}</div>"#,
            command(
                "new_doc",
                csrf,
                &format!(
                    r#"<button class="btn primary">{} New document</button>"#,
                    icon("add")
                )
            )
        );
    }
    if docs.is_empty() {
        html.push_str(&if filter.is_some() {
            empty("No matches", "Clear the filter or try a different path.")
        } else if admin {
            empty(
                "Empty collection",
                "Save a document here, or type another collection name above and choose Open.",
            )
        } else {
            empty("No documents", "Choose another collection above.")
        });
    } else {
        html.push_str(r#"<div class="st-scroll">"#);
        for doc in docs.iter().take(LIMIT) {
            let title = ["name", "title", "label"]
                .iter()
                .find_map(|k| doc.document.get(k)?.as_str())
                .unwrap_or(&doc.id);
            let n = doc.document.as_object().map_or(0, |m| m.len());
            let suffix = if n == 1 { "" } else { "s" };
            let selected = if current.is_some_and(|d| d.id == doc.id) {
                r#"aria-current="true""#
            } else {
                ""
            };
            let _ = write!(
                html,
                r#"<form method="post" action="/">{}
              <button class="st-doc" name="id" value="{id}" {selected}><span class="st-icon">{}</span>
              <span><strong>{}</strong><small>ID {id} · {n} field{suffix}</small></span></button></form>"#,
                scoped_fields("edit_doc", csrf, &ws.collection),
                icon("doc"),
                h(title),
                id = h(&doc.id)
            );
        }
        html.push_str("</div>");
    }
    if docs.len() > LIMIT {
        html.push_str(
            r#"<p class="st-tip">First 100 documents. Filter by field to narrow this list.</p>"#,
        );
    }
    html.push_str("</section>");
    if let Some((id, body)) = draft.filter(|_| failed) {
        doc_editor(&mut html, &ws.collection, id, body, csrf);
    } else if let Some(doc) = current {
        doc_view(&mut html, doc, admin, csrf)?;
    } else if creating {
        doc_editor(&mut html, &ws.collection, "", "{\n  \n}", csrf);
    } else {
        let _ = write!(
            html,
            r#"<section class="panel">{}</section>"#,
            empty(
                "No document selected",
                "Open a collection with documents or clear the current filter."
            )
        );
    }
    html.push_str("</div>");
    Ok(html)
}

fn doc_editor(html: &mut String, collection: &str, id: &str, body: &str, csrf: &str) {
    let heading = if id.is_empty() {
        "New document"
    } else {
        "Document draft"
    };
    let _ = write!(
        html,
        r#"<section class="panel st-editor"><div class="st-head">{} <h2>{heading}</h2></div>
        <form method="post" action="/" class="st-form">{}
        <label>Document ID<input required name="id" value="{}" placeholder="Enter a unique ID" autocomplete="off"></label>
        <label>JSON object<textarea required spellcheck="false" name="body" rows="14">
{}</textarea></label><div class="st-inline"><small>A matching ID will be replaced.</small>
        <button class="btn primary">{} Save document</button></div></form></section>"#,
        icon("doc"),
        scoped_fields("put_doc", csrf, collection),
        h(id),
        h(body),
        icon("save")
    );
}

fn doc_view(html: &mut String, doc: &Document, admin: bool, csrf: &str) -> Result<(), String> {
    let json = serde_json::to_string_pretty(&doc.document).map_err(|e| e.to_string())?;
    let id = h(&doc.id);
    let _ = write!(
        html,
        r#"<section class="panel st-editor"><div class="st-head">{}<h2 class="st-truncate">Document {id}</h2></div>"#,
        icon("doc")
    );
    if admin {
        let _ = write!(
            html,
            r#"<details class="st-change"><summary class="btn">{}<span>Edit JSON</span><span>Cancel edit</span></summary>
            <form method="post" action="/" class="st-form">{}
            <input type="hidden" name="id" value="{id}">
            <label>JSON object<textarea name="body" spellcheck="false" rows="16" required>{}</textarea></label>
            <button class="btn primary">{} Save changes</button></form></details>"#,
            icon("edit"),
            scoped_fields("put_doc", csrf, &doc.collection),
            h(&json),
            icon("save")
        );
    }
    html.push_str(r#"<pre class="st-code" aria-label="JSON document">"#);
    for line in json.lines() {
        html.push_str(r#"<span class="st-line">"#);
        code_line(html, line);
        html.push_str("</span>");
    }
    let _ = write!(
        html,
        r#"</pre><div class="st-foot"><span>JSON · {} lines</span>"#,
        json.lines().count()
    );
    if admin {
        html.push_str(&remove(Some(&doc.collection), &doc.id, csrf));
    }
    html.push_str("</div></section>");
    Ok(())
}

// The source is valid pretty-printed JSON. String boundaries respect escapes
// so punctuation inside a quoted value is never interpreted as markup.
fn code_line(html: &mut String, mut line: &str) {
    while let Some(&first) = line.as_bytes().first() {
        let end = if first == b'"' {
            let mut escaped = false;
            line.bytes()
                .enumerate()
                .skip(1)
                .find_map(|(i, b)| {
                    if escaped {
                        escaped = false;
                    } else if b == b'\\' {
                        escaped = true;
                    } else if b == b'"' {
                        return Some(i + 1);
                    }
                    None
                })
                .unwrap_or(line.len())
        } else if first.is_ascii_alphanumeric() || first == b'-' {
            line.bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'))
                .count()
        } else {
            html.push(first as char);
            line = &line[1..];
            continue;
        };
        let (token, rest) = line.split_at(end);
        let style = if first != b'"' {
            "st-atom"
        } else if rest.starts_with(':') {
            "st-property"
        } else {
            "st-string"
        };
        let _ = write!(html, r#"<span class="{style}">{}</span>"#, h(token));
        line = rest;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn forms_escape_values_and_hide_write_controls_from_viewers() {
        let db = Database::memory();
        let mut ws = Workspace::new();
        let text = r#"</textarea><script>alert("Ω")</script>"#;
        db.kv_set(text, text, None).unwrap();
        db.doc_put(
            "profiles",
            text,
            &json!({"<script>":text,"name":text,"nested":[-2.0e-32,null]}),
        )
        .unwrap();
        for page in ["keys", "documents"] {
            ws.page = page.into();
            for admin in [false, true] {
                let html = render(&ws, &db, admin, "test-token");
                assert!(html.contains("&lt;script&gt;"));
                assert!(!html.contains("<script>"));
                assert_eq!(
                    html.matches("test-token").count(),
                    html.matches("<form ").count()
                );
                assert_eq!(html.contains("Confirm delete"), admin);
                assert_eq!(html.contains("Save changes"), admin);
                if page == "documents" {
                    assert!(html.contains(r#"name="scope" value="profiles""#));
                }
            }
        }
    }

    #[test]
    fn malformed_filters_can_be_cleared() {
        let mut ws = Workspace::new();
        ws.page = "documents".into();
        ws.doc_filter = Some(("broken..path".into(), json!(1)));
        let html = render(&ws, &Database::memory(), false, "token");
        assert!(html.contains(r#"role="alert""#));
        assert!(html.contains("Clear"));
        assert!(html.contains("broken..path"));
    }
}
