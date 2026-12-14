use mrc_run::{core, core_contract::*, control::Input};
use protocol::TraceId;
use mrc_wire_session::run::ControlMessage;
use serde_json::{Value, json};
use std::{cell::RefCell, rc::Rc};
use tokio_util::sync::CancellationToken;
fn msg(n: u8, text: &str) -> ControlMessage {
    ControlMessage {
        submission_id: format!("00000000-0000-4000-8000-{n:012}").parse().unwrap(),
        command: mrc_wire_session::run::RuntimeControl::Steering{text:text.into()},
    }
}
#[derive(Default)]
struct Queue {
    pending: Vec<ControlMessage>,
    acked: Vec<TraceId>,
    closed: bool,
    parked:Vec<Value>,
    resume_when_parked:bool,
    during_model: Vec<ControlMessage>,
    during_tool: Vec<ControlMessage>,
    after_finish: Vec<ControlMessage>,
    saw_finish: bool,
    cancel_on_first: bool,
}
struct Mail(Rc<RefCell<Queue>>);
impl Input for Mail {
    async fn read(
        &mut self,
        finish: bool,
        _: &CancellationToken,
    ) -> Result<Vec<ControlMessage>, Failure> {
        let mut q = self.0.borrow_mut();
        if !finish && q.saw_finish {
            let later=std::mem::take(&mut q.after_finish);
            q.pending.extend(later);
        }
        q.saw_finish |= finish;
        if finish && q.pending.is_empty() {
            q.closed = true;
        }
        Ok(q.pending.clone())
    }
    async fn position(&mut self,value:Value)->Result<(),Failure>{
        if value["paused"]==true{self.0.borrow_mut().parked.push(value);}
        Ok(())
    }
    async fn wait(&mut self,known:Vec<TraceId>,_:&CancellationToken)->Result<Vec<ControlMessage>,Failure>{
        let mut q=self.0.borrow_mut();
        assert!(q.resume_when_parked);
        assert!(q.pending.iter().all(|m|known.contains(&m.submission_id)));
        let mut resume=msg(13,"unused");
        resume.command=mrc_wire_session::run::RuntimeControl::Resume{};
        q.pending.push(resume);
        Ok(q.pending.clone())
    }
    async fn ack(&mut self, ids: Vec<TraceId>, _: &CancellationToken) -> Result<(), Failure> {
        let mut q = self.0.borrow_mut();
        q.pending.retain(|m| !ids.contains(&m.submission_id));
        q.acked.extend(ids);
        Ok(())
    }
}
struct Model {
    q: Rc<RefCell<Queue>>,
    turns: usize,
    tools: bool,
    inject: bool,
    seen: Vec<Vec<String>>,
    incorporated: Vec<String>,
    efforts: Vec<Effort>,
    changes: Vec<(TraceId,mrc_wire_session::run::RuntimeChange)>,
}
impl Provider for Model {
    type Replay = ();
    fn steering_input(&mut self, messages: Vec<Message>) {
        assert!(self.q.borrow().pending.is_empty());
        self.incorporated.extend(messages.into_iter().map(|m| m.content));
    }
    fn runtime_change(&mut self,id:TraceId,change:mrc_wire_session::run::RuntimeChange) {
        self.changes.push((id,change));
    }
    async fn turn(
        &mut self,
        h: &mut [Entry<()>],
        settings: &Settings,
        cancel: &CancellationToken,
    ) -> Result<Turn<()>, Failure> {
        self.turns += 1;
        self.efforts.push(settings.reasoning_effort.clone());
        if self.turns==1 {
            let later=std::mem::take(&mut self.q.borrow_mut().during_model);
            self.q.borrow_mut().pending.extend(later);
            if self.q.borrow().cancel_on_first {cancel.cancel();}
        }
        self.seen.push(
            h.iter()
                .map(|e| match e {
                    Entry::Message(m) => m.content.clone(),
                    Entry::Turn(_) => "turn".into(),
                    Entry::ToolResult { id, .. } | Entry::PendingRecall { id, .. } => id.clone(),
                })
                .collect(),
        );
        if self.turns == 1 && self.inject {
            self.q
                .borrow_mut()
                .pending
                .extend([msg(2, "first steering"), msg(3, "second steering")]);
        }
        let calls = if self.tools && self.turns == 1 {
            vec![
                Call {
                    id: "tool-a".into(),
                    name: "test".into(),
                    arguments: json!({}),
                },
                Call {
                    id: "tool-b".into(),
                    name: "test".into(),
                    arguments: json!({}),
                },
            ]
        } else {
            vec![]
        };
        Ok(Turn {
            text: format!("answer {}", self.turns),
            calls,
            replay: (),
        })
    }
}
struct Tools {
    q: Rc<RefCell<Queue>>,
    inject: bool,
    calls: usize,
}
impl ToolHost for Tools {
    async fn execute(&mut self, _: &Call, _: &CancellationToken) -> Result<Value, Failure> {
        self.calls += 1;
        if self.calls==1 {
            let later=std::mem::take(&mut self.q.borrow_mut().during_tool);
            self.q.borrow_mut().pending.extend(later);
        }
        if self.inject && self.calls == 1 {
            self.q.borrow_mut().pending.push(msg(4, "tool steering"));
        }
        Ok(json!({"ok":true}))
    }
}
fn settings() -> Settings {
    serde_json::from_value(json!({"model":"test","instructions":"","reasoning_effort":"none","reasoning_summary":"none","reasoning_context":"current_turn"})).unwrap()
}
async fn run(
    q: Rc<RefCell<Queue>>,
    tools: bool,
    inject: bool,
    max: usize,
    recorder: &mut impl Recorder<()>,
) -> (core::Outcome, Model, Tools, Vec<Entry<()>>) {
    let mut model = Model {
        q: q.clone(),
        turns: 0,
        tools,
        inject,
        seen: vec![],
        incorporated: vec![],
        efforts: vec![],
        changes: vec![],
    };
    let mut host = Tools {
        q: q.clone(),
        inject: tools,
        calls: 0,
    };
    let mut h = vec![Entry::Message(Message {
        role: Role::User,
        content: "original".into(),
    })];
    let out = core::run_session_controlled(
        &mut model,
        &mut host,
        &mut h,
        settings(),
        core::Limits {
            max_turns: Some(max),
            max_tool_calls: Some(10),
        },
        &CancellationToken::new(),
        &mut mrc_run::observation::Ignore,
        &mut *recorder,
        &mut Mail(q),
    )
    .await;
    (out, model, host, h)
}
#[tokio::test]
async fn pause_between_tools_preserves_pending_steering_and_call_order(){
    let mut pause=msg(12,"unused");
    pause.command=mrc_wire_session::run::RuntimeControl::Pause{};
    let q=Rc::new(RefCell::new(Queue{during_tool:vec![pause],resume_when_parked:true,..Default::default()}));
    let (out,model,tools,_)=run(q.clone(),true,false,4,&mut Stateless).await;
    assert_eq!(out.status,"final");
    assert_eq!(tools.calls,2);
    assert_eq!(q.borrow().parked.len(),1);
    assert_eq!(q.borrow().parked[0]["dispatched"],1);
    assert_eq!(q.borrow().parked[0]["call_number"],2);
    assert_eq!(model.incorporated,vec!["tool steering".to_owned()]);
}
#[tokio::test]
async fn preparation_queue_is_applied_in_order_before_first_model() {
    let q = Rc::new(RefCell::new(Queue {
        pending: vec![msg(1, "prepared steering"), msg(2, "another")],
        ..Default::default()
    }));
    let (o, m, _, _) = run(q.clone(), false, false, 3, &mut Stateless).await;
    assert_eq!(o.status, "final");
    assert_eq!(m.seen[0], vec!["original", "prepared steering", "another"]);
    assert_eq!(m.incorporated, vec!["prepared steering", "another"]);
    assert_eq!(q.borrow().acked.len(), 2);
    assert!(q.borrow().closed);
}
#[tokio::test]
async fn final_answer_with_pending_input_runs_again_and_never_loses_it() {
    let q = Rc::new(RefCell::new(Queue::default()));
    let (o, m, _, _) = run(q.clone(), false, true, 3, &mut Stateless).await;
    assert_eq!(o.turns, 2);
    assert_eq!(
        m.seen[1],
        vec!["original", "turn", "first steering", "second steering"]
    );
    assert!(q.borrow().pending.is_empty());
    assert!(q.borrow().closed);
}
#[tokio::test]
async fn tools_finish_whole_batch_before_steering() {
    let q = Rc::new(RefCell::new(Queue::default()));
    let (o, m, t, _) = run(q.clone(), true, false, 3, &mut Stateless).await;
    assert_eq!(o.status, "final");
    assert_eq!(t.calls, 2);
    assert_eq!(
        m.seen[1],
        vec!["original", "turn", "tool-a", "tool-b", "tool steering"]
    );
}
struct Broken;
impl Recorder<()> for Broken {
    async fn checkpoint(
        &mut self,
        h: &[Entry<()>],
        _: &[Value],
        _: &[Value],
        _: &[mrc_run::protocol::TurnArtifact],
    ) -> Result<(), Failure> {
        if h.len() > 1 {
            Err(Failure::new("recording_failed"))
        } else {
            Ok(())
        }
    }
}
#[tokio::test]
async fn persistence_failure_does_not_acknowledge_steering() {
    let q = Rc::new(RefCell::new(Queue {
        pending: vec![msg(1, "save first")],
        ..Default::default()
    }));
    let (o, m, _, _) = run(q.clone(), false, false, 3, &mut Broken).await;
    assert_eq!(o.error, Some("recording_failed"));
    assert_eq!(m.turns, 0);
    assert!(m.incorporated.is_empty());
    assert_eq!(q.borrow().pending.len(), 1);
    assert!(q.borrow().acked.is_empty());
}
#[tokio::test]
async fn turn_budget_keeps_unapplied_input_recoverable() {
    let q = Rc::new(RefCell::new(Queue::default()));
    let (o, m, _, _) = run(q.clone(), false, true, 1, &mut Stateless).await;
    assert_eq!(m.turns, 1);
    assert!(m.incorporated.is_empty());
    assert_eq!(o.status, "final");
    assert_eq!(q.borrow().pending.len(), 2);
    assert!(q.borrow().acked.is_empty());
}

