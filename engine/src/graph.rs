use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet, VecDeque};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Graph {
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Node {
    pub id: String,
    pub label: String,
    #[serde(flatten)]
    pub kind: Kind,
    #[serde(default = "default_timeout")]
    pub timeout_ms: u64,
    #[serde(default)]
    pub retries: u8,
    #[serde(default)]
    pub x: f64,
    #[serde(default)]
    pub y: f64,
}

fn default_timeout() -> u64 {
    10_000
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", content = "config", rename_all = "snake_case")]
pub enum Kind {
    Manual,
    Webhook,
    Schedule {
        seconds: u32,
    },
    If {
        predicate: Predicate,
    },
    Transform {
        template: Value,
    },
    Filter {
        predicate: Predicate,
    },
    Delay {
        ms: u64,
    },
    Collect,
    Http {
        url: String,
        method: Method,
        body: Option<Value>,
    },
    Telegram {
        integration_id: String,
        message: Value,
    },
    Discord {
        integration_id: String,
        message: Value,
    },
    Email {
        integration_id: String,
        subject: Value,
        message: Value,
        to: Value,
    },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Method {
    Get,
    Post,
    Put,
    Patch,
    Delete,
    Head,
    Options,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Predicate {
    Exists { path: String },
    Equals { path: String, value: Value },
    NonEmptyString { path: String },
}

impl Predicate {
    pub fn matches(&self, input: &Value) -> bool {
        match self {
            Self::Exists { path } => input.pointer(path).is_some_and(|value| !value.is_null()),
            Self::Equals { path, value } => input.pointer(path) == Some(value),
            Self::NonEmptyString { path } => input
                .pointer(path)
                .and_then(Value::as_str)
                .is_some_and(|value| !value.trim().is_empty()),
        }
    }

    fn valid(&self) -> bool {
        let path = match self {
            Self::Exists { path } | Self::Equals { path, .. } | Self::NonEmptyString { path } => {
                path
            }
        };
        path.is_empty() || path.starts_with('/')
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub struct Edge {
    pub from: String,
    pub port: Port,
    pub to: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Port {
    Out,
    True,
    False,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataType {
    Json,
    Array,
    Object,
}

impl DataType {
    pub(crate) fn accepts(self, value: &Value) -> bool {
        match self {
            Self::Json => true,
            Self::Array => value.is_array(),
            Self::Object => value.is_object(),
        }
    }
}

impl Kind {
    pub fn trigger(&self) -> bool {
        matches!(self, Self::Manual | Self::Webhook | Self::Schedule { .. })
    }

    pub fn input(&self) -> Option<DataType> {
        match self {
            kind if kind.trigger() => None,
            Self::Filter { .. } => Some(DataType::Array),
            _ => Some(DataType::Json),
        }
    }

    pub fn output(&self, port: Port) -> Option<DataType> {
        match (self, port) {
            (Self::If { .. }, Port::True | Port::False) => Some(DataType::Json),
            (Self::If { .. }, _) => None,
            (Self::Filter { .. } | Self::Collect, Port::Out) => Some(DataType::Array),
            (Self::Transform { template }, Port::Out) if template.is_array() => {
                Some(DataType::Array)
            }
            (Self::Transform { template }, Port::Out)
                if template
                    .as_object()
                    .is_some_and(|fields| fields.len() != 1 || !fields.contains_key("$path")) =>
            {
                Some(DataType::Object)
            }
            (
                Self::Http { .. }
                | Self::Telegram { .. }
                | Self::Discord { .. }
                | Self::Email { .. },
                Port::Out,
            ) => Some(DataType::Object),
            (_, Port::Out) => Some(DataType::Json),
            _ => None,
        }
    }

    pub fn integration(&self) -> Option<(&str, &'static str)> {
        match self {
            Self::Telegram { integration_id, .. } => Some((integration_id, "telegram")),
            Self::Discord { integration_id, .. } => Some((integration_id, "discord")),
            Self::Email { integration_id, .. } => Some((integration_id, "email")),
            _ => None,
        }
    }
}

pub(crate) struct Plan {
    pub root: usize,
    pub incoming: Vec<Vec<usize>>,
    pub outgoing: Vec<Vec<usize>>,
    pub destinations: Vec<usize>,
}

impl Graph {
    pub fn validate(&self) -> Result<&Node, String> {
        self.plan().map(|plan| &self.nodes[plan.root])
    }

    pub(crate) fn plan(&self) -> Result<Plan, String> {
        if self.nodes.is_empty() || self.nodes.len() > 100 || self.edges.len() > 300 {
            return Err("Use 1–100 nodes and at most 300 connections".into());
        }
        let mut ids = HashMap::new();
        let mut root = None;
        for (index, node) in self.nodes.iter().enumerate() {
            if node.id.is_empty()
                || node.id.len() > 64
                || !node
                    .id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
                || ids.insert(node.id.as_str(), index).is_some()
            {
                return Err(
                    "Node identifiers must be unique and use letters, digits, _ or -".into(),
                );
            }
            if node.label.trim().is_empty()
                || node.label.len() > 180
                || !node.x.is_finite()
                || !node.y.is_finite()
                || !(10..=120_000).contains(&node.timeout_ms)
                || node.retries > 3
            {
                return Err(format!("Invalid settings for node {}", node.id));
            }
            if node.kind.trigger() && root.replace(index).is_some() {
                return Err("A workflow must have exactly one trigger".into());
            }
            match &node.kind {
                Kind::Schedule { seconds } if !(30..=2_592_000).contains(seconds) => {
                    return Err("Schedule interval must be 30–2592000 seconds".into());
                }
                Kind::Delay { ms } if *ms >= node.timeout_ms => {
                    return Err("Delay must be shorter than the node timeout".into());
                }
                Kind::If { predicate } | Kind::Filter { predicate } if !predicate.valid() => {
                    return Err("A JSON Pointer must be empty or start with /".into());
                }
                _ => {}
            }
        }
        let root = root.ok_or("A trigger is required")?;
        let mut incoming = vec![Vec::new(); self.nodes.len()];
        let mut outgoing = vec![Vec::new(); self.nodes.len()];
        let mut destinations = Vec::with_capacity(self.edges.len());
        let mut unique = HashSet::new();
        for (index, edge) in self.edges.iter().enumerate() {
            let from = *ids
                .get(edge.from.as_str())
                .ok_or("Connection source does not exist")?;
            let to = *ids
                .get(edge.to.as_str())
                .ok_or("Connection target does not exist")?;
            let output = self.nodes[from]
                .kind
                .output(edge.port)
                .ok_or("Invalid output port")?;
            let input = self.nodes[to]
                .kind
                .input()
                .ok_or("Triggers have no input port")?;
            if input != DataType::Json && output != DataType::Json && input != output {
                return Err("The connected port types are incompatible".into());
            }
            if !unique.insert(edge) {
                return Err("Duplicate connection".into());
            }
            outgoing[from].push(index);
            incoming[to].push(index);
            destinations.push(to);
        }
        for (index, node) in self.nodes.iter().enumerate() {
            let count = incoming[index].len();
            if index != root && count == 0 {
                return Err(format!("Connect node {} to the trigger", node.id));
            }
            if count > 1 && !matches!(node.kind, Kind::Collect) {
                return Err(format!(
                    "Use a Collect node to combine inputs for {}",
                    node.id
                ));
            }
        }
        let mut dependencies: Vec<_> = incoming.iter().map(Vec::len).collect();
        let mut ready = VecDeque::from([root]);
        let mut visited = 0;
        while let Some(node) = ready.pop_front() {
            visited += 1;
            for &edge in &outgoing[node] {
                let to = destinations[edge];
                dependencies[to] -= 1;
                if dependencies[to] == 0 {
                    ready.push_back(to);
                }
            }
        }
        if visited != self.nodes.len() {
            return Err("The workflow has a cycle".into());
        }
        Ok(Plan {
            root,
            incoming,
            outgoing,
            destinations,
        })
    }
}
