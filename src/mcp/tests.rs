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
    for (write, count) in [(false, 6), (true, 9)] {
        let reply = ready(write)
            .handle(
                json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
                &no_api,
            )
            .unwrap();
        let tools = reply["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), count);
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
