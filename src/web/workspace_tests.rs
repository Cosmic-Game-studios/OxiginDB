//! Exercise the same POST, redirect and GET flow as the web UI in memory.
use super::{Database, Fields, Reply, Workspace};
use oxigindb::Value::{Int, Real, Text};
use serde_json::json;

struct Session<'a> {
    db: &'a Database,
    admin: bool,
    state: Workspace,
}

impl<'a> Session<'a> {
    fn new(db: &'a Database, admin: bool) -> Self {
        Self {
            db,
            admin,
            state: Workspace::new(),
        }
    }

    fn submit(&mut self, action: &str, values: &[(&str, &str)]) -> Reply {
        let mut fields = Fields::from([("action".into(), action.into())]);
        fields.extend(values.iter().map(|&(k, v)| (k.to_owned(), v.to_owned())));
        self.state
            .handle(self.db, self.admin, "test-token", &fields, true)
    }

    fn post(&mut self, action: &str, values: &[(&str, &str)]) -> Result<(), String> {
        assert!(
            matches!(self.submit(action, values), Reply::Redirect),
            "Expected redirect for {action}"
        );
        match &self.state.issue {
            Some(msg) => Err(msg.clone()),
            None => Ok(()),
        }
    }

    fn html(&mut self, page: &str) -> String {
        let mut fields = Fields::new();
        if !page.is_empty() {
            fields.insert("page".into(), page.into());
        }
        match self
            .state
            .handle(self.db, self.admin, "test-token", &fields, false)
        {
            Reply::Html(body) => body,
            _ => panic!("Expected an HTML response"),
        }
    }
}

