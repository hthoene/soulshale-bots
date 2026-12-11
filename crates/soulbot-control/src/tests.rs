use std::sync::Arc;

use serde_json::{Value, json};
use tokio::sync::broadcast;

use crate::{Backend, event_matches, mcp, tools};

#[derive(Debug)]
struct Echo(broadcast::Sender<Arc<Value>>);

impl Backend for Echo {
    fn call(
        &self,
        method: &str,
        params: Value,
    ) -> impl Future<Output = Result<Value, String>> + Send {
        std::future::ready(match method {
            "fail" => Err("nope".into()),
            _ => Ok(json!({"method": method, "params": params})),
        })
    }

    fn subscribe(&self) -> broadcast::Receiver<Arc<Value>> {
        self.0.subscribe()
    }
}

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

#[test]
fn filters_events() {
    let e = json!({"bot": "a", "kind": "chat", "text": "Hello there"});
    assert!(event_matches(&e, &json!({})));
    assert!(event_matches(
        &e,
        &json!({"bot": "a", "kinds": ["chat"], "contains": "hello"})
    ));
    assert!(!event_matches(&e, &json!({"bot": "b"})));
    assert!(!event_matches(&e, &json!({"kinds": ["note"]})));
}

#[test]
fn mcp_lists_and_calls_tools() {
    let backend = Arc::new(Echo(broadcast::channel(4).0));
    rt().block_on(async {
        let init = mcp::handle(&backend, &json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26"}}), None).await.unwrap();
        assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
        let list = mcp::handle(&backend, &json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}), None).await.unwrap();
        assert_eq!(list["result"]["tools"].as_array().unwrap().len(), tools().len());
        let call = mcp::handle(&backend, &json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "status", "arguments": {"bot": "x"}}}), None).await.unwrap();
        assert_eq!(call["result"]["structuredContent"]["params"]["bot"], "x");
        let err = mcp::handle(&backend, &json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "fail"}}), None).await.unwrap();
        assert_eq!(err["result"]["isError"], true);
        assert!(mcp::handle(&backend, &json!({"jsonrpc": "2.0", "method": "notifications/initialized"}), None).await.is_none());
    });
}

#[test]
fn parses_http_requests() {
    rt().block_on(async {
        let raw = b"POST /rpc?bot=a%20b&kinds=chat HTTP/1.1\r\nContent-Length: 2\r\nOrigin: http://localhost:8080\r\n\r\n{}";
        let mut r = tokio::io::BufReader::new(&raw[..]);
        let req = crate::http::read_request(&mut r).await.unwrap();
        assert_eq!(req.path, "/rpc");
        assert_eq!(req.query[0], ("bot".to_owned(), "a b".to_owned()));
        assert_eq!(req.body, b"{}");
        assert_eq!(req.origin.as_deref(), Some("http://localhost:8080"));
    });
}

#[test]
fn tool_names_are_unique_and_schemas_are_objects() {
    let tools = tools();
    let mut names: Vec<&str> = tools.iter().map(|t| t.name).collect();
    names.sort_unstable();
    let n = names.len();
    names.dedup();
    assert_eq!(names.len(), n, "duplicate tool names");
    for t in &tools {
        assert_eq!(t.schema["type"], "object", "{}", t.name);
        for r in t.schema["required"].as_array().unwrap() {
            let key = r.as_str().unwrap();
            assert!(
                t.schema["properties"].get(key).is_some(),
                "{}: required {key} has no property",
                t.name
            );
        }
    }
}
