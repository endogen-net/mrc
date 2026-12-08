use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashSet;
use std::fmt;

pub const MAX_DEFINITION_BYTES: usize = 262_144;
pub const MAX_NODES: usize = 256;
pub const MAX_DEPTH: usize = 12;
pub const MAX_ITEMS: usize = 100;
pub const MAX_OPERATIONS: usize = 1000;
pub const MAX_INVOCATIONS: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(pub &'static str);
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for Error {}
pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Template {
    pub version: u32,
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub root: Node,
}

#[derive(Debug, Clone, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(tag = "kind", deny_unknown_fields)]
pub enum Node {
    #[serde(rename = "sequence")]
    Sequence { id: String, steps: Vec<Node> },
    #[serde(rename = "branch")]
    Branch {
        id: String,
        test: Condition,
        then: Box<Node>,
        r#else: Box<Node>,
    },
    #[serde(rename = "forEach")]
    ForEach {
        id: String,
        items: Expression,
        body: Box<Node>,
    },
    #[serde(rename = "operation")]
    Operation {
        id: String,
        op: Operation,
        request: Expression,
    },
    #[serde(rename = "stop")]
    Stop {
        id: String,
        outcome: StopOutcome,
        reason: String,
    },
}
#[derive(Debug, Clone, Deserialize, Serialize, schemars::JsonSchema)]
pub enum Operation {
    #[serde(rename = "run")]
    Run,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum StopOutcome {
    Failed,
    Blocked,
}

impl Node {
    pub fn id(&self) -> &str {
        match self {
            Self::Sequence { id, .. }
            | Self::Branch { id, .. }
            | Self::ForEach { id, .. }
            | Self::Operation { id, .. }
            | Self::Stop { id, .. } => id,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
pub enum Expression {
    Literal {
        value: Value,
    },
    Binding {
        name: String,
    },
    Output {
        operation: String,
        slot: String,
    },
    Item {
        path: Vec<Segment>,
    },
    Select {
        from: Box<Expression>,
        path: Vec<Segment>,
    },
}
#[derive(Debug, Clone, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(untagged)]
pub enum Segment {
    Key(String),
    Index(usize),
}
#[derive(Debug, Clone, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum Condition {
    Eq { left: Expression, right: Expression },
    All { conditions: Vec<Condition> },
}

fn check(ok: bool, code: &'static str) -> Result<()> {
    if ok { Ok(()) } else { Err(Error(code)) }
}
fn identifier(id: &str) -> bool {
    let b = id.as_bytes();
    !b.is_empty()
        && b.len() <= 64
        && b[0].is_ascii_alphabetic()
        && b.iter()
            .all(|c| c.is_ascii_alphanumeric() || *c == b'_' || *c == b'-')
}

/// Validate bytes before parsing, then lexical references before any effects.
pub fn parse_template(json: &[u8], bindings: &Map<String, Value>) -> Result<Template> {
    check(json.len() <= MAX_DEFINITION_BYTES, "definition_size")?;
    let template: Template = serde_json::from_slice(json).map_err(|_| Error("template_invalid"))?;
    validate_template(&template, bindings)?;
    Ok(template)
}
pub fn validate_template(template: &Template, bindings: &Map<String, Value>) -> Result<()> {
    check(
        serde_json::to_vec(template)
            .map_err(|_| Error("template_invalid"))?
            .len()
            <= MAX_DEFINITION_BYTES,
        "definition_size",
    )?;
    check(template.version == 1, "template_version")?;
    check(identifier(&template.id), "template_id")?;
    Validator {
        bindings,
        ids: HashSet::new(),
    }
    .node(&template.root, &mut HashSet::new(), false, 0)
}

struct Validator<'a> {
    bindings: &'a Map<String, Value>,
    ids: HashSet<String>,
}
impl Validator<'_> {
    fn node(
        &mut self,
        node: &Node,
        scope: &mut HashSet<String>,
        item: bool,
        depth: usize,
    ) -> Result<()> {
        check(depth <= MAX_DEPTH, "node_depth")?;
        check(identifier(node.id()), "node_id")?;
        check(self.ids.insert(node.id().to_owned()), "duplicate_id")?;
        check(self.ids.len() <= MAX_NODES, "node_limit")?;
        match node {
            Node::Sequence { steps, .. } => {
                for step in steps {
                    self.node(step, scope, item, depth + 1)?;
                }
            }
            Node::Branch {
                test, then, r#else, ..
            } => {
                self.condition(test, scope, item, 0)?;
                self.node(then, &mut scope.clone(), item, depth + 1)?;
                self.node(r#else, &mut scope.clone(), item, depth + 1)?;
            }
            Node::ForEach { items, body, .. } => {
                self.expression(items, scope, item, 0)?;
                self.node(body, &mut scope.clone(), true, depth + 1)?;
            }
            Node::Operation { id, request, .. } => {
                self.expression(request, scope, item, 0)?;
                scope.insert(id.clone());
            }
            Node::Stop { reason, .. } => check(identifier(reason), "stop_reason")?,
        }
        Ok(())
    }
    fn expression(
        &self,
        e: &Expression,
        scope: &HashSet<String>,
        item: bool,
        depth: usize,
    ) -> Result<()> {
        check(depth <= MAX_DEPTH, "expression_depth")?;
        match e {
            Expression::Literal { .. } => Ok(()),
            Expression::Binding { name } => {
                check(self.bindings.contains_key(name), "binding_missing")
            }
            Expression::Output { operation, slot } => check(
                slot == "result" && scope.contains(operation),
                "output_unavailable",
            ),
            Expression::Item { path } => {
                check(item, "item_outside_iteration")?;
                check(path.len() <= 16, "path_limit")
            }
            Expression::Select { from, path } => {
                check(path.len() <= 16, "path_limit")?;
                self.expression(from, scope, item, depth + 1)
            }
        }
    }
    fn condition(
        &self,
        c: &Condition,
        scope: &HashSet<String>,
        item: bool,
        depth: usize,
    ) -> Result<()> {
        check(depth <= MAX_DEPTH, "condition_depth")?;
        match c {
            Condition::Eq { left, right } => {
                self.expression(left, scope, item, 0)?;
                self.expression(right, scope, item, 0)
            }
            Condition::All { conditions } => {
                check(
                    !conditions.is_empty() && conditions.len() <= 16,
                    "condition_count",
                )?;
                for c in conditions {
                    self.condition(c, scope, item, depth + 1)?;
                }
                Ok(())
            }
        }
    }
}