#[test]
fn visual_builder_escapes_drafts_validates_types_and_preserves_editor() {
    let db = Database::memory();
    let mut admin = Session::new(&db, true);
    let start = admin.html("");
    assert!(start.contains("Create your first table") && start.contains("Migrate database"));
    admin
        .post("draft", &[("sql", "SELECT my_draft FROM examples")])
        .unwrap();
    let mut fields = [
        ("table_name", "My_Projects"),
        ("pk_name", "sku"),
        ("pk_type", "TEXT"),
        ("column1", "Title"),
        ("type1", "TEXT"),
        ("required1", "on"),
        ("column2", "cost"),
        ("type2", "REAL"),
        ("column3", "enabled"),
        ("type3", "BOOLEAN"),
    ];
    let mut viewer = Session::new(&db, false);
    assert!(!viewer.html("databases").contains("Create your first table"));
    assert!(viewer.post("create_table", &fields).is_err());
    for (i, bad) in [
        (0, "__oxigin_admin"),
        (0, "<input>"),
        (1, "x); DROP TABLE z"),
        (2, "REAL"),
        (3, "SKU"),
        (4, "INT); DROP TABLE t"),
    ] {
        let old = fields[i].1;
        fields[i].1 = bad;
        assert!(admin.post("create_table", &fields).is_err(), "{bad}");
        let page = admin.html("");
        assert!(page.contains(r#"value="cost""#));
        if bad == "<input>" {
            assert!(page.contains("&lt;input&gt;"));
        }
        fields[i].1 = old;
    }
    assert!(db.schema().unwrap().tables.is_empty());
    admin.post("create_table", &fields).unwrap();
    assert_eq!(admin.state.tabs[0].sql, "SELECT my_draft FROM examples");
    let schema = db.schema().unwrap();
    let table = &schema.tables[0];
    assert_eq!(table.name, "my_projects");
    assert!(table.columns[0].primary);
    assert!(!table.columns[1].nullable);
    assert!(table.columns[2].nullable);
    db.execute("INSERT INTO my_projects VALUES ('A','One',12.5,TRUE)")
        .unwrap();
    assert!(
        db.execute("INSERT INTO my_projects VALUES ('A','Two',NULL,NULL)")
            .is_err()
    );
    assert!(admin.post("create_table", &fields).is_err());
    assert_eq!(db.schema().unwrap().tables[0].rows, 1);
}

#[test]
fn paged_file_shows_its_own_cache_without_running_demo_analytics_on_open() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shop.oxdb");
    let db = Database::create_paged(&path, 4 * 1024 * 1024).unwrap();
    db.execute(
        "CREATE TABLE orders (id INT, status TEXT, amount INT, order_date TEXT, customer_id INT);
                CREATE TABLE customers (id INT, city TEXT, name TEXT)",
    )
    .unwrap();
    drop(db);
    let db = Database::open_existing(&path).unwrap();
    let mut viewer = Session::new(&db, false);
    let home = viewer.html("");
    assert!(home.contains("Connected · Paged · 4 MiB cache"));
    assert_eq!(viewer.state.tabs.len(), 1);
    assert_eq!(viewer.state.tabs[0].sql, "SHOW TABLES;");
    let agents = viewer.html("agents");
    assert!(agents.contains("Disk indexes"));
    assert!(!agents.contains("Automatic indexing"));
}

#[test]
fn capped_editor_results_distinguish_lower_bounds_from_exact_counts() {
    let db = Database::memory();
    let rows = (0..1005)
        .map(|id| format!("({id})"))
        .collect::<Vec<_>>()
        .join(",");
    db.execute(&format!(
        "CREATE TABLE t(id INT); INSERT INTO t VALUES {rows}"
    ))
    .unwrap();
    let mut viewer = Session::new(&db, false);
    viewer.html("");
    viewer.post("run", &[("sql", "SELECT id FROM t")]).unwrap();
    assert_eq!(viewer.state.tabs[0].data.rows.len(), 1000);
    assert!(
        viewer
            .html("")
            .contains("the first 1000 of at least 1001 rows")
    );
    viewer
        .post("run", &[("sql", "SELECT id FROM t LIMIT 1000")])
        .unwrap();
    assert!(!viewer.html("").contains("the first 1000"));
}

#[test]
fn admin_preview_rolls_back_and_only_apply_commits() {
    let db = Database::memory();
    let mut admin = Session::new(&db, true);
    let batch = [(
        "sql",
        "CREATE TABLE items (id INT PRIMARY KEY); INSERT INTO items VALUES (1); SELECT * FROM items; -- note",
    )];
    assert!(admin.post("run", &batch).is_err());
    admin.post("preview", &batch).unwrap();
    assert!(db.schema().unwrap().tables.is_empty());
    admin.post("commit", &batch).unwrap();
    assert_eq!(admin.state.tabs[0].data.rows, vec![vec![Int(1)]]);
    let bad = "INSERT INTO items VALUES (2); INSERT INTO items VALUES (1)";
    assert!(admin.post("commit", &[("sql", bad)]).is_err());
    assert_eq!(
        db.execute("SELECT id FROM items").unwrap().rows,
        vec![vec![Int(1)]]
    );
    assert!(!admin.state.history[0].ok);
    assert!(admin.state.tabs[0].data.rows.is_empty());
    admin.post("history", &[("id", "0")]).unwrap();
    assert_eq!(admin.state.tabs[admin.state.current].sql, bad);
    assert!(!admin.state.tabs[admin.state.current].executed);
}

#[test]
fn viewer_can_query_and_explain_but_cannot_write_in_a_mixed_batch() {
    let db = Database::memory();
    db.execute("CREATE TABLE t(id INT PRIMARY KEY); INSERT INTO t VALUES (1)")
        .unwrap();
    let mut viewer = Session::new(&db, false);
    let query = "SELECT id FROM t WHERE id=1";
    viewer.post("run", &[("sql", query)]).unwrap();
    assert_eq!(viewer.state.tabs[0].data.rows, vec![vec![Int(1)]]);
    assert!(viewer.state.tabs[0].plan.is_some());
    viewer.post("explain", &[("sql", query)]).unwrap();
    assert_eq!(
        viewer.state.tabs[0].data.columns,
        ["Step", "Operation", "Details"]
    );
    viewer
        .post(
            "run",
            &[("sql", "SHOW TABLES; DESCRIBE t; SELECT * FROM t")],
        )
        .unwrap();
    let mixed = "SELECT * FROM t; /* another statement */ DELETE FROM t; SHOW TABLES;";
    for action in ["run", "preview", "commit", "explain"] {
        let err = viewer.post(action, &[("sql", mixed)]).unwrap_err();
        assert!(err.contains("Viewer"), "{err}");
        assert!(!viewer.state.tabs[0].executed);
        assert!(viewer.state.tabs[0].data.rows.is_empty());
    }
    assert!(viewer.post("command", &[("command", mixed)]).is_err());
    assert_eq!(db.execute(query).unwrap().rows, vec![vec![Int(1)]]);
}

#[test]
fn sql_drafts_survive_tab_switches_without_executing_or_leaking_to_another_session() {
    let db = Database::memory();
    let mut admin = Session::new(&db, true);
    admin
        .post(
            "draft",
            &[("sql", "CREATE TABLE private_draft\r\n(id INT);")],
        )
        .unwrap();
    admin.post("new", &[]).unwrap();
    admin.post("tab:0", &[("sql", "SHOW TABLES")]).unwrap();
    assert_eq!(admin.state.current, 0);
    assert_eq!(
        admin.state.tabs[0].sql,
        "CREATE TABLE private_draft\n(id INT);"
    );
    assert_eq!(admin.state.tabs[1].sql, "SHOW TABLES");
    assert!(db.schema().unwrap().tables.is_empty());
    assert!(admin.html("").contains("private_draft"));
    let mut viewer = Session::new(&db, false);
    assert!(!viewer.html("").contains("private_draft"));
}

#[test]
fn returning_to_a_database_restores_only_sql_tabs_and_the_last_closed_draft() {
    let db = Database::memory();
    super::seed(&db).unwrap();
    let second = Database::memory();
    let mut s = Session::new(&db, true);
    s.state.catalog("Daily reports".into(), vec![]);
    s.html("");
    assert_eq!(s.state.tabs.len(), 2);
    assert!(s.state.tabs[0].executed);
    s.post("new", &[]).unwrap();
    s.post("close", &[("sql", "closed draft")]).unwrap();
    s.post("table", &[("name", "customers")]).unwrap();
    let fields = Fields::from([
        ("epoch".into(), s.state.epoch.to_string()),
        ("sql".into(), "DROP TABLE orders;\r\n-- </textarea>".into()),
    ]);
    s.state.before_switch(&fields).unwrap();
    s.state.reset_for_database("Other", true, None);
    s.db = &second;
    s.html("");
    assert!(s.state.closed.is_none());
    assert_eq!(s.state.tabs.len(), 1);
    s.post("draft", &[("sql", "Other session text")]).unwrap();
    s.state.reset_for_database("Daily reports", false, None);
    s.db = &db;
    let page = s.html("");
    assert!(page.contains("Restored 2 SQL tabs"));
    assert!(page.contains("DROP TABLE orders;") && page.contains("&lt;/textarea&gt;"));
    assert!(!page.contains("Other session text"));
    assert_eq!(s.state.table, "customers");
    assert_eq!(s.state.tabs.len(), 2);
    assert_eq!(s.state.current, 1);
    assert_eq!(s.state.tabs[1].sql, "DROP TABLE orders;\n-- </textarea>");
    assert!(
        s.state
            .tabs
            .iter()
            .all(|t| !t.executed && t.data.rows.is_empty() && t.plan.is_none())
    );
    assert!(s.state.history.is_empty() && s.state.issue.is_none());
    assert!(
        db.schema()
            .unwrap()
            .tables
            .iter()
            .any(|t| t.name == "orders")
    );
    s.post("undo_close", &[]).unwrap();
    assert_eq!(s.state.tabs[2].sql, "closed draft");
    s.state.reset_for_database("Other", false, None);
    s.db = &second;
    assert!(s.html("").contains("Other session text"));
    assert!(s.state.history.is_empty() && !s.state.tabs[0].executed);
}

#[test]
fn switching_validates_editor_version_and_normalized_utf8_bytes_before_any_change() {
    let db = Database::memory();
    let mut s = Session::new(&db, true);
    s.html("");
    let mut fields = Fields::from([("sql".into(), "é\r\n".repeat(43_690) + "ab")]);
    assert!(s.state.before_switch(&fields).is_err());
    fields.insert("epoch".into(), s.state.epoch.to_string());
    s.state.before_switch(&fields).unwrap();
    let expected = "é\n".repeat(43_690) + "ab";
    assert_eq!(s.state.tabs[0].sql, expected);
    fields.insert("sql".into(), "stale overwrite".into());
    assert!(s.state.before_switch(&fields).is_err());
    fields.insert("epoch".into(), s.state.epoch.to_string());
    fields.insert("sql".into(), format!("{expected}c"));
    assert!(
        s.state
            .before_switch(&fields)
            .unwrap_err()
            .contains("128 KiB")
    );
    assert_eq!(s.state.tabs[0].sql, expected);
    assert!(s.post("command", &[("command", &fields["sql"])]).is_err());
    s.state.reset_for_database("Other", true, None);
    s.state.reset_for_database("Main", false, None);
    assert_eq!(s.state.tabs[0].sql, expected);
}

#[test]
fn inactive_draft_eviction_limits_database_count_and_bytes_in_lru_order() {
    let db = Database::memory();
    let mut s = Session::new(&db, true);
    for i in 0..9 {
        s.post("draft", &[("sql", &format!("draft {i}"))]).unwrap();
        s.state
            .reset_for_database(&format!("db{}", i + 1), false, None);
    }
    assert!(s.state.note.as_ref().unwrap().contains("oldest inactive"));
    s.post("draft", &[("sql", "draft 9")]).unwrap();
    s.state.reset_for_database("db1", false, None);
    assert_eq!(s.state.tabs[0].sql, "draft 1");
    s.state.reset_for_database("Main", false, None);
    assert!(!s.state.drafts.restored);
    s.state.reset_for_database("db1", false, None);
    assert_eq!(s.state.tabs[0].sql, "draft 1");
    let mut s = Session::new(&db, true);
    let text = "ö".repeat(64 * 1024);
    for i in 1..=3 {
        for _ in 0..11 {
            s.post("new", &[("sql", &text)]).unwrap();
        }
        s.post("draft", &[("sql", &text)]).unwrap();
        s.state.reset_for_database(&format!("wide{i}"), false, None);
    }
    assert!(s.state.note.as_ref().unwrap().contains("oldest inactive"));
    s.state.reset_for_database("Main", false, None);
    assert!(!s.state.drafts.restored);
    s.state.reset_for_database("wide1", false, None);
    assert_eq!(s.state.tabs.len(), 12);
    assert!(s.state.tabs.iter().all(|t| t.sql == text));
}

#[test]
fn viewer_cannot_change_documents_keys_or_import_data() {
    let db = Database::memory();
    db.kv_set("k", "original", None).unwrap();
    db.doc_put("profiles", "p", &json!({"n":1})).unwrap();
    let mut viewer = Session::new(&db, false);
    let fields = [
        ("key", "k"),
        ("value", "changed"),
        ("name", "blocked"),
        ("csv", "a\n1"),
        ("id", "p"),
        ("body", "{}"),
    ];
    for action in [
        "set_key",
        "delete_key",
        "purge",
        "put_doc",
        "delete_doc",
        "import",
    ] {
        let err = viewer.post(action, &fields).unwrap_err();
        assert!(err.contains("Admin"), "{action}: {err}");
    }
    assert_eq!(db.kv_get("k").unwrap().unwrap().value, "original");
    assert_eq!(
        db.doc_get("profiles", "p").unwrap().unwrap().document,
        json!({"n":1})
    );
    assert!(db.execute("SELECT * FROM blocked").is_err());
}

#[test]
fn document_draft_survives_invalid_json_then_can_be_saved_edited_and_deleted() {
    let db = Database::memory();
    let mut admin = Session::new(&db, true);
    admin.html("documents");
    admin
        .post("collection", &[("collection", "notes")])
        .unwrap();
    let draft = r#"{"title":"<draft>","count":"#;
    assert!(
        admin
            .post("put_doc", &[("id", "doc-7"), ("body", draft)])
            .is_err()
    );
    assert_eq!(admin.state.editor_doc, Some(("doc-7".into(), draft.into())));
    assert!(db.doc_get("notes", "doc-7").unwrap().is_none());
    let html = admin.html("");
    assert!(html.contains("doc-7") && html.contains("&lt;draft&gt;"));
    assert!(!html.contains("<draft>"));
    let body = json!({"title":"<draft>","count":3});
    admin
        .post("put_doc", &[("id", "doc-7"), ("body", &body.to_string())])
        .unwrap();
    assert!(admin.state.editor_doc.is_none());
    assert_eq!(
        db.doc_get("notes", "doc-7").unwrap().unwrap().document,
        body
    );
    admin
        .post("doc_filter", &[("path", "count"), ("value", "3")])
        .unwrap();
    assert_eq!(admin.state.doc_filter, Some(("count".into(), json!(3))));
    admin.post("edit_doc", &[("id", "doc-7")]).unwrap();
    let (id, editor) = admin.state.editor_doc.as_ref().unwrap();
    assert_eq!(id, "doc-7");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(editor).unwrap(),
        body
    );
    admin.post("delete_doc", &[("id", "doc-7")]).unwrap();
    assert!(admin.state.editor_doc.is_none());
    assert!(db.doc_get("notes", "doc-7").unwrap().is_none());
}

