use crate::{Graph, Kind, Node, Port};
use futures::{StreamExt, stream::FuturesUnordered};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::VecDeque, future::Future, sync::Arc, time::Duration};
use tokio::{select, time};
use tokio_util::sync::CancellationToken;

pub trait Actions: Sync {
    fn execute(
        &self,
        kind: &Kind,
        input: &Value,
    ) -> impl Future<Output = Result<Value, String>> + Send;
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Running,
    Retrying,
    Succeeded,
    Failed,
    Skipped,
    Cancelled,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Retrying => "retrying",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Event {
    pub node_id: String,
    pub status: Status,
    pub attempt: u8,
    pub input: Option<Value>,
    pub output: Option<Value>,
    pub error: Option<String>,
    pub port: Option<Port>,
}

type Outcome = (Status, Option<(Port, Value)>);
type Payload = (Arc<Value>, usize);
const MAX_VALUE_BYTES: usize = 524_288;

pub async fn run<A: Actions, E: Fn(Event) + Sync>(
    graph: &Graph,
    input: Value,
    concurrency: usize,
    cancel: &CancellationToken,
    actions: &A,
    emit: E,
) -> Result<Status, String> {
    let plan = graph.plan()?;
    let input_size = input.to_string().len();
    if input_size > MAX_VALUE_BYTES {
        return Err("Run input exceeds 512 KiB".into());
    }
    let mut ready = VecDeque::from([(plan.root, Ok(Some((Arc::new(input), input_size))))]);
    let mut dependencies: Vec<_> = plan.incoming.iter().map(Vec::len).collect();
    let mut data = vec![None; graph.edges.len()];
    let mut settled = vec![false; graph.nodes.len()];
    let mut active = FuturesUnordered::new();
    let mut failed = false;
    while !active.is_empty() || !ready.is_empty() {
        while active.len() < concurrency.max(1) {
            let Some((index, input)) = ready.pop_front() else {
                break;
            };
            let node = &graph.nodes[index];
            let emit = &emit;
            active.push(async move {
                let outcome = match input {
                    Ok(Some((input, _))) => execute_node(node, &input, actions, emit, cancel).await,
                    Ok(None) => {
                        emit(event(node, Status::Skipped, 0));
                        (Status::Skipped, None)
                    }
                    Err(error) => {
                        emit(Event {
                            error: Some(error),
                            ..event(node, Status::Failed, 0)
                        });
                        (Status::Failed, None)
                    }
                };
                (index, outcome)
            });
        }

        let completed = select! {
            biased;
            _ = cancel.cancelled() => None,
            completed = active.next() => completed,
        };
        if cancel.is_cancelled() {
            for (index, node) in graph.nodes.iter().enumerate() {
                if !settled[index] {
                    emit(event(node, Status::Cancelled, 0));
                }
            }
            return Ok(Status::Cancelled);
        }
        let Some((index, (status, output))) = completed else {
            break;
        };
        settled[index] = true;
        failed |= status == Status::Failed;
        let output = output.map(|(port, value)| {
            let size = value.to_string().len();
            (port, (Arc::new(value), size))
        });
        for &edge in &plan.outgoing[index] {
            let target = plan.destinations[edge];
            if let Some((port, value)) = &output
                && *port == graph.edges[edge].port
            {
                data[edge] = Some(value.clone());
            }
            dependencies[target] -= 1;
            if dependencies[target] == 0 {
                let mut inputs = plan.incoming[target]
                    .iter()
                    .filter_map(|&edge| data[edge].take());
                let input = if matches!(graph.nodes[target].kind, Kind::Collect) {
                    collect(inputs)
                } else {
                    Ok(inputs.next())
                };
                ready.push_back((target, input));
            }
        }
    }
    Ok(if cancel.is_cancelled() {
        Status::Cancelled
    } else if failed {
        Status::Failed
    } else {
        Status::Succeeded
    })
}

fn collect(inputs: impl Iterator<Item = Payload>) -> Result<Option<Payload>, String> {
    let mut size = 2;
    let mut values = Vec::new();
    for (value, bytes) in inputs {
        size += bytes + usize::from(!values.is_empty());
        if size > MAX_VALUE_BYTES {
            return Err("Collected inputs exceed 512 KiB".into());
        }
        values.push(Arc::unwrap_or_clone(value));
    }
    Ok((!values.is_empty()).then(|| (Arc::new(Value::Array(values)), size)))
}

pub async fn debug<A: Actions>(
    node: &Node,
    input: Value,
    actions: &A,
    emit: impl Fn(Event) + Sync,
) {
    execute_node(node, &input, actions, &emit, &CancellationToken::new()).await;
}

fn event(node: &Node, status: Status, attempt: u8) -> Event {
    Event {
        node_id: node.id.clone(),
        status,
        attempt,
        input: None,
        output: None,
        error: None,
        port: None,
    }
}

async fn execute_node<A: Actions, E: Fn(Event) + Sync>(
    node: &Node,
    input: &Value,
    actions: &A,
    emit: &E,
    cancel: &CancellationToken,
) -> Outcome {
    let attempts = node.retries.clamp(0, 3) + 1;
    for attempt in 1..=attempts {
        if cancel.is_cancelled() {
            return (Status::Cancelled, None);
        }
        emit(Event {
            input: Some(input.clone()),
            ..event(node, Status::Running, attempt)
        });
        let result = select! {
            biased;
            _ = cancel.cancelled() => return (Status::Cancelled, None),
            result = time::timeout(
                Duration::from_millis(node.timeout_ms.clamp(10, 120_000)),
                evaluate(node, input, actions),
            ) => result.unwrap_or_else(|_| Err("Node timed out".into())),
        };
        match result {
            Ok((port, output)) => {
                emit(Event {
                    output: Some(output.clone()),
                    port: Some(port),
                    ..event(node, Status::Succeeded, attempt)
                });
                return (Status::Succeeded, Some((port, output)));
            }
            Err(error) => {
                let status = if attempt < attempts {
                    Status::Retrying
                } else {
                    Status::Failed
                };
                emit(Event {
                    error: Some(error),
                    ..event(node, status, attempt)
                });
                if status == Status::Failed {
                    return (status, None);
                }
                select! {
                    biased;
                    _ = cancel.cancelled() => return (Status::Cancelled, None),
                    _ = time::sleep(Duration::from_millis(200 * 2u64.pow(u32::from(attempt - 1)))) => {},
                }
            }
        }
    }
    (Status::Failed, None)
}

async fn evaluate<A: Actions>(
    node: &Node,
    input: &Value,
    actions: &A,
) -> Result<(Port, Value), String> {
    if node.kind.input().is_some_and(|kind| !kind.accepts(input)) {
        return Err("Input value does not match the port type".into());
    }
    let output = match &node.kind {
        Kind::If { predicate } => {
            let port = if predicate.matches(input) {
                Port::True
            } else {
                Port::False
            };
            return Ok((port, input.clone()));
        }
        Kind::Transform { template } => render(template, input)?,
        Kind::Filter { predicate } => {
            let values = input.as_array().ok_or("Filter requires an array")?;
            Value::Array(
                values
                    .iter()
                    .filter(|value| predicate.matches(value))
                    .cloned()
                    .collect(),
            )
        }
        Kind::Collect => {
            if !input.is_array() {
                return Err("Collect expects an array of input values".into());
            }
            input.clone()
        }
        Kind::Delay { ms } => {
            time::sleep(Duration::from_millis(*ms)).await;
            input.clone()
        }
        kind if kind.trigger() => input.clone(),
        kind => actions.execute(kind, input).await?,
    };
    if serde_json::to_vec(&output)
        .map_err(|_| "Cannot serialize output")?
        .len()
        > MAX_VALUE_BYTES
    {
        return Err("Node output exceeds 512 KiB".into());
    }
    Ok((Port::Out, output))
}

pub fn render(template: &Value, input: &Value) -> Result<Value, String> {
    let mut remaining = MAX_VALUE_BYTES;
    render_value(template, input, &mut remaining)
}

fn render_value(template: &Value, input: &Value, remaining: &mut usize) -> Result<Value, String> {
    fn reserve(remaining: &mut usize, bytes: usize) -> Result<(), String> {
        *remaining = remaining
            .checked_sub(bytes)
            .ok_or("Expanded JSON exceeds 512 KiB")?;
        Ok(())
    }

    reserve(remaining, 1)?;
    match template {
        Value::Object(fields) if fields.len() == 1 && fields.contains_key("$path") => {
            let path = fields["$path"]
                .as_str()
                .ok_or("$path must be a JSON Pointer string")?;
            let value = input
                .pointer(path)
                .ok_or("A JSON Pointer refers to a missing value")?;
            reserve(
                remaining,
                serde_json::to_vec(value)
                    .map_err(|_| "Cannot serialize value")?
                    .len(),
            )?;
            Ok(value.clone())
        }
        Value::Object(fields) => {
            let pairs = fields.iter().map(|(key, value)| {
                reserve(remaining, key.len())?;
                Ok((key.clone(), render_value(value, input, remaining)?))
            });
            Ok(Value::Object(pairs.collect::<Result<_, String>>()?))
        }
        Value::Array(values) => Ok(Value::Array(
            values
                .iter()
                .map(|value| render_value(value, input, remaining))
                .collect::<Result<_, _>>()?,
        )),
        Value::String(template) => {
            let mut rendered = String::new();
            let mut rest = template.as_str();
            while let Some((before, substitution)) = rest.split_once("{{") {
                let (path, tail) = substitution
                    .split_once("}}")
                    .ok_or("Unclosed JSON template placeholder")?;
                let value = input
                    .pointer(path.trim())
                    .ok_or("A template placeholder refers to a missing value")?;
                let replacement = value
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| value.to_string());
                reserve(remaining, before.len() + replacement.len())?;
                rendered.push_str(before);
                rendered.push_str(&replacement);
                rest = tail;
            }
            reserve(remaining, rest.len())?;
            rendered.push_str(rest);
            Ok(json!(rendered))
        }
        value => Ok(value.clone()),
    }
}
