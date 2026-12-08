//! Sequential template execution; dependencies retain their own business logic.
use crate::{
    control::{Context, Intent, Outputs, reduce},
    run_endpoint::{Credentials, Endpoint, Outcome as RunOutcome, invoke},
    template::{self, MAX_INVOCATIONS, MAX_OPERATIONS, Node, StopOutcome, Template},
};
use serde::Serialize;
use serde_json::{Map, Value};
use std::{future::Future, pin::Pin};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    Completed,
    Failed,
    Blocked,
    Cancelled,
    Limit,
}
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ExecutionError {
    pub code: String,
    pub node_id: Option<String>,
}
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct Execution {
    pub template_id: String,
    pub outcome: Outcome,
    pub operations_completed: usize,
    pub invocations: usize,
    pub effects_uncertain: bool,
    #[serde(default,skip_serializing_if="Vec::is_empty")]
    pub report_refs: Vec<String>,
    pub outputs: Outputs,
    pub error: Option<ExecutionError>,
}

pub struct Dependencies<'a> {
    pub output_targets:&'a [mrc_discovery_protocol::output::Target],
    pub trace_id:mrc_discovery_protocol::TraceId,
    pub run_endpoint: Option<&'a Endpoint>,
    pub credentials: Option<&'a Credentials>,
}

fn contains_run(node: &Node) -> bool {
    match node {
        Node::Operation { .. } => true,
        Node::Sequence { steps, .. } => steps.iter().any(contains_run),
        Node::Branch { then, r#else, .. } => contains_run(then) || contains_run(r#else),
        Node::ForEach { body, .. } => contains_run(body),
        Node::Stop { .. } => false,
    }
}

/// Validate the captured definition and required composition before any effects.
/// Runtime failures are outcomes, not automatic retries or successful outputs.
pub async fn execute(
    template: &Template,
    bindings: &Map<String, Value>,
    dependencies: Dependencies<'_>,
    cancel: &CancellationToken,
) -> template::Result<Execution> {
    template::validate_template(template, bindings)?;
    if contains_run(&template.root) {
        dependencies
            .run_endpoint
            .ok_or(template::Error("run_endpoint_missing"))?
            .validate()
            .map_err(|e| template::Error(e.code))?;
        if dependencies
            .credentials
            .is_none_or(|c| c.access_token.is_empty())
        {
            return Err(template::Error("credentials_missing"));
        }
    }
    let mut driver = Driver {
        bindings,
        dependencies,
        cancel,
        execution: Execution {
            template_id: template.id.clone(),
            outcome: Outcome::Completed,
            operations_completed: 0,
            invocations: 0,
            effects_uncertain: false,
            report_refs:Vec::new(),
            outputs: Outputs::new(),
            error: None,
        },
    };
    let mut outputs = Outputs::new();
    driver.visit(&template.root, &mut outputs, None).await;
    driver.execution.outputs = outputs;
    Ok(driver.execution)
}

struct Driver<'a> {
    bindings: &'a Map<String, Value>,
    dependencies: Dependencies<'a>,
    cancel: &'a CancellationToken,
    execution: Execution,
}
impl Driver<'_> {
    fn stop(&mut self, outcome: Outcome, code: &str, node: &Node) {
        self.execution.outcome = outcome;
        self.execution.error = Some(ExecutionError {
            code: code.into(),
            node_id: Some(node.id().into()),
        });
    }

    fn visit<'a>(
        &'a mut self,
        node: &'a Node,
        outputs: &'a mut Outputs,
        item: Option<Value>,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        Box::pin(async move {
            if self.cancel.is_cancelled() {
                self.stop(Outcome::Cancelled, "cancelled", node);
                return;
            }
            let intents = match reduce(
                node,
                Context {
                    bindings: self.bindings,
                    outputs,
                    item: item.as_ref(),
                },
            ) {
                Ok(intents) => intents,
                Err(error) => {
                    let outcome = if error.0 == "iteration_limit" {
                        Outcome::Limit
                    } else {
                        Outcome::Failed
                    };
                    self.stop(outcome, error.0, node);
                    return;
                }
            };
            for intent in intents {
                if self.execution.outcome != Outcome::Completed {
                    break;
                }
                match intent {
                    Intent::Enter {
                        node,
                        item,
                        isolated,
                    } => {
                        if isolated {
                            self.visit(node, &mut outputs.clone(), item).await;
                        } else {
                            self.visit(node, outputs, item).await;
                        }
                    }
                    Intent::Stop { outcome, reason } => self.stop(
                        match outcome {
                            StopOutcome::Failed => Outcome::Failed,
                            StopOutcome::Blocked => Outcome::Blocked,
                        },
                        reason,
                        node,
                    ),
                    Intent::Execute { node, mut request } => {
                        request["trace_id"]=serde_json::json!(self.dependencies.trace_id);
                        request["output_targets"]=serde_json::json!(self.dependencies.output_targets);
                        request["result_delivery"]=serde_json::json!("stdout");
                        if self.execution.operations_completed >= MAX_OPERATIONS {
                            self.stop(Outcome::Limit, "operation_limit", node);
                            break;
                        }
                        if self.execution.invocations >= MAX_INVOCATIONS {
                            self.stop(Outcome::Limit, "invocation_limit", node);
                            break;
                        }
                        if self.cancel.is_cancelled() {
                            self.stop(Outcome::Cancelled, "cancelled", node);
                            break;
                        }
                        self.execution.invocations += 1;
                        let reply = invoke(
                            self.dependencies.run_endpoint.expect("validated endpoint"),
                            &request,
                            self.dependencies
                                .credentials
                                .expect("validated credentials"),
                            self.cancel,
                        )
                        .await;
                        match reply {
                            Ok(reply) => {
                                self.execution.report_refs.extend(reply.report_refs);
                                self.execution.effects_uncertain |= reply.effects_uncertain;
                                match reply.outcome {
                                    RunOutcome::Final => {
                                        outputs.insert(
                                            node.id().into(),
                                            Map::from_iter([("result".into(), reply.result)]),
                                        );
                                        self.execution.operations_completed += 1;
                                    }
                                    RunOutcome::Failed => {
                                        self.stop(Outcome::Failed, "run_failed", node)
                                    }
                                    RunOutcome::Cancelled => {
                                        self.stop(Outcome::Cancelled, "run_cancelled", node)
                                    }
                                    RunOutcome::Limit => {
                                        self.stop(Outcome::Limit, "run_limit", node)
                                    }
                                }
                            }
                            Err(error) => {
                                self.execution.report_refs.extend(error.report_refs);
                                self.execution.effects_uncertain |= error.effects_uncertain;
                                self.stop(
                                    if error.code == "cancelled" {
                                        Outcome::Cancelled
                                    } else {
                                        Outcome::Failed
                                    },
                                    error.code,
                                    node,
                                );
                            }
                        }
                    }
                }
            }
        })
    }
}