#[test]
fn key_actions_validate_ttl_filter_prefix_and_delete() {
    let db = Database::memory();
    let mut admin = Session::new(&db, true);
    admin
        .post(
            "set_key",
            &[("key", "app:mode"), ("value", "compact"), ("ttl", "3600")],
        )
        .unwrap();
    admin
        .post("set_key", &[("key", "other"), ("value", "hidden-value")])
        .unwrap();
    for bad in ["0", "-1", "bad"] {
        assert!(
            admin
                .post(
                    "set_key",
                    &[("key", "app:mode"), ("value", "broken"), ("ttl", bad)]
                )
                .is_err()
        );
    }
    let entry = db.kv_get("app:mode").unwrap().unwrap();
    assert_eq!(entry.value, "compact");
    assert!(entry.expires_at_ms.is_some());
    let mut viewer = Session::new(&db, false);
    viewer.post("list_keys", &[("prefix", "app:")]).unwrap();
    let html = viewer.html("keys");
    assert!(html.contains("app:mode") && !html.contains("hidden-value"));
    admin.post("purge", &[]).unwrap();
    assert!(db.kv_get("app:mode").unwrap().is_some());
    admin.post("delete_key", &[("key", "app:mode")]).unwrap();
    assert!(db.kv_get("app:mode").unwrap().is_none());
}

