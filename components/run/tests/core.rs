use mrc_run::{core as interaction, core_contract::*};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
struct Model {
    index: usize,
    tool_round: bool,
}
impl Provider for Model {
    type Replay = ();
    async fn turn(
        &mut self,
        h: &mut [Entry<()>],
        _: &Settings,
        _: &CancellationToken,
    ) -> Result<Turn<()>, Failure> {
        self.index += 1;
        if self.tool_round && self.index == 1 {
            Ok(Turn {
                text: "checking".into(),
                calls: ["first", "second"]
                    .into_iter()
                    .map(|id| Call {
                        id: id.into(),
                        name: "exec".into(),
                        arguments: json!({}),
                    })
                    .collect(),
                replay: (),
            })
        } else {
            if self.tool_round {
                let results = h
                    .iter()
                    .filter_map(|e| match e {
                        Entry::ToolResult { id, output } => Some((id.as_str(), output.clone())),
                        _ => None,
                    })
                    .collect::<Vec<_>>();
                assert_eq!(results, vec![("first", json!(1)), ("second", json!(2))]);
            }
            Ok(Turn {
                text: "done".into(),
                calls: vec![],
                replay: (),
            })
        }
    }
}
struct Tools {
    calls: Vec<String>,
    fail: bool,
    cancel: bool,
}
impl ToolHost for Tools {
    async fn execute(&mut self, c: &Call, cancel: &CancellationToken) -> Result<Value, Failure> {
        assert_eq!(
            c.id,
            if self.calls.is_empty() {
                "first"
            } else {
                "second"
            }
        );
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        if self.fail {
            return Err(Failure::uncertain("tool_failed"));
        }
        self.calls.push(c.id.clone());
        if self.cancel {
            cancel.cancel();
        }
        Ok(json!(self.calls.len()))
    }
}
async fn run(
    round: bool,
    limit: usize,
    fail: bool,
    cancel: bool,
) -> (interaction::Outcome, Tools, Model) {
    let mut m = Model {
        index: 0,
        tool_round: round,
    };
    let mut t = Tools {
        calls: vec![],
        fail,
        cancel,
    };
    let o = interaction::run(
        &mut m,
        &mut t,
        vec![Message {
            role: Role::User,
            content: "hi".into(),
        }],
        Settings {
            model: "fake".into(),
            instructions:String::new(),reasoning_effort:protocol::interfaces::turn::Effort::None,reasoning_summary:protocol::interfaces::turn::ReasoningSummary::None,reasoning_context:protocol::interfaces::turn::ReasoningContext::CurrentTurn,reasoning_mode:None,text_verbosity:None,output_format:None,tool_choice:None, parallel_tool_calls: true,max_output_tokens:None,
        },
        limit,
        &CancellationToken::new(),
    )
    .await;
    (o, t, m)
}
#[tokio::test]
async fn plain_final() {
    let (o, t, m) = run(false, 3, false, false).await;
    assert_eq!(o.status, "final");
    assert_eq!(o.texts, ["done"]);
    assert!(t.calls.is_empty());
    assert_eq!(m.index, 1);
}
#[tokio::test]
async fn sequential_correlated_round_trip_with_text() {
    let (o, t, m) = run(true, 3, false, false).await;
    assert_eq!(o.status, "final");
    assert_eq!(o.texts, ["checking", "done"]);
    assert_eq!(t.calls, ["first", "second"]);
    assert_eq!(o.tool_calls_completed, 2);
    assert_eq!(m.index, 2);
}
#[tokio::test]
async fn limit_does_not_start_unconsumable_effects() {
    let (o, t, m) = run(true, 1, false, false).await;
    assert_eq!(o.status, "limit");
    assert!(t.calls.is_empty());
    assert_eq!(m.index, 1);
}
#[tokio::test]
async fn failure_stops_without_retry_or_next_call() {
    let (o, t, m) = run(true, 3, true, false).await;
    assert_eq!(o.status, "failed");
    assert!(o.effects_uncertain);
    assert!(t.calls.is_empty());
    assert_eq!(m.index, 1);
}
#[tokio::test]
async fn cancellation_between_calls_stops_next_effect() {
    let (o, t, m) = run(true, 3, false, true).await;
    assert_eq!(o.status, "cancelled");
    assert_eq!(t.calls, ["first"]);
    assert_eq!(m.index, 1);
}
#[tokio::test]
async fn previous_commentary_does_not_turn_empty_final_into_answer() {
    struct Empty(Model);
    impl Provider for Empty {
        type Replay = ();
        async fn turn(
            &mut self,
            h: &mut [Entry<()>],
            s: &Settings,
            c: &CancellationToken,
        ) -> Result<Turn<()>, Failure> {
            let mut t = self.0.turn(h, s, c).await?;
            if t.calls.is_empty() {
                t.text.clear();
            }
            Ok(t)
        }
    }
    let mut m = Empty(Model {
        index: 0,
        tool_round: true,
    });
    let mut t = Tools {
        calls: vec![],
        fail: false,
        cancel: false,
    };
    let o = interaction::run(
        &mut m,
        &mut t,
        vec![Message {
            role: Role::User,
            content: "hi".into(),
        }],
        Settings {
            model: "fake".into(),
            instructions:String::new(),reasoning_effort:protocol::interfaces::turn::Effort::None,reasoning_summary:protocol::interfaces::turn::ReasoningSummary::None,reasoning_context:protocol::interfaces::turn::ReasoningContext::CurrentTurn,reasoning_mode:None,text_verbosity:None,output_format:None,tool_choice:None, parallel_tool_calls: true,max_output_tokens:None,
        },
        3,
        &CancellationToken::new(),
    )
    .await;
    assert_eq!(o.status, "final");
    assert_eq!(o.error, None);
    assert_eq!(o.texts, ["checking", ""]);
}