fn effort_msg(n:u8,effort:Effort)->ControlMessage {
    ControlMessage{submission_id:msg(n,"unused").submission_id,command:mrc_wire_session::run::RuntimeControl::SetReasoningEffort{effort}}
}
#[tokio::test]
async fn reasoning_changes_coalesce_and_do_not_enter_conversation_history() {
    let q=Rc::new(RefCell::new(Queue{pending:vec![effort_msg(1,Effort::Low),effort_msg(2,Effort::High)],..Default::default()}));
    let (o,m,_,h)=run(q.clone(),false,false,3,&mut Stateless).await;
    assert_eq!(o.status,"final");
    assert_eq!(m.efforts,vec![Effort::High]);
    assert_eq!(m.changes,vec![(msg(2,"unused").submission_id,mrc_wire_session::run::RuntimeChange::ReasoningEffort{previous:Effort::None,effort:Effort::High})]);
    assert!(m.incorporated.is_empty());
    assert_eq!(h.len(),2); // original message and model reply, no synthetic input
    assert_eq!(q.borrow().acked.len(),2);
}
#[tokio::test]
async fn reasoning_during_model_and_tools_affects_only_next_invocation() {
    let q=Rc::new(RefCell::new(Queue{during_model:vec![effort_msg(5,Effort::Low)],during_tool:vec![effort_msg(6,Effort::High)],..Default::default()}));
    let (o,m,_,_)=run(q,false,false,3,&mut Stateless).await;
    assert_eq!(o.turns,1); // settings alone cannot extend a final answer
    assert_eq!(m.efforts,vec![Effort::None]);
    assert!(m.changes.is_empty());

    let q=Rc::new(RefCell::new(Queue{during_model:vec![effort_msg(5,Effort::Low)],during_tool:vec![effort_msg(6,Effort::High)],..Default::default()}));
    let (o,m,_,_)=run(q,true,false,3,&mut Stateless).await;
    assert_eq!(o.turns,2);
    assert_eq!(m.efforts,vec![Effort::None,Effort::High]);
    assert_eq!(m.changes.len(),1);
    assert_eq!(m.changes[0].0,msg(6,"unused").submission_id);
}
#[tokio::test]
async fn settings_only_at_final_are_consumed_without_application_or_extra_turn() {
    let q=Rc::new(RefCell::new(Queue{during_model:vec![effort_msg(5,Effort::High)],..Default::default()}));
    let (o,m,_,_)=run(q.clone(),false,false,3,&mut Stateless).await;
    assert_eq!(o.status,"final");assert_eq!(o.turns,1);
    assert!(m.changes.is_empty());
    assert!(q.borrow().closed);assert!(q.borrow().pending.is_empty());
    assert_eq!(q.borrow().acked,vec![msg(5,"unused").submission_id]);
}
#[tokio::test]
async fn final_steering_keeps_settings_until_next_boundary_and_latest_wins() {
    let q=Rc::new(RefCell::new(Queue{during_model:vec![msg(5,"continue"),effort_msg(6,Effort::High)],after_finish:vec![effort_msg(7,Effort::Low)],..Default::default()}));
    let (o,m,_,_)=run(q,false,false,3,&mut Stateless).await;
    assert_eq!(o.turns,2);assert_eq!(m.efforts,vec![Effort::None,Effort::Low]);
    assert_eq!(m.changes.len(),1);
    assert_eq!(m.changes[0].1,mrc_wire_session::run::RuntimeChange::ReasoningEffort{previous:Effort::None,effort:Effort::Low});
}
#[tokio::test]
async fn unchanged_effort_has_no_change_event() {
    let q=Rc::new(RefCell::new(Queue{pending:vec![effort_msg(1,Effort::High),effort_msg(2,Effort::None)],..Default::default()}));
    let (_,m,_,_)=run(q.clone(),false,false,3,&mut Stateless).await;
    assert_eq!(m.efforts,vec![Effort::None]);assert!(m.changes.is_empty());assert_eq!(q.borrow().acked.len(),2);
}
#[tokio::test]
async fn cancellation_and_turn_limit_never_claim_unused_changes() {
    for cancel in [false,true] {
        let q=Rc::new(RefCell::new(Queue{during_model:vec![effort_msg(5,Effort::High)],cancel_on_first:cancel,..Default::default()}));
        let (_,m,_,_)=run(q,true,false,1,&mut Stateless).await;
        assert_eq!(m.efforts,vec![Effort::None]);assert!(m.changes.is_empty());
    }
}

