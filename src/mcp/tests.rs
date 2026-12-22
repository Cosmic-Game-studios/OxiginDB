use super::*;
use std::cell::Cell;

fn no_api(_: &Tool, _: &Value) -> Result<Value, String> {
    panic!("Unexpected API request")
}

fn ready(write: bool) -> Session {
    let mut session = Session {
        write,
        ..Default::default()
    };
    let greeting=session.handle(json!({"jsonrpc":"2.0","id":"hello","method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"tester","version":"1"}}}),&no_api).unwrap();
    assert_eq!(greeting["result"]["protocolVersion"], VERSIONS[0]);
    assert_eq!(
        greeting["result"]["capabilities"]["tools"]["listChanged"],
        false
    );
    assert_eq!(greeting["id"], "hello");
    assert!(
        session
            .handle(
                json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
                &no_api
            )
            .is_none()
    );
    session
}

fn call(name: &str, args: Value) -> Value {
    json!({"jsonrpc":"2.0","id":43,"method":"tools/call","params":{"name":name,"arguments":args}})
}

#[test]
fn negotiation_notifications_and_ping() {
    let mut s = Session::default();
    let list = json!({"jsonrpc":"2.0","id":2,"method":"tools/list"});
    assert_eq!(
        s.handle(list.clone(), &no_api).unwrap()["error"]["code"],
        -32002
    );
    let r=s.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"future"}}),&no_api).unwrap();
    assert_eq!(r["result"]["protocolVersion"], VERSIONS[0]);
    assert_eq!(s.handle(list, &no_api).unwrap()["error"]["code"], -32002);
    assert_eq!(
        s.handle(json!({"jsonrpc":"2.0","id":0,"method":"ping"}), &no_api)
            .unwrap()["result"],
        json!({})
    );
    let mut s = ready(true);
    let mut write = call("oxigindb_execute", json!({"sql":"DROP TABLE x"}));
    write.as_object_mut().unwrap().remove("id");
    assert!(s.handle(write, &no_api).is_none());
    assert_eq!(
        s.handle(json!({"jsonrpc":"2.0","id":3,"method":"unknown"}), &no_api)
            .unwrap()["error"]["code"],
        -32601
    );
}