#[derive(Default)]
struct Observations(Vec<Value>);
impl mrc_run::observation::Observer for Observations {
    fn emit(&mut self, event: mrc_run::observation::Event<'_>) {
        self.0.push(serde_json::to_value(event).unwrap());
    }
}
#[tokio::test]
async fn events_preserve_sequential_order_and_failure_location() {
    for fail in [false, true] {
        let mut model = Model {
            index: 0,
            tool_round: true,
        };
        let mut tools = Tools {
            calls: vec![],
            fail,
            cancel: false,
        };
        let mut observer = Observations::default();
        let out = interaction::run_observed(
            &mut model,
            &mut tools,
            vec![],
            Settings {
                model: "fake".into(),
                instructions:String::new(),reasoning_effort:protocol::interfaces::turn::Effort::None,reasoning_summary:protocol::interfaces::turn::ReasoningSummary::None,reasoning_context:protocol::interfaces::turn::ReasoningContext::CurrentTurn,reasoning_mode:None,text_verbosity:None,output_format:None,tool_choice:None, parallel_tool_calls: true,max_output_tokens:None,
            },
            3,
            &CancellationToken::new(),
            &mut observer,
        )
        .await;
        let names: Vec<_> = observer
            .0
            .iter()
            .map(|e| e["event"].as_str().unwrap())
            .collect();
        assert_eq!(observer.0[3], json!({"event":"tool_batch","turn":1,"tool_calls":2}));
        if fail {
            assert_eq!(names, ["workspace_started", "tools_discovering", "model_started", "tool_batch", "tool_started"]);
            let details = serde_json::to_value(out.error_details.unwrap()).unwrap();
            assert_eq!(details, json!({"stage":"tool", "turn":1, "tool_index":1}));
            assert!(out.effects_uncertain);
        } else {
            assert_eq!(
                names,
                [
                    "workspace_started",
                    "tools_discovering",
                    "model_started",
                    "tool_batch",
                    "tool_started",
                    "tool_completed",
                    "tool_started",
                    "tool_completed",
                    "workspace_started",
                    "tools_discovering",
                    "model_started"
                ]
            );
            assert_eq!(observer.0[6]["tool_index"], 2);
            assert_eq!(observer.0[10]["turn"], 2);
            assert!(out.error_details.is_none());
        }
    }
}
#[tokio::test]
async fn omitted_observations_do_not_stop_tool_effects() {
    let mut model = Model {
        index: 0,
        tool_round: true,
    };
    let mut tools = Tools {
        calls: vec![],
        fail: false,
        cancel: false,
    };
    let out = interaction::run_observed(
        &mut model,
        &mut tools,
        vec![],
        Settings {
            model: "fake".into(),
            instructions:String::new(),reasoning_effort:protocol::interfaces::turn::Effort::None,reasoning_summary:protocol::interfaces::turn::ReasoningSummary::None,reasoning_context:protocol::interfaces::turn::ReasoningContext::CurrentTurn,reasoning_mode:None,text_verbosity:None,output_format:None,tool_choice:None, parallel_tool_calls: true,max_output_tokens:None,
        },
        3,
        &CancellationToken::new(),
        &mut mrc_run::observation::Ignore,
    )
    .await;
    assert_eq!(out.status, "final");
    assert_eq!(model.index, 2);
    assert!(!tools.calls.is_empty());
}

#[tokio::test]
async fn settled_final_turn_survives_late_cancellation() {
    struct FinalModel;
    impl Provider for FinalModel {
        type Replay = ();
        async fn turn(
            &mut self,
            _: &mut [Entry<()>],
            _: &Settings,
            cancel: &CancellationToken,
        ) -> Result<Turn<()>, Failure> {
            cancel.cancel();
            Ok(Turn {
                text: "settled answer".into(),
                calls: vec![],
                replay: (),
            })
        }
    }
    let out = interaction::run(
        &mut FinalModel,
        &mut Tools {
            calls: vec![],
            fail: false,
            cancel: false,
        },
        vec![],
        Settings {
            model: "fixture".into(),
            instructions:String::new(),reasoning_effort:protocol::interfaces::turn::Effort::None,reasoning_summary:protocol::interfaces::turn::ReasoningSummary::None,reasoning_context:protocol::interfaces::turn::ReasoningContext::CurrentTurn,reasoning_mode:None,text_verbosity:None,output_format:None,tool_choice:None, parallel_tool_calls: true,max_output_tokens:None,
        },
        1,
        &CancellationToken::new(),
    )
    .await;
    assert_eq!(out.status, "final");
    assert_eq!(out.texts, ["settled answer"]);
    assert!(!out.effects_uncertain);
}

#[test]
fn uncertain_cancellation_is_failed_not_confirmed_cancelled() {
    let out = interaction::Outcome::failed(Failure::uncertain("cancelled"));
    assert_eq!(out.status, "failed");
    assert!(out.effects_uncertain);
}
