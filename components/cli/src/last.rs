//! Read only the latest State interaction. No prompt history, transcript cache,
//! evidence replay, or backend persistence is owned by the frontend.
use crate::{client, component_commands::Commands, failure::Failure, state_commands};
use mrc_wire_session::{goal::Goal, run, state};
use mrc_wire_provider::turn;
use protocol::validation::Validate;
use serde_json::Value;
#[cfg(test)]
use serde_json::json;
use std::path::Path;

#[derive(Debug, PartialEq)]
pub enum Last {
    NoState,
    Empty,
    InProgress,
    Unavailable,
    Failed(&'static str),
    Answer(String),
}
impl Last {
    pub fn into_answer(self,output_format:Option<turn::OutputFormat>)->mrc_wire_session::cli::LastAnswer {
        use mrc_wire_session::cli::LastAnswer as A;
        match self {
        Last::NoState=>A::NoState{},Last::Empty=>A::Empty{},Last::InProgress=>A::InProgress{},
        Last::Unavailable=>A::Unavailable{},Last::Failed(outcome)=>A::Failed{outcome:outcome.into()},
        Last::Answer(text)=>A::Answer{text,output_format},
    }}
}
/// Reuse normal answer presentation without settling or deduplicating live text.
pub fn render(answer:mrc_wire_session::cli::LastAnswer,options:presentation::Options)->presentation::content::Content {
    use mrc_wire_session::cli::LastAnswer as A;
    let notice=match answer {
        A::Answer{text,output_format}=>{
            let mut renderer=crate::text::Text::default();
            renderer.configure_presentation(options);renderer.set_output_format(output_format);
            return renderer.finish_styled(client::trace(),&[text],true);
        },
        A::NoState{}=>"No State history is configured for this Goal.\n".to_string(),
        A::Empty{}=>"No recorded interactions for this Goal.\n".to_string(),
        A::InProgress{}=>"Latest recorded interaction is still pending; no completed answer is recorded.\n".to_string(),
        A::Unavailable{}=>"Latest recorded interaction has no recoverable completed answer.\n".to_string(),
        A::Failed{outcome}=>format!("Latest interaction {outcome}; no completed answer is recorded.\n"),
    };
    presentation::content::Content::text(&notice,presentation::style::Style::default())
}
fn failed() -> Failure {
    Failure::new("dependency_error", false)
}
/// Setup owns profile interpretation. Reading history does not prepare a run,
/// resolve credentials, or load profile files directly in the CLI.
pub async fn read_display(directory:&Path,goal:&Goal,auth:&Path,setup_config:&Value)->Result<(Last,Option<turn::OutputFormat>),Failure> {
    let Some((endpoint, config)) = state_commands::resolve_configured(directory, goal, auth,setup_config).await? else {
        return Ok((Last::NoState,None));
    };
    read_state(&endpoint,config,&goal.definition.scope_id).await
}

/// Recover only the attached run, never a newer interaction or an older answer.
pub async fn read_for_run(
    directory: &Path,
    goal: &Goal,
    trace: protocol::TraceId,
    auth:&Path,
    setup_config:&Value,
) -> Result<Last, Failure> {
    Ok(read_for_run_display(directory,goal,trace,auth,setup_config).await?.0)
}
/// Both text and format come from the same recorded interaction, never the
/// viewer's selected schema. Older records without metadata remain plain text.
pub async fn read_for_run_display(directory:&Path,goal:&Goal,trace:protocol::TraceId,auth:&Path,setup_config:&Value)->Result<(Last,Option<turn::OutputFormat>),Failure>{
    let Some((endpoint, config))=state_commands::resolve_configured(directory,goal,auth,setup_config).await? else{return Ok((Last::NoState,None));};
    Ok(match latest_state(&endpoint,config,&goal.definition.scope_id).await? {
        Some(record) if matches_trace(&record,trace)=>{let format=recorded_format(&record)?;(project(record),format)},
        _=>(Last::Unavailable,None),
    })
}
/// On a fresh client attachment, find the exact departure trace even if a few
/// newer interactions completed during the absence. No general transcript replay.
/// Bound the recovery to the most recent 32 records in this Goal's State scope.
pub async fn read_detached_run_display(directory:&Path,goal:&Goal,trace:protocol::TraceId,auth:&Path,setup_config:&Value)->Result<(Last,Option<turn::OutputFormat>),Failure>{
    let Some((endpoint,config))=state_commands::resolve_configured(directory,goal,auth,setup_config).await? else{return Ok((Last::NoState,None));};
    let scope=&goal.definition.scope_id;
    let Some(head)=latest_state(&endpoint,config.clone(),scope).await? else{return Ok((Last::Unavailable,None));};
    let ordinal=head.ordinal.ok_or_else(failed)?;
    if matches_trace(&head,trace){let format=recorded_format(&head)?;return Ok((project(head),format));}
    for n in ((ordinal-31).max(1)..ordinal).rev(){
        if let Some(record)=record_at(&endpoint,&config,scope,n).await? {
            if matches_trace(&record,trace){let format=recorded_format(&record)?;return Ok((project(record),format));}
        }
    }
    Ok((Last::Unavailable,None))
}
fn recorded_format(record:&state::Interaction)->Result<Option<turn::OutputFormat>,Failure>{
    if record.response["refusal"]==true { return Ok(Some(turn::OutputFormat::Text)); }
    serde_json::from_value(record.execution.get("output_format").cloned().unwrap_or(Value::Null)).map_err(|_|failed())
}

fn matches_trace(record: &state::Interaction, trace: protocol::TraceId) -> bool {
    record
        .execution
        .get("trace_id")
        .and_then(|value| serde_json::from_value::<protocol::TraceId>(value.clone()).ok())
        == Some(trace)
}

/// Best-effort attachment context: never substitute another interaction's prompt.
/// Only the selected run's original user input is replayed, not execution evidence.
pub async fn running_prompt(
    directory: &Path,
    goal: &Goal,
    trace: protocol::TraceId,
    auth:&Path,
    setup_config:&Value,
) -> Result<Option<String>, Failure> {
    let Some((endpoint, config)) = state_commands::resolve_configured(directory, goal, auth,setup_config).await? else {
        return Ok(None);
    };
    let Some(record) = latest_state(&endpoint, config, &goal.definition.scope_id).await? else {
        return Ok(None);
    };
    Ok(prompt(record, trace))
}
fn prompt(record: state::Interaction, trace: protocol::TraceId) -> Option<String> {
    if !matches_trace(&record, trace) {
        return None;
    }
    let entries: Vec<turn::Entry> = serde_json::from_value(record.input).ok()?;
    let texts: Vec<_> = entries
        .into_iter()
        .filter_map(|entry| match entry {
            turn::Entry::Message { message } if matches!(message.role, turn::Role::User) => {
                Some(message.content)
            }
            _ => None,
        })
        .collect();
    let text = texts.join("\n\n");
    (!text.trim().is_empty()).then_some(text)
}
pub(crate) async fn state_call(
    endpoint: &Commands,
    config: &Value,
    operation: state::Operation,
) -> Result<Value, Failure> {
    call_operation(endpoint,config,&operation).await
}
pub(crate) async fn call_operation(endpoint:&Commands,config:&Value,operation:&state::Operation)->Result<Value,Failure> {
    operation.validate().map_err(|_| failed())?;
    let mut input = serde_json::to_value(operation).map_err(|_| failed())?;
    let operation = input
        .as_object_mut()
        .ok_or_else(failed)?
        .remove("op")
        .ok_or_else(failed)?;
    endpoint.call(operation.as_str().ok_or_else(failed)?, input, config.clone(), client::trace()).await
}
async fn read_state(endpoint: &Commands, config: Value, scope: &str) -> Result<(Last,Option<turn::OutputFormat>), Failure> {
    Ok(match latest_state(endpoint, config, scope).await? {
        Some(record) => {let format=recorded_format(&record)?;(project(record),format)},
        None => (Last::Empty,None),
    })
}
async fn latest_state(
    endpoint: &Commands,
    config: Value,
    scope: &str,
) -> Result<Option<state::Interaction>, Failure> {
    let value = state_call(
        endpoint,
        &config,
        state::Operation::HistoryIndex {
            actor: None,
            scope_id: scope.into(),
            after_ordinal: 0,
            through_ordinal: None,
            offset: None,
        },
    )
    .await?;
    let index: state::HistoryIndexResult = serde_json::from_value(value).map_err(|_| failed())?;
    if index.scope_id != scope || index.after_ordinal != 0 || index.through_ordinal < 0 {
        return Err(failed());
    }
    if index.count == 0 {
        return Ok(None);
    }
    if index.through_ordinal < 1 {
        return Err(failed());
    }
    // Pin the read to the observed head; one record, without detailed evidence.
    record_at(endpoint,&config,scope,index.through_ordinal).await?.map(Some).ok_or_else(failed)
}
async fn record_at(endpoint:&Commands,config:&Value,scope:&str,ordinal:i64)->Result<Option<state::Interaction>,Failure> {
    let value = state_call(
        endpoint,
        config,
        state::Operation::HistoryRead {
            actor: None,
            scope_id: scope.into(),
            after_ordinal: ordinal - 1,
            through_ordinal: Some(ordinal),
            limit: 1,
            include_evidence: false,
            projection: state::HistoryProjection::Full,
        },
    )
    .await?;
    let mut history: state::HistoryResult = serde_json::from_value(value).map_err(|_| failed())?;
    if history.scope_id != scope
        || history.through_ordinal != ordinal
        || history.entries.len() > 1
        || history.next_after_ordinal.is_some()
    {
        return Err(failed());
    }
    if history.entries.is_empty(){return Ok(None);}
    let record = history.entries.remove(0);
    record.validate().map_err(|_| failed())?;
    if record.scope_id.as_deref() != Some(scope) || record.ordinal != Some(ordinal) {
        return Err(failed());
    }
    Ok(Some(record))
}
fn project(record: state::Interaction) -> Last {
    if matches!(record.lifecycle, state::Lifecycle::Pending) {
        return Last::InProgress;
    }
    match record.outcome {
        Some(state::Outcome::Completed) => {}
        Some(state::Outcome::Failed) => return Last::Failed("failed"),
        Some(state::Outcome::Cancelled) => return Last::Failed("cancelled"),
        Some(state::Outcome::Limit) => return Last::Failed("limited"),
        _ => return Last::Unavailable,
    }
    let response: Result<run::RecordedResponse, _> = serde_json::from_value(record.response);
    match response {
        Ok(mut response) if response.validate().is_ok() && response.summary.status == "final" => {
            Last::Answer(
                response
                    .summary
                    .texts
                    .pop()
                    .expect("validated terminal answer"),
            )
        }
        _ => Last::Unavailable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use protocol::interfaces::invocation::Endpoint;
    fn record(outcome: &str) -> state::Interaction {
        serde_json::from_value(json!({"actor":{"kind":"user"},"id":"interaction","scope_id":"scope","ordinal":7,"input":[],"execution":{},"lifecycle":"settled","outcome":outcome,"conversation":[],"response":{
            "run_id":"11111111111111111111111111111111","output_delivery":"not_attempted","summary":{"version":1,"status":"final","texts":["commentary or earlier output","**terminal answer**"],"turns":2,"tool_calls_completed":0,"error":null,"effects_uncertain":false}
        },"legacy":null,"created_at":"now","finalized_at":"now","evidence":[]})).unwrap()
    }
    #[test]
    fn recorded_answer_format_is_interaction_scoped_and_old_records_stay_plain(){
        let mut r=record("completed");assert!(recorded_format(&r).unwrap().is_none());
        r.execution["output_format"]=json!({"type":"text"});assert!(matches!(recorded_format(&r).unwrap(),Some(turn::OutputFormat::Text)));
        r.execution["output_format"]=json!({"type":"json_schema","name":"verdict","strict":false,"schema":{"type":"object"}});
        assert!(matches!(recorded_format(&r).unwrap(),Some(turn::OutputFormat::JsonSchema{name,..}) if name=="verdict"));
        r.response["refusal"]=json!(true);
        assert!(matches!(recorded_format(&r).unwrap(),Some(turn::OutputFormat::Text)));
        r.response.as_object_mut().unwrap().remove("refusal");
        r.execution["output_format"]=json!({"type":"invalid"});assert!(recorded_format(&r).is_err());
    }
    fn prompt_record(trace: protocol::TraceId) -> state::Interaction {
        let mut record = record("completed");
        record.execution = json!({"trace_id":trace});
        record.input = json!([
            {"type":"message","message":{"role":"developer","content":"policy"}},
            {"type":"message","message":{"role":"user","content":"**Original prompt**"}},
            {"type":"message","message":{"role":"assistant","content":"commentary"}},
            {"type":"tool_result","id":"tool","output":"tool output"}
        ]);
        record
    }
    #[test]
    fn attached_prompt_requires_matching_trace_and_only_replays_user_input() {
        let trace = client::trace();
        assert_eq!(
            prompt(prompt_record(trace), trace),
            Some("**Original prompt**".into())
        );
        assert_eq!(prompt(prompt_record(trace), client::trace()), None);
        let mut missing = prompt_record(trace);
        missing.execution = json!({});
        assert_eq!(prompt(missing, trace), None);
    }
    #[test]
    fn missing_or_unsupported_input_does_not_break_attachment() {
        let trace = client::trace();
        for input in [
            Value::Null,
            json!([]),
            json!([{"type":"unknown"}]),
            json!([{"type":"message","message":{"role":"user","content":"  "}}]),
        ] {
            let mut record = prompt_record(trace);
            record.input = input;
            assert_eq!(prompt(record, trace), None);
        }
    }
    #[test]
    fn pending_and_just_settled_runs_both_retain_attachment_prompt() {
        let trace = client::trace();
        let mut record = prompt_record(trace);
        record.lifecycle = state::Lifecycle::Pending;
        record.outcome = None;
        record.response = Value::Null;
        record.finalized_at = None;
        assert_eq!(prompt(record, trace), Some("**Original prompt**".into()));
    }
    #[test]
    fn only_terminal_answer_is_replayed() {
        assert_eq!(
            project(record("completed")),
            Last::Answer("**terminal answer**".into())
        );
        let mut empty = record("completed");
        empty.response["summary"]["texts"] = json!(["earlier", ""]);
        assert_eq!(project(empty), Last::Answer(String::new()));
    }
    #[test]
    fn pending_failed_and_unsupported_do_not_become_answers() {
        assert_eq!(project(record("failed")), Last::Failed("failed"));
        assert_eq!(project(record("cancelled")), Last::Failed("cancelled"));
        assert_eq!(project(record("limit")), Last::Failed("limited"));
        let mut pending = record("completed");
        pending.lifecycle = state::Lifecycle::Pending;
        pending.response = Value::Null;
        assert_eq!(project(pending), Last::InProgress);
        let mut unsupported = record("completed");
        unsupported.response = json!({"summary":{"texts":["not the contract"]}});
        assert_eq!(project(unsupported), Last::Unavailable);
        let mut uncertain = record("completed");
        uncertain.response["summary"]["effects_uncertain"] = json!(true);
        assert_eq!(project(uncertain), Last::Unavailable);
    }
    async fn fixture(empty: bool, wrong_scope: bool) -> Result<Last, Failure> {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("state");
        let interaction = record("completed");
        std::fs::write(
            dir.path().join("record.json"),
            serde_json::to_vec(&interaction).unwrap(),
        )
        .unwrap();
        let program = r#"#!/usr/bin/python3
import json,sys,pathlib
r=json.loads(sys.stdin.readline()); i=r['input']
assert r['config']=={'database_path':'/configured/state.db'}
assert i['scope_id']=='scope'
empty=sys.argv[1]=='true'; wrong=sys.argv[2]=='true'
if r['operation']=='history_index':
 assert i=={'scope_id':'scope','after_ordinal':0,'through_ordinal':None,'offset':None}
 v={'scope_id':'wrong' if wrong else 'scope','after_ordinal':0,'through_ordinal':7,'count':0 if empty else 7,'entry':None}
else:
 assert r['operation']=='history_read'
 assert i=={'scope_id':'scope','after_ordinal':6,'through_ordinal':7,'limit':1,'include_evidence':False}
 v={'scope_id':'scope','entries':[json.loads(pathlib.Path(__file__).with_name('record.json').read_text())],'through_ordinal':7,'next_after_ordinal':None}
print(json.dumps({'protocol':'mrc-component','version':1,'trace_id':r['trace_id'],'request_id':r['request_id'],'result':v}))
"#;
        std::fs::write(&script, crate::test_discovery::advertise(program,
            &crate::test_discovery::state_discovery())).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        let endpoint = Endpoint {
            client:None, ssh:None, discovery:None, command:script,
            args:vec![empty.to_string(), wrong_scope.to_string()],
        };
        let commands = Commands::configured(endpoint, "mrc-state");
        read_state(&commands, json!({"database_path":"/configured/state.db"}), "scope").await.map(|(answer,_)|answer)
    }
    #[tokio::test]
    async fn history_read_is_pinned_and_omits_evidence() {
        assert_eq!(
            fixture(false, false).await.unwrap(),
            Last::Answer("**terminal answer**".into())
        );
    }
    #[tokio::test]
    async fn empty_history_does_not_read_a_record() {
        assert_eq!(fixture(true, false).await.unwrap(), Last::Empty);
    }
    #[tokio::test]
    async fn wrong_scope_is_rejected() {
        assert!(fixture(false, true).await.is_err());
    }
}