#[test]
fn scope_and_opt_in_gate_discovery_and_invocation() {
    assert!(!write_access(false, &no_api));
    assert!(!write_access(true, &|_, _| Ok(json!({"scope":"read"}))));
    assert!(!write_access(true, &|_, _| Err("offline".into())));
    assert!(write_access(true, &|t, _| {
        assert_eq!(t.path, "status");
        Ok(json!({"scope":"write"}))
    }));
    for (write, count) in [(false, 7), (true, 10)] {
        let reply = ready(write)
            .handle(
                json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
                &no_api,
            )
            .unwrap();
        let tools = reply["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), count);
        let find = |name| tools.iter().find(|t| t["name"] == name).unwrap();
        let query = find("oxigindb_query");
        let snapshot = find("oxigindb_snapshot");
        assert_eq!(snapshot["annotations"]["readOnlyHint"], true);
        assert_eq!(snapshot["annotations"]["destructiveHint"], false);
        let inputs = &snapshot["inputSchema"]["properties"]["queries"];
        assert_eq!(inputs["minItems"], 1);
        assert_eq!(inputs["maxItems"], 16);
        assert_eq!(inputs["items"], query["inputSchema"]);
        assert_eq!(
            snapshot["outputSchema"]["properties"]["results"]["items"],
            query["outputSchema"]
        );
        if write {
            let execute = &find("oxigindb_execute")["inputSchema"];
            assert_eq!(execute["required"], json!(["sql"]));
            assert_eq!(execute["properties"]["nowait"]["type"], "boolean");
            assert_eq!(execute["properties"]["nowait"]["default"], false);
        }
        for tool in tools {
            assert_eq!(tool["inputSchema"]["additionalProperties"], false);
            if !write {
                assert_eq!(tool["annotations"]["readOnlyHint"], true);
            }
        }
    }
    for name in [
        "oxigindb_execute",
        "oxigindb_upsert_vector",
        "oxigindb_delete_vector",
    ] {
        let r = ready(false).handle(call(name, json!({})), &no_api).unwrap();
        assert_eq!(r["error"]["code"], -32602);
    }
}

#[test]
fn snapshot_validates_every_entry_before_sending_one_read_request() {
    let mut session = ready(true);
    for queries in [
        json!([]),
        json!(vec![json!({"sql":"SHOW TABLES"}); 17]),
        json!({"sql":"SHOW TABLES"}),
        json!([null]),
        json!([{"limit":1}]),
        json!([{"sql":"SHOW TABLES","limit":0}]),
        json!([{"sql":"SHOW TABLES","limit":1001}]),
        json!([{"sql":"SHOW TABLES","limit":1.5}]),
        json!([{"sql":"SHOW TABLES","nowait":false}]),
        json!([{"sql":"SHOW TABLES"},{"sql":"SELECT * FROM t; DELETE FROM t"}]),
        json!([{"sql":"BEGIN; SELECT * FROM t; COMMIT"}]),
    ] {
        let msg = call("oxigindb_snapshot", json!({"queries":queries}));
        let reply = session.handle(msg, &no_api).unwrap();
        assert_eq!(reply["result"]["isError"], true, "{reply}");
    }

    // The limit counts UTF-8 bytes across all queries, including comments.
    let prefix = "SHOW TABLES; -- ";
    let sql = format!("{prefix}{}", "é".repeat((8192 - prefix.len()) / 2));
    assert_eq!(sql.len(), 8192);
    let mut queries = vec![json!({"sql":sql}); 16];
    queries[0]["limit"] = json!(1);
    queries[15]["limit"] = json!(1000);
    let args = json!({"queries":queries});
    let data = json!({"results":vec![json!({
        "columns":["table_name"],"rows":[["t"]],"total":1,
        "truncated":false,"total_capped":false,"plan":"SHOW TABLES"
    });16]});
    let calls = Cell::new(0);
    let reply = ready(false)
        .handle(call("oxigindb_snapshot", args.clone()), &|tool, body| {
            assert_eq!(tool.path, "snapshot");
            assert!(!tool.is_get() && !tool.write);
            assert_eq!(*body, args);
            calls.set(calls.get() + 1);
            Ok(data.clone())
        })
        .unwrap();
    assert_eq!(calls.get(), 1);
    assert_eq!(reply["result"]["structuredContent"], data);
    assert_eq!(reply["result"]["content"][0]["text"], data.to_string());
    queries[15]["sql"] = json!(format!("{sql}x"));
    let msg = call("oxigindb_snapshot", json!({"queries":queries}));
    let reply = session.handle(msg, &no_api).unwrap();
    assert!(
        reply["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("128 KiB")
    );
}

#[test]
fn nowait_obeys_write_scope_and_busy_is_a_single_tool_error() {
    let sql = "UPDATE t SET label='new' WHERE id=7";
    let msg = call("oxigindb_execute", json!({"sql":sql, "nowait":true}));
    let denied = ready(false).handle(msg.clone(), &no_api).unwrap();
    assert_eq!(denied["error"]["code"], -32602);
    let mut session = ready(true);
    for flag in [json!("true"), json!(1), json!(null)] {
        let msg = call("oxigindb_execute", json!({"sql":sql,"nowait":flag}));
        assert_eq!(
            session.handle(msg, &no_api).unwrap()["result"]["isError"],
            true
        );
    }
    let calls = Cell::new(0);
    let busy = session
        .handle(msg, &|tool, body| {
            assert!(tool.write && !tool.is_get());
            assert_eq!(tool.path, "execute");
            assert_eq!(*body, json!({"sql":sql,"nowait":true}));
            calls.set(calls.get() + 1);
            Err("HTTP 409. Writer busy.".into())
        })
        .unwrap();
    assert_eq!(calls.get(), 1);
    assert_eq!(busy["result"]["isError"], true);
    assert_eq!(
        busy["result"]["content"][0]["text"],
        "HTTP 409. Writer busy."
    );
    for args in [
        json!({"sql":sql}),
        json!({"sql":sql,"nowait":false}),
        json!({"sql":sql,"nowait":true}),
    ] {
        let data = json!({"affected":1,"plan":"Update"});
        let reply = session
            .handle(call("oxigindb_execute", args.clone()), &|_, body| {
                assert_eq!(*body, args);
                Ok(data.clone())
            })
            .unwrap();
        assert_eq!(reply["result"]["structuredContent"], data);
    }
}

#[test]
fn invalid_input_never_reaches_http() {
    let mut s = ready(true);
    for (tool, args) in [
        (
            "oxigindb_query",
            json!({"sql":"SHOW TABLES; DELETE FROM t"}),
        ),
        ("oxigindb_query", json!({"sql":"SHOW TABLES","limit":1001})),
        ("oxigindb_query", json!({"sql":"SHOW TABLES","limit":0})),
        ("oxigindb_query", json!({"sql":"SHOW TABLES","url":"other"})),
        ("oxigindb_schema", json!({"key":"unexpected"})),
        (
            "oxigindb_upsert_vector",
            json!({"collection":"store","id":"x","embedding":[1,2],"text":"note","metadata":[]}),
        ),
        (
            "oxigindb_search_vectors",
            json!({"collection":"store","embedding":[1,"bad"]}),
        ),
        (
            "oxigindb_search_vectors",
            json!({"collection":"store","embedding":[0,0]}),
        ),
        (
            "oxigindb_search_vectors",
            json!({"collection":"store","embedding":vec![1;4097]}),
        ),
        (
            "oxigindb_search_vectors",
            json!({"collection":"store","embedding":[1],"k":101}),
        ),
        (
            "oxigindb_delete_vector",
            json!({"collection":"store","id":" "}),
        ),
    ] {
        let r = s.handle(call(tool, args), &no_api).unwrap();
        assert_eq!(r["result"]["isError"], true, "{r}");
    }
}

#[test]
fn preserves_typed_arguments_and_returns_text_and_structured_data() {
    let mut s = ready(true);
    let requested = Cell::new(false);
    let args = json!({"collection":"guide","embedding":[0.5,-1.0],"k":3});
    let data = json!({"hits":[{"id":"guide-1","text":"two\nlines","metadata":{},"score":0.95}]});
    let answer = s
        .handle(call("oxigindb_search_vectors", args.clone()), &|tool, p| {
            assert_eq!(tool.path, "vectors/search");
            assert!(!tool.is_get());
            assert_eq!(*p, args);
            requested.set(true);
            Ok(data.clone())
        })
        .unwrap();
    assert!(requested.get());
    assert_eq!(answer["result"]["structuredContent"], data);
    assert_eq!(answer["result"]["content"][0]["text"], data.to_string());
    let failed = s
        .handle(call("oxigindb_status", json!({})), &|_, _| {
            Err("offline".into())
        })
        .unwrap();
    assert_eq!(failed["result"]["isError"], true);
}

#[test]
fn stdio_resynchronizes_after_an_oversized_or_invalid_frame() {
    let mut input = vec![b'x'; MAX_LINE + 30];
    input.extend_from_slice(b"{}\n\xff\n{\"jsonrpc\":\"2.0\",\"method\":\"notifications/cancelled\"}\r\n{\"jsonrpc\":\"2.0\",\"id\":99,\"method\":\"ping\"}\r\n");
    let mut out = Vec::new();
    ready(false)
        .serve(input.as_slice(), &mut out, &no_api)
        .unwrap();
    let lines: Vec<Value> = String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0]["error"]["code"], -32600);
    assert_eq!(lines[1]["error"]["code"], -32700);
    assert_eq!(lines[2]["id"], 99);
}