#[test]
fn csv_draft_recovers_after_a_bad_record_and_viewer_can_profile_new_table() {
    let db = Database::memory();
    let mut admin = Session::new(&db, true);
    admin.html("import");
    let name = "CAF\u{c9}";
    let draft = "item,qty\n<draft>";
    assert!(
        admin
            .post("import", &[("name", name), ("csv", draft)])
            .is_err()
    );
    assert_eq!(admin.state.draft_csv, Some((name.into(), draft.into())));
    assert!(db.schema().unwrap().tables.is_empty());
    let html = admin.html("");
    assert!(html.contains("item,qty") && html.contains("&lt;draft&gt;"));
    assert!(!html.contains("<draft>"));
    admin
        .post(
            "import",
            &[("name", name), ("csv", "item,qty\npen,2\npad,4\nbox,")],
        )
        .unwrap();
    assert!(admin.state.draft_csv.is_none());
    assert_eq!(admin.state.table, "caf\u{e9}");
    assert_eq!(admin.state.page, "explorer");
    let mut viewer = Session::new(&db, false);
    viewer
        .post("profile", &[("name", &admin.state.table)])
        .unwrap();
    assert_eq!(viewer.state.page, "analytics");
    let profile = viewer.state.profile.as_ref().unwrap();
    assert_eq!(
        profile.rows[1],
        vec![
            Text("qty".into()),
            Text("INTEGER".into()),
            Int(2),
            Int(1),
            Int(2),
            Int(4),
            Real(3.0.into()),
            Int(2)
        ]
    );
}