// The model selects settings as ordinary calls in the same batch as useful work.
// Run dispatches the work externally and consumes the effort choice locally.
#[tokio::test]
async fn model_selected_effort_round_trips_with_other_tool_results() {
    struct AdaptiveModel {
        efforts: Vec<Effort>,
        setting_first: bool,
    }
    impl Provider for AdaptiveModel {
        type Replay = usize;
        async fn turn(&mut self, history: &mut [Entry<usize>], settings: &Settings, _: &CancellationToken) -> Result<Turn<usize>, Failure> {
            let index = self.efforts.len();
            self.efforts.push(settings.reasoning_effort.clone());
            assert_eq!(history.iter().filter(|e| matches!(e, Entry::Turn(_))).count(), index);
            let results: Vec<_> = history.iter().filter_map(|e| match e {
                Entry::ToolResult { id, output } => Some((id, output)), _ => None,
            }).collect();
            assert_eq!(results.len(), index * 2);
            if index > 0 {
                let requested = if index == 1 { "xhigh" } else { "medium" };
                assert!(results.iter().any(|(id, value)| **id == format!("setting-{index}")
                    && value["type"] == "reasoning_requested"
                    && value["submission_id"].is_string()
                    && value["effort"] == requested));
                assert!(results.iter().any(|(id, value)| **id == format!("work-{index}") && value["data"] == "tool result"));
            }
            let calls = if index < 2 {
                let effort = if index == 0 { Effort::Xhigh } else { Effort::Medium };
                let setting = Call { id: format!("setting-{}", index + 1), name: "set_reasoning_effort".into(), arguments: json!({"effort":effort}) };
                let work = Call { id: format!("work-{}", index + 1), name: "useful_work".into(), arguments: json!({}) };
                if self.setting_first { vec![setting, work] } else { vec![work, setting] }
            } else { vec![] };
            Ok(Turn { text: if index == 2 { "done".into() } else { String::new() }, calls, replay: index })
        }
    }
    struct AdaptiveTools {
        enabled: bool,
        manual: Option<Rc<RefCell<Queue>>>,
    }
    impl ToolHost for AdaptiveTools {
        fn dynamic_reasoning(&self) -> bool { self.enabled }
        async fn prepare_calls(&mut self, calls: &[Call], _: &CancellationToken) -> Result<(), Failure> {
            assert_eq!(calls.len(), 1);
            assert_eq!(calls[0].name, "useful_work");
            Ok(())
        }
        async fn execute(&mut self, call: &Call, _: &CancellationToken) -> Result<Value, Failure> {
            assert_eq!(call.name, "useful_work");
            if let Some(q) = self.manual.take() {
                q.borrow_mut().pending.push(effort_msg(9, Effort::Low));
            }
            Ok(json!({"data":"tool result"}))
        }
    }
    for (enabled, setting_first, manual) in [
        (true, false, false), (true, true, false), (true, false, true), (false, false, false),
    ] {
        let q = Rc::new(RefCell::new(Queue::default()));
        let mut model = AdaptiveModel { efforts: vec![], setting_first };
        let mut tools = AdaptiveTools { enabled, manual: manual.then(|| q.clone()) };
        let mut initial = settings();
        initial.reasoning_effort = Effort::Medium;
        let mut history = vec![Entry::Message(Message { role: Role::User, content: "work".into() })];
        let out = core::run_session_controlled(&mut model, &mut tools, &mut history, initial.clone(),
            core::Limits { max_turns: Some(5), max_tool_calls: Some(8) }, &CancellationToken::new(),
            &mut mrc_run::observation::Ignore, &mut Stateless, &mut Mail(q.clone())).await;
        if !enabled {
            // A disabled call after a valid one rejects the whole batch before dispatch.
            assert_eq!(out.error, Some("unknown_tool"));
            assert_eq!(out.tool_calls_completed, 0);
            assert_eq!(model.efforts, vec![Effort::Medium]);
            continue;
        }
        assert_eq!(out.status, "final");
        assert_eq!(out.turns, 3);
        assert_eq!(out.tool_calls_completed, 4);
        let next = if manual { Effort::Low } else { Effort::Xhigh };
        assert_eq!(model.efforts, vec![Effort::Medium, next, Effort::Medium]);
        assert_eq!(initial.reasoning_effort, Effort::Medium);
        assert_eq!(q.borrow().acked.len(), usize::from(manual));
    }
}
