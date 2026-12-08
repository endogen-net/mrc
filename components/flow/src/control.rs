//! Pure expression evaluation and structural intents. The driver owns effects.
use crate::template::{
    Condition, Error, Expression, MAX_ITEMS, Node, Result, Segment, StopOutcome,
};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

pub type Outputs = BTreeMap<String, Map<String, Value>>;
#[derive(Clone, Copy)]
pub struct Context<'a> {
    pub bindings: &'a Map<String, Value>,
    pub outputs: &'a Outputs,
    pub item: Option<&'a Value>,
}

fn select(value: &Value, path: &[Segment]) -> Result<Value> {
    let mut value = value;
    for segment in path {
        value = match segment {
            Segment::Key(key) => value.as_object().and_then(|v| v.get(key)),
            Segment::Index(index) => value.as_array().and_then(|v| v.get(*index)),
        }
        .ok_or(Error("selection_missing"))?;
    }
    Ok(value.clone())
}

pub fn resolve(expression: &Expression, context: Context<'_>) -> Result<Value> {
    match expression {
        Expression::Literal { value } => Ok(value.clone()),
        Expression::Binding { name } => context
            .bindings
            .get(name)
            .cloned()
            .ok_or(Error("binding_missing")),
        Expression::Output { operation, slot } => context
            .outputs
            .get(operation)
            .and_then(|v| v.get(slot))
            .cloned()
            .ok_or(Error("output_missing")),
        Expression::Item { path } => {
            select(context.item.ok_or(Error("item_outside_iteration"))?, path)
        }
        Expression::Select { from, path } => select(&resolve(from, context)?, path),
    }
}

pub fn evaluate(condition: &Condition, context: Context<'_>) -> Result<bool> {
    match condition {
        Condition::Eq { left, right } => {
            let left = resolve(left, context)?;
            let right = resolve(right, context)?;
            match (&left, &right) {
                (Value::String(a), Value::String(b)) => Ok(a == b),
                (Value::Bool(a), Value::Bool(b)) => Ok(a == b),
                (Value::Number(a), Value::Number(b)) => Ok(a == b || a.as_f64() == b.as_f64()),
                _ => Err(Error("condition_type")),
            }
        }
        Condition::All { conditions } => {
            // Do not short circuit: later invalid operands still fail plainly.
            let mut decision = true;
            for condition in conditions {
                decision &= evaluate(condition, context)?;
            }
            Ok(decision)
        }
    }
}

/// Each isolated enter starts from the enclosing outputs, not its sibling's
/// outputs. Sequence enters share outputs. The driver must apply these scopes.
#[derive(Debug)]
pub enum Intent<'a> {
    Enter {
        node: &'a Node,
        item: Option<Value>,
        isolated: bool,
    },
    Execute {
        node: &'a Node,
        request: Value,
    },
    Stop {
        outcome: StopOutcome,
        reason: &'a str,
    },
}

/// Call only after template validation. No processes, storage, or retries.
pub fn reduce<'a>(node: &'a Node, context: Context<'_>) -> Result<Vec<Intent<'a>>> {
    match node {
        Node::Sequence { steps, .. } => Ok(steps
            .iter()
            .map(|node| Intent::Enter {
                node,
                item: context.item.cloned(),
                isolated: false,
            })
            .collect()),
        Node::Branch {
            test, then, r#else, ..
        } => Ok(vec![Intent::Enter {
            node: if evaluate(test, context)? {
                then
            } else {
                r#else
            },
            item: context.item.cloned(),
            isolated: true,
        }]),
        Node::ForEach { items, body, .. } => {
            let items = resolve(items, context)?;
            let items = items.as_array().ok_or(Error("items_not_array"))?;
            if items.len() > MAX_ITEMS {
                return Err(Error("iteration_limit"));
            }
            Ok(items
                .iter()
                .map(|item| Intent::Enter {
                    node: body,
                    item: Some(item.clone()),
                    isolated: true,
                })
                .collect())
        }
        Node::Operation { request, .. } => {
            let request = resolve(request, context)?;
            let object = request.as_object().ok_or(Error("run_request_not_object"))?;
            if object
                .get("config")
                .and_then(Value::as_object)
                .is_some_and(|config| config.contains_key("credentials"))
            {
                return Err(Error("run_request_credentials"));
            }
            Ok(vec![Intent::Execute { node, request }])
        }
        Node::Stop {
            outcome, reason, ..
        } => Ok(vec![Intent::Stop {
            outcome: *outcome,
            reason,
        }]),
    }
}