#[test]
fn escaped_names_and_cells_render_as_text_after_opening_a_table() {
    let db = Database::memory();
    let table = r#"stock"<marker>&"#;
    db.execute(
        r#"CREATE TABLE "stock""<marker>&" ("<field>" TEXT);
                INSERT INTO "stock""<marker>&" VALUES ('<entry>')"#,
    )
    .unwrap();
    let mut viewer = Session::new(&db, false);
    viewer.post("open", &[("name", table)]).unwrap();
    let html = viewer.html("");
    for name in ["marker", "field", "entry"] {
        assert!(!html.contains(&format!("<{name}>")));
        assert!(
            html.contains(&format!("&lt;{name}&gt;")),
            "Missing escaped {name}"
        );
    }
    assert!(html.contains("&gt;&amp;"));
}

#[test]
fn export_quotes_headers_multiline_values_and_nulls_in_filtered_sort_order() {
    let db = Database::memory();
    db.execute(
        "CREATE TABLE t (id INT, label TEXT, category TEXT);
                INSERT INTO t VALUES (3,'A, \"B\"\nC','keep'), (2,'omit','skip'), (1,NULL,'KEEP')",
    )
    .unwrap();
    let mut viewer = Session::new(&db, false);
    viewer
        .post(
            "run",
            &[("sql", r#"SELECT id, label AS "label""s", category FROM t"#)],
        )
        .unwrap();
    viewer.post("filter", &[("filter", "Keep")]).unwrap();
    viewer.post("sort", &[("i", "0")]).unwrap();
    // Export must reflect the displayed result without rerunning the query.
    db.execute("DELETE FROM t").unwrap();
    let Reply::Csv(csv) = viewer.submit("export", &[]) else {
        panic!("Expected CSV")
    };
    assert_eq!(
        csv,
        concat!(
            "\"id\",\"label\"\"s\",\"category\"\r\n",
            "\"1\",\"\",\"KEEP\"\r\n",
            "\"3\",\"A, \"\"B\"\"\nC\",\"keep\"\r\n"
        )
    );
}

#[test]
fn editor_keeps_drafts_and_result_state_when_navigating_tabs() {
    let db = Database::memory();
    db.execute("CREATE TABLE t(id INT PRIMARY KEY, label TEXT); INSERT INTO t VALUES (1,'one'), (2,'two'), (3,'three')").unwrap();
    let mut session = Session::new(&db, true);
    session.post("run", &[("sql", "SELECT * FROM t")]).unwrap();
    session.post("filter", &[("filter", "e")]).unwrap();
    session.post("sort:0", &[]).unwrap();
    session.post("sort:0", &[]).unwrap();
    session.post("inspect:0", &[]).unwrap();
    assert!(session.html("").contains("<dd>three</dd>"));
    let draft = "DELETE FROM t";
    session.post("page:explorer", &[("sql", draft)]).unwrap();
    session.post("new", &[]).unwrap();
    assert!(session.state.grid().filter.is_empty());
    assert!(session.state.grid().inspect.is_none());
    session.post("tab:0", &[]).unwrap();
    assert_eq!(session.state.grid().filter, "e");
    assert_eq!(session.state.grid().sort, Some((0, true)));
    assert!(session.html("").contains("Draft changed"));
    session.post("close", &[]).unwrap();
    session.post("undo_close", &[]).unwrap();
    assert_eq!(session.state.tabs[session.state.current].sql, draft);
    assert!(!session.state.tabs[session.state.current].executed);
    assert_eq!(db.execute("SELECT * FROM t").unwrap().rows.len(), 3);
}

#[test]
fn stale_editor_form_cannot_commit_twice_or_change_the_current_sheet() {
    let db = Database::memory();
    db.execute("CREATE TABLE t(n INT)").unwrap();
    let mut session = Session::new(&db, true);
    let insert = [("epoch", "0"), ("sql", "INSERT INTO t VALUES(1)")];
    session.post("commit", &insert).unwrap();
    assert!(
        session
            .post("commit", &insert)
            .unwrap_err()
            .contains("skipped")
    );
    session.post("new", &[]).unwrap();
    assert!(session.post("commit", &insert).is_err());
    assert_eq!(session.state.tabs[1].sql, "");
    assert_eq!(db.execute("SELECT * FROM t").unwrap().rows.len(), 1);
}

#[test]
fn inspect_full_values_and_follow_filtered_order_across_pages() {
    let db = Database::memory();
    let rows = (0..30)
        .map(|i| format!("({i},'{}<unsafe> {i}',NULL,'')", "x".repeat(505)))
        .collect::<Vec<_>>()
        .join(",");
    db.execute(&format!("CREATE TABLE t(id INT PRIMARY KEY, body TEXT, missing TEXT, empty TEXT); INSERT INTO t VALUES {rows}")).unwrap();
    let mut session = Session::new(&db, false);
    session
        .post("run", &[("sql", "SELECT * FROM t ORDER BY id")])
        .unwrap();
    session.post("inspect:25", &[]).unwrap();
    assert_eq!(session.state.grid().offset, 25);
    let html = session.html("");
    assert!(html.contains("&lt;unsafe&gt; 25</dd>"));
    assert!(!html.contains("<unsafe>"));
    assert!(html.contains("<em>NULL</em>") && html.contains("Empty string"));
    session.post("filter", &[("filter", "no match")]).unwrap();
    assert_eq!(session.state.grid().offset, 0);
    assert!(session.state.grid().inspect.is_none());
    assert!(session.post("inspect:0", &[]).is_err());
    session.post("clear", &[]).unwrap();
    assert_eq!(session.state.order().len(), 30);
}

#[test]
fn similar_table_names_do_not_trigger_incompatible_demo_queries() {
    let db = Database::memory();
    db.execute("CREATE TABLE orders (sku INT); CREATE TABLE customers (email TEXT);")
        .unwrap();
    let mut session = Session::new(&db, true);
    let home = session.html("");
    assert!(session.state.issue.is_none());
    assert!(home.contains("SHOW") && !home.contains("Recent orders"));
    assert!(home.contains("Show columns of orders"));
    session
        .post(
            "command",
            &[("sql", "SELECT sku FROM orders"), ("command", "history")],
        )
        .unwrap();
    assert_eq!(session.state.tabs[0].sql, "SELECT sku FROM orders");
}

#[test]
fn export_rejects_an_outdated_form_before_reading_other_results() {
    let db = Database::memory();
    db.execute("CREATE TABLE t(id INT); INSERT INTO t VALUES (1),(2)")
        .unwrap();
    let mut s = Session::new(&db, false);
    s.html("");
    s.post("run", &[("sql", "SELECT id FROM t WHERE id = 1")])
        .unwrap();
    let old = s.state.epoch.to_string();
    let page = s.html("");
    assert!(page.contains(&format!(
        r#"name="action" value="export"><input type="hidden" name="epoch" value="{old}""#
    )));
    s.post("run", &[("sql", "SELECT id FROM t WHERE id = 2")])
        .unwrap();
    assert!(
        s.post("export", &[("epoch", &old)])
            .unwrap_err()
            .contains("skipped")
    );
    let now = s.state.epoch.to_string();
    let Reply::Csv(rows) = s.submit("export", &[("epoch", &now)]) else {
        panic!("expected CSV")
    };
    assert!(rows.contains("\"2\"") && !rows.contains("\"1\""));
}

#[test]
fn grid_copies_full_unformatted_values_and_never_renders_data_as_html() {
    let db = Database::memory();
    db.execute("CREATE TABLE t(id INT, name TEXT, amount REAL)")
        .unwrap();
    let payload = format!("{}'\"</textarea><script>1</script>\r\n", "𝄞".repeat(501));
    db.execute(&format!(
        "INSERT INTO t VALUES (42,'{}',12.345)",
        payload.replace('\'', "''")
    ))
    .unwrap();
    let mut s = Session::new(&db, true);
    s.html("");
    s.post("run", &[("sql", "SELECT * FROM t")]).unwrap();
    let page = s.html("");
    let raw = super::view::h(&serde_json::to_string(&payload).unwrap());
    assert!(page.contains(&format!(r#"data-raw="{raw}""#)));
    assert!(page.contains(r#"title="12.345""#) && !page.contains("<script>1"));
    assert!(page.contains(r#"<script defer src="/ui.js"></script>"#));
    assert!(
        page.find(r#"value="auto""#).unwrap() < page.find(r#"value="page:databases""#).unwrap()
    );
    let dialogs = page.find(r#"id="db-new""#).unwrap();
    assert!(dialogs < page.find("<aside").unwrap());
}
