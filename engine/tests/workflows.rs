use relay_engine::{Actions, Event, Graph, Kind, Status, run};
use serde_json::{Value, json};
use std::sync::{
    Mutex,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct TestActions {
    active: AtomicUsize,
    peak: AtomicUsize,
    calls: AtomicUsize,
    fail_first: bool,
}

impl Actions for TestActions {
    async fn execute(&self, _: &Kind, input: &Value) -> Result<Value, String> {
        if self.calls.fetch_add(1, Ordering::Relaxed) == 0 && self.fail_first {
            return Err("Temporary failure".into());
        }
        let active = self.active.fetch_add(1, Ordering::Relaxed) + 1;
        self.peak.fetch_max(active, Ordering::Relaxed);
        tokio::time::sleep(Duration::from_millis(40)).await;
        self.active.fetch_sub(1, Ordering::Relaxed);
        Ok(json!({"received": input}))
    }
}

fn graph(nodes: Value, edges: Value) -> Graph {
    serde_json::from_value(json!({"nodes": nodes, "edges": edges})).unwrap()
}

fn node(id: &str, kind: &str, config: Value) -> Value {
    json!({"id": id, "label": id, "kind": kind, "config": config})
}

fn edge(from: &str, port: &str, to: &str) -> Value {
    json!({"from":from, "port":port, "to":to})
}

async fn run_graph(graph: &Graph, input: Value, actions: &TestActions) -> (Status, Vec<Event>) {
    let events = Mutex::new(Vec::new());
    let status = run(
        graph,
        input,
        2,
        &CancellationToken::new(),
        actions,
        |event| {
            events.lock().unwrap().push(event);
        },
    )
    .await
    .unwrap();
    (status, events.into_inner().unwrap())
}

#[tokio::test(start_paused = true)]
async fn webhook_validates_transforms_and_delivers() {
    let graph = graph(
        json!([
            node("hook", "webhook", Value::Null),
            node(
                "check",
                "if",
                json!({"predicate":{"op":"non_empty_string","path":"/order/id"}})
            ),
            node(
                "format",
                "transform",
                json!({"template":{"text":"Order {{ /order/id }}","total":{"$path":"/order/total"}}})
            ),
            node(
                "send",
                "telegram",
                json!({"integration_id":"demo","message":{"$path":"/text"}})
            ),
            node("reject", "transform", json!({"template":{"valid":false}}))
        ]),
        json!([
            edge("hook", "out", "check"),
            edge("check", "true", "format"),
            edge("format", "out", "send"),
            edge("check", "false", "reject")
        ]),
    );
    let actions = TestActions::default();
    let (status, events) =
        run_graph(&graph, json!({"order":{"id":"0012","total":15}}), &actions).await;
    assert_eq!(status, Status::Succeeded);
    assert!(
        events
            .iter()
            .any(|e| e.node_id == "reject" && e.status == Status::Skipped)
    );
    assert!(
        events.iter().any(
            |e| e.node_id == "send" && e.input == Some(json!({"text":"Order 0012","total":15}))
        )
    );
    let (_, events) = run_graph(&graph, json!({"order":{"id":" "}}), &actions).await;
    assert!(
        events
            .iter()
            .any(|e| e.node_id == "send" && e.status == Status::Skipped)
    );
    assert_eq!(actions.calls.load(Ordering::Relaxed), 1);
}

#[tokio::test(start_paused = true)]
async fn parallel_branches_have_a_limit_and_collect_in_edge_order() {
    let http = json!({"url":"https://example.org","method":"GET"});
    let graph = graph(
        json!([
            node("root", "manual", Value::Null),
            node("a", "http", http.clone()),
            node("b", "http", http.clone()),
            node("c", "http", http),
            node("join", "collect", Value::Null)
        ]),
        json!([
            edge("root", "out", "a"),
            edge("root", "out", "b"),
            edge("root", "out", "c"),
            edge("c", "out", "join"),
            edge("a", "out", "join"),
            edge("b", "out", "join")
        ]),
    );
    let actions = TestActions::default();
    let (status, events) = run_graph(&graph, json!(7), &actions).await;
    assert_eq!(status, Status::Succeeded);
    assert_eq!(actions.peak.load(Ordering::Relaxed), 2);
    assert_eq!(
        events.last().unwrap().output,
        Some(json!([{"received":7},{"received":7},{"received":7}]))
    );
}

#[test]
fn rejects_cycles_and_incompatible_ports() {
    let root = node("root", "manual", Value::Null);
    let transform = node("object", "transform", json!({"template":{"name":"test"}}));
    let filter = node(
        "filter",
        "filter",
        json!({"predicate":{"op":"exists","path":""}}),
    );
    assert!(
        graph(
            json!([root.clone(), transform, filter]),
            json!([
                edge("root", "out", "object"),
                edge("object", "out", "filter")
            ])
        )
        .validate()
        .unwrap_err()
        .contains("incompatible")
    );
    let collect = node("cycle", "collect", Value::Null);
    assert!(
        graph(
            json!([root, collect]),
            json!([edge("root", "out", "cycle"), edge("cycle", "out", "cycle")])
        )
        .validate()
        .unwrap_err()
        .contains("cycle")
    );
}

#[tokio::test(start_paused = true)]
async fn retries_and_times_out() {
    let mut action = node(
        "request",
        "http",
        json!({"url":"https://example.org","method":"GET"}),
    );
    action["retries"] = json!(1);
    let mut graph = graph(
        json!([node("root", "manual", Value::Null), action]),
        json!([edge("root", "out", "request")]),
    );
    let actions = TestActions {
        fail_first: true,
        ..Default::default()
    };
    let (status, events) = run_graph(&graph, Value::Null, &actions).await;
    assert_eq!(status, Status::Succeeded);
    assert!(events.iter().any(|e| e.status == Status::Retrying));
    assert_eq!(events.last().unwrap().attempt, 2);
    graph.nodes[1].timeout_ms = 10;
    let (status, events) = run_graph(&graph, Value::Null, &TestActions::default()).await;
    assert_eq!(status, Status::Failed);
    assert_eq!(
        events.last().unwrap().error.as_deref(),
        Some("Node timed out")
    );
}

#[tokio::test(start_paused = true)]
async fn cancellation_marks_pending_nodes() {
    let graph = graph(
        json!([
            node("root", "manual", Value::Null),
            node("wait", "delay", json!({"ms":4000}))
        ]),
        json!([edge("root", "out", "wait")]),
    );
    let cancel = CancellationToken::new();
    let events = Mutex::new(Vec::new());
    let result = run(
        &graph,
        Value::Null,
        1,
        &cancel,
        &TestActions::default(),
        |event| {
            if event.node_id == "wait" && event.status == Status::Running {
                cancel.cancel();
            }
            events.lock().unwrap().push(event);
        },
    )
    .await
    .unwrap();
    assert_eq!(result, Status::Cancelled);
    assert_eq!(
        events.into_inner().unwrap().last().unwrap().status,
        Status::Cancelled
    );
}

#[tokio::test]
async fn rejects_dynamic_inputs_with_the_wrong_type() {
    let graph = graph(
        json!([
            node("root", "manual", Value::Null),
            node(
                "filter",
                "filter",
                json!({"predicate":{"op":"exists","path":"/id"}})
            )
        ]),
        json!([edge("root", "out", "filter")]),
    );
    let (status, _) = run_graph(&graph, json!({"id":1}), &TestActions::default()).await;
    assert_eq!(status, Status::Failed);
    let (_, events) = run_graph(
        &graph,
        json!([{"id":1},{"id":null},{}]),
        &TestActions::default(),
    )
    .await;
    assert_eq!(events.last().unwrap().output, Some(json!([{"id":1}])));
}
