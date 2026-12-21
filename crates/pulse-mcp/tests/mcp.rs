//! MCP framing against a real hub, in process (the socket hop is a line copy).

use pulse_core::Db;
use pulse_hub::{Hub, Store, tool_request};
use serde_json::{Value, json};

fn hub() -> Hub {
    let d = std::env::temp_dir().join(format!("pulse-mcp-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let (db, store) = (d.join("hub.db"), d.join("devices.db"));
    Hub::new(Db::open(&db).unwrap(), Store::open(&store).unwrap())
        .unwrap()
        .with_files(db, store)
}

#[test]
fn initialize_list_call_and_errors() {
    let h = hub();
    // Same path as the socket: request -> line -> reply line.
    let mut backend = |req: Value| -> Result<Value, String> {
        let line = tool_request(&h, &req.to_string());
        serde_json::from_str(&line.to_string()).map_err(|e| e.to_string())
    };
    let rpc = |id: i64, method: &str, params: Value| json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});

    let r = pulse_mcp::handle(
        &rpc(1, "initialize", json!({"protocolVersion":"2025-06-18"})),
        &mut backend,
    )
    .unwrap();
    assert_eq!(r["result"]["serverInfo"]["name"], "pulse");
    assert!(
        pulse_mcp::handle(
            &json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
            &mut backend
        )
        .is_none()
    );

    let r = pulse_mcp::handle(&rpc(2, "tools/list", json!({})), &mut backend).unwrap();
    let tools = r["result"]["tools"].as_array().unwrap();
    assert!(
        tools
            .iter()
            .any(|t| t["name"] == "pulse.query" && t["inputSchema"]["type"] == "object")
    );

    let r = pulse_mcp::handle(
        &rpc(
            3,
            "tools/call",
            json!({"name":"todos.add","arguments":{"title":"Stretch"}}),
        ),
        &mut backend,
    )
    .unwrap();
    assert_eq!(r["result"]["isError"], false, "{r}");
    assert_eq!(r["result"]["structuredContent"]["status"], "done");

    let r = pulse_mcp::handle(
        &rpc(
            4,
            "tools/call",
            json!({"name":"pulse.query","arguments":{"sql":"DELETE FROM wren_todos"}}),
        ),
        &mut backend,
    )
    .unwrap();
    assert_eq!(
        r["result"]["isError"], true,
        "a refused query is a tool error Wren can read"
    );

    let r = pulse_mcp::handle(&rpc(5, "nope", json!({})), &mut backend).unwrap();
    assert_eq!(r["error"]["code"], -32601);

    let mut down = |_: Value| -> Result<Value, String> { Err("connection refused".into()) };
    let r = pulse_mcp::handle(
        &rpc(6, "tools/call", json!({"name":"todos.list"})),
        &mut down,
    )
    .unwrap();
    assert_eq!(r["result"]["isError"], true);
}

/// A file over the hub's line limit arrives whole, in lines the hub takes, each sent once.
#[test]
fn big_files_go_in_pieces_and_oversized_calls_stay_here() {
    let d = std::env::temp_dir().join(format!("pulse-mcp-files-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let (db, store) = (d.join("hub.db"), d.join("devices.db"));
    let h = Hub::new(Db::open(&db).unwrap(), Store::open(&store).unwrap())
        .unwrap()
        .with_files(db, store);
    let mut lines = vec![];
    let mut backend = |req: Value| -> Result<Value, String> {
        let line = req.to_string();
        assert!(line.len() < 1 << 20, "{}", line.len());
        assert!(!lines.contains(&line), "sent twice");
        let r = tool_request(&h, &line);
        lines.push(line);
        Ok(r)
    };
    let call = |name: &str, args: Value| {
        json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
               "params":{"name":name,"arguments":args}})
    };
    // The worst case for JSON: every character is escaped to six.
    let nasty = "\u{1}é".repeat(300_000);
    let args = json!({"name":"a.txt","mime":"text/plain","text":nasty});
    let r = pulse_mcp::handle(&call("chat.send_file", args), &mut backend).unwrap();
    let sent = &r["result"]["structuredContent"];
    assert_eq!(sent["status"], "sent", "{r}");
    let stored = d.join("files").join(sent["file_id"].as_str().unwrap());
    assert_eq!(std::fs::read_to_string(stored).unwrap(), nasty);

    // Base64 with line breaks, as many tools write it: "abc" 200 000 times.
    let b64 = "YWJj\n".repeat(200_000);
    let args = json!({"name":"b.txt","mime":"text/plain","data":b64});
    let r = pulse_mcp::handle(&call("chat.send_file", args), &mut backend).unwrap();
    let id = r["result"]["structuredContent"]["file_id"]
        .as_str()
        .unwrap();
    let stored = std::fs::read_to_string(d.join("files").join(id)).unwrap();
    assert_eq!(stored, "abc".repeat(200_000));

    // Any other call that big is refused before the hub sees it.
    let title = json!({"title":"x".repeat(1 << 20)});
    let r = pulse_mcp::handle(&call("todos.add", title), &mut backend).unwrap();
    assert_eq!(r["result"]["isError"], true);

    // A lost reply ends it: nothing is sent again.
    let mut n = 0;
    let mut lost = |_: Value| -> Result<Value, String> {
        n += 1;
        Err("no reply in time; the call may still have taken effect".into())
    };
    let args = json!({"name":"b.txt","mime":"text/plain","data":b64});
    let r = pulse_mcp::handle(&call("chat.send_file", args), &mut lost).unwrap();
    assert_eq!((&r["result"]["isError"], n), (&json!(true), 1));
}
