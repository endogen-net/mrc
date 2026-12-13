//! Run-owned receipt sequencing through the selected State executable. No private DB access.
use crate::{core, core_contract::{Entry, Failure, Recorder}, protocol::{TurnArtifact}, transport};
use serde::Serialize;
use serde_json::{Value,json};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

const STATE_BOUND:usize=128*1024*1024;
pub use ::mrc_wire_session::run::{RecordingConfig as Config, Scope};
#[derive(Clone, Serialize)]
pub struct Status {
    pub interaction_id:Option<String>,
    pub conversation_count:usize,
    pub evidence_count:usize,
    pub settlement_confirmed:bool,
    pub failed:bool,
    pub unrecorded_conversation_count:usize,
    pub unrecorded_evidence_count:usize,
    pub failure_stage:Option<&'static str>,
}
pub struct Recording {
    trace_id: ::protocol::correlation::TraceId,
    config:Option<Config>,
    output_targets:Vec<protocol::output::Target>,
    pub status:Option<Status>,
    history_count:usize,
    steering_after:Option<usize>,
    pub workdir:Option<String>,
    reported:std::collections::BTreeSet<String>,
    // These are indices in the append-only live history. A pending recall
    // must not delay persistence of unrelated tool results or steering.
    pending_recalls:Vec<usize>,
    model_count:usize,
    execution_count:usize,
    artifacts:Value,
    sequence:usize,
    // A rejected append leaves the acknowledged counts usable; an uncertain write does not.
    write_uncertain:bool,
}
impl Recording {
    pub fn new(config:Option<Config>, supplied_history_count:usize, trace_id: ::protocol::correlation::TraceId, output_targets:Vec<protocol::output::Target>) -> Self {
        let status=config.as_ref().map(|_|Status {interaction_id:None,conversation_count:0,evidence_count:0,settlement_confirmed:false,failed:false,unrecorded_conversation_count:0,unrecorded_evidence_count:0,failure_stage:None});
        Self { trace_id,output_targets,config,status,pending_recalls:Vec::new(),history_count:supplied_history_count,steering_after:None,workdir:None,reported:Default::default(),model_count:0,execution_count:0,artifacts:json!([]),sequence:0,write_uncertain:false }
    }
    fn scope_id(&self)->Option<&str> {
        match &self.config.as_ref().expect("selected recording").scope { Scope::Scoped {scope_id,..}=>Some(scope_id),Scope::Standalone=>None }
    }
    async fn request(&mut self,operation:&str,input:Value,expected:Value)->Result<Value,Failure> {
        let config=self.config.as_ref().expect("selected recording");
        self.sequence+=1;
        let request_id=mrc_reporting::fresh_id();
        let mut input=json!({"trace_id":self.trace_id,"output_targets":self.output_targets,"protocol":"mrc-component","version":1,"operation":operation,"input":input,
            "config":{"database_path":config.database_path,"busy_timeout_ms":config.busy_timeout_ms},"request_id":request_id});
        if self.scope_id().is_none() {input["input"].as_object_mut().unwrap().remove("scope_id");}
        ::mrc_wire_session::state::Request::parse(input.clone()).map_err(|_|Failure::new("recording_encode_failed"))?;
        let mut bytes=serde_json::to_vec(&input).map_err(|_|Failure::new("recording_encode_failed"))?;
        if bytes.len()>STATE_BOUND {return Err(Failure::new("recording_limit"));}
        bytes.push(b'\n');
        // Required receipt/settlement attempts survive interaction cancellation, but
        // have their own finite budget. No retry and no channel inheritance.
        let cap=transport::invoke_bounded(&config.state_endpoint,bytes,Duration::from_secs(config.timeout_seconds),&CancellationToken::new(),STATE_BOUND+1).await
            .map_err(|f|Failure {code:"recording_failed",..f})?;
    let links=crate::dependency_records::Links::observed(&cap.observed_reports);
    let invalid=|check:&str,comparison:Value| {
        let context=mrc_reporting::Reporter::new("mrc-run",env!("CARGO_PKG_VERSION")).context(Some(self.trace_id),Some(request_id.clone()),Some(operation.into()));
        let mut facts=crate::dependency_records::evidence(&cap,&request_id,None);
        facts["check"]=json!(check);facts["comparison"]=comparison;
        let report=(||->std::io::Result<String>{
            let mut header=context.header(protocol::report::Level::Error,protocol::report::Disposition::Observation,"recording_protocol_invalid","State response failed recording validation",facts.as_object().unwrap().clone())?;
            header.dependencies=Some(links.dependencies.clone());
            header.causes=(!links.causes.is_empty()).then(||links.causes.clone());
            Ok(context.emit(header)?.id().to_owned())
        })();
        Failure::uncertain("recording_protocol_invalid").caused(report.ok())
    };
    let result:Result<_,Failure>=async {
        let facts=crate::dependency_records::read(&cap.observed_reports,"mrc-state",&request_id,self.trace_id).map_err(|_|invalid("dependency_observation",Value::Null))?;
        // Interruption can cut a diagnostic frame short as well as leave no
        // confirmed exit or terminal report. Complete malformed reports and
        // observed contradictions remain protocol violations.
        let interrupted_reporting=cap.interruption.is_some() && cap.observed_reports.reporting_state==protocol::observation::ReportingState::Incomplete;
        if facts.unstructured && !interrupted_reporting {return Err(invalid("reporting_structure",Value::Null));}
        if cap.exit.is_some() && facts.outcome.is_some() && !facts.matches_exit(cap.exit) {return Err(invalid("terminal_exit_contradiction",json!({"outcome":facts.outcome,"exit":cap.exit})));}
        if cap.interruption.is_some() {return Err(Failure::uncertain("recording_failed"));}
        if !facts.matches_exit(cap.exit) {return Err(invalid("terminal_exit_consistency",json!({"outcome":facts.outcome,"exit":cap.exit})));}
        if cap.exit!=Some(0) {
            return Err(if matches!(cap.exit,Some(1..=3))&&facts.outcome.is_some() {
                Failure {code:"recording_failed",uncertain:facts.uncertain||cap.exit==Some(3),links:Default::default()}
            }else{invalid("exit_contract",json!({"exit":cap.exit,"outcome":facts.outcome}))});
        }
        if facts.outcome.is_some() {return Err(invalid("unexpected_terminal_report",json!({"outcome":facts.outcome})));}
        if cap.bytes.is_empty()||cap.bytes.len()>STATE_BOUND+1||cap.bytes.last()!=Some(&b'\n')||cap.bytes[..cap.bytes.len()-1].contains(&b'\n') {return Err(invalid("product_framing",json!({"limit_bytes":STATE_BOUND+1,"ends_with_lf":cap.bytes.last()==Some(&b'\n'),"lf_count":cap.bytes.iter().filter(|b|**b==b'\n').count()})));}
        
        let product: ::protocol::component::Product<Value> = ::protocol::codec::decode_detailed(&cap.bytes,STATE_BOUND+1).map_err(|error|Failure::uncertain("recording_protocol_invalid").caused(mrc_reporting::Reporter::new("mrc-run",env!("CARGO_PKG_VERSION")).context(Some(self.trace_id),None,None).rejected_product(cap.observed_reports.observation_ref.clone(),&error,Some((&cap.bytes,if cap.interruption.is_none() {protocol::report::EndedBy::Eof}else{protocol::report::EndedBy::Unavailable}))).ok()))?;
        let value=serde_json::to_value(&product).expect("validated product");
        if product.trace_id!=self.trace_id || product.request_id.as_deref()!=Some(request_id.as_str()) {return Err(invalid("product_correlation",json!({"expected":{"trace_id":self.trace_id,"request_id":request_id},"observed":{"trace_id":product.trace_id,"request_id":product.request_id}})));}
        if operation=="interaction_append" {
         ::mrc_wire_session::state::receipt_result(value["result"].clone()).map_err(|error|invalid("receipt_schema",json!({"validation":error.to_string(),"expected":expected,"shape":result_shape(&value["result"])})))?;
        } else {
         ::mrc_wire_session::state::interaction_result(value["result"].clone()).map_err(|error|invalid("interaction_schema",json!({"validation":error.to_string(),"expected":expected,"shape":result_shape(&value["result"])})))?;
        }
        validate_result(&value["result"],&expected).map_err(|comparison|invalid("recording_invariants",comparison))?;
        Ok(value["result"].clone())
    }.await;
    result.map_err(|mut failure|{failure.links.merge(links);failure})
    }
    pub async fn begin(&mut self,items:&[Entry<Value>],mut execution:Value)->Result<(),Failure> {
        if self.config.is_none() {return Ok(());}
        let expected_history_head=match &self.config.as_ref().unwrap().scope {Scope::Scoped {expected_history_head,..}=>Some(*expected_history_head),Scope::Standalone=>None};
        execution["submission"]=json!(self.config.as_ref().unwrap().submission);
        if let Some(head)=expected_history_head {execution["expected_history_head"]=json!(head);}
        let input=json!({"actor":self.config.as_ref().unwrap().actor,"scope_id":self.scope_id(),"expected_history_head":expected_history_head,"input":crate::turn_endpoint::to_turn_context(items),"execution":execution});
        let result=self.request("interaction_record",input,json!({"interaction":{"lifecycle":"pending","scope_id":self.scope_id()}})).await;
        let result=result.and_then(|result| {
            let interaction=&result["interaction"];
            let id=interaction["id"].as_str().expect("validated interaction id");
            self.status.as_mut().unwrap().interaction_id=Some(id.to_owned());
            Ok(())
        });
        if let Err(f)=&result {self.write_uncertain=f.uncertain;self.mark_failed("admission",items.len(),0);}
        result
    }
    fn mark_failed(&mut self,stage:&'static str,conversation:usize,evidence:usize) {
        let status=self.status.as_mut().unwrap();
        status.failed=true;status.failure_stage=Some(stage);
        status.unrecorded_conversation_count=conversation;status.unrecorded_evidence_count=evidence;
    }
    async fn append(&mut self,conversation:Vec<Value>,evidence:Vec<Value>,completion:Option<Value>)->Result<(),Failure> {
        let status=self.status.as_ref().unwrap();
        if status.failed && !(completion.is_some() && conversation.is_empty() && evidence.is_empty() && !self.write_uncertain) {return Err(Failure::new("recording_failed"));}
        let conversation_count=status.conversation_count+conversation.len();
        let evidence_count=status.evidence_count+evidence.len();
        let settled=completion.is_some();
        let input=json!({"interaction_id":status.interaction_id,"scope_id":self.scope_id(),
            "expected_conversation_count":status.conversation_count,"expected_evidence_count":status.evidence_count,
            "conversation":conversation,"evidence":evidence,"completion":completion});
        let expected=json!({"receipt":{"interaction_id":status.interaction_id,"conversation_count":conversation_count,"evidence_count":evidence_count,"lifecycle":if settled {"settled"}else{"pending"}}});
        let result=self.request("interaction_append",input,expected).await.map(|_|());
        if let Err(f)=&result {
            self.write_uncertain=f.uncertain;
            // Preserve the original missing-product counts if failure settlement also fails.
            if !self.status.as_ref().unwrap().failed {self.mark_failed(if settled {"settlement"}else{"receipt"},conversation.len(),evidence.len());}
        }
        else {
            let status=self.status.as_mut().unwrap();
            status.conversation_count=conversation_count;status.evidence_count=evidence_count;status.settlement_confirmed=settled;
        }
        result
    }
    pub async fn settle(&mut self,run_id:&str,summary:&core::Outcome,note:Option<&str>,refusal:bool)->Result<(),Failure> {
        if self.config.is_none() {return Ok(());}
        let status=self.status.as_ref().unwrap();
        // Never guess an admission ID or retry an unacknowledged write.
        if status.interaction_id.is_none() || self.write_uncertain {return Ok(());}
        let outcome=if summary.effects_uncertain {"unknown"}else if status.failed {"failed"}else {match summary.status {"final"=>"completed","cancelled"=>"cancelled","limit"=>"limit",_=>"failed"}};
        let response = ::mrc_wire_session::run::RecordedResponse {
            run_id: run_id.into(), summary: serde_json::from_value(serde_json::to_value(summary).map_err(|_|Failure::new("recording_encode_failed"))?).map_err(|_|Failure::new("recording_encode_failed"))?,
            facts:Some(mrc_wire_session::run::RecordingFacts {
                trace_id:self.trace_id, workdir:self.workdir.clone(), incomplete:status.failed,
                reported_file_paths:(!self.reported.is_empty()).then_some(self.reported.len()),
            }),
            refusal: refusal.then_some(true),
            output_delivery: "not_attempted".into(),
        };
        ::protocol::validation::Validate::validate(&response).map_err(|_|Failure::new("recording_encode_failed"))?;
        self.append(vec![],vec![],Some(json!({"outcome":outcome,"response":response,"history_note":note}))).await
    }
}
// Shape evidence excludes arbitrary State content and unknown field names.
fn result_shape(value:&Value)->Value {
    fn shape(value:&Value)->Value {
        match value {
            Value::Null=>json!({"type":"null"}),Value::Bool(_)=>json!({"type":"boolean"}),
            Value::Number(n)=>json!({"type":"number","value":n}),Value::String(s)=>json!({"type":"string","bytes":s.len()}),
            Value::Array(a)=>json!({"type":"array","length":a.len()}),Value::Object(m)=>json!({"type":"object","fields":m.len()}),
        }
    }
    let mut result=json!({"root":shape(value)});
    for (container,fields) in [("receipt",&["interaction_id","conversation_count","evidence_count","lifecycle"][..]),("interaction",&["id","scope_id","lifecycle"][..])] {
        let mut item=json!({"shape":shape(&value[container])});
        for field in fields {item[*field]=json!({"present":value[container].get(*field).is_some(),"shape":shape(&value[container][*field])});}
        item["lifecycle"]["recognized"]=json!(matches!(value[container]["lifecycle"].as_str(),Some("pending"|"settled")));
        result[container]=item;
    }
    result
}
fn validate_result(result:&Value,expected:&Value)->Result<(),Value> {
    let mut mismatches=vec![];
    for (container,fields) in expected.as_object().expect("owned expectations") {
        for (field,wanted) in fields.as_object().expect("owned expectations") {
            let observed=&result[container][field];
            if observed!=wanted {mismatches.push(json!({"field":format!("{container}.{field}"),"expected":wanted,"observed":observed}));}
        }
    }
    if expected.get("interaction").is_some() && !result["interaction"]["id"].as_str().is_some_and(|s|!s.is_empty()&&s.len()<=256&&!s.contains('\0')) {
        mismatches.push(json!({"field":"interaction.id","expected":"nonempty identifier, at most 256 bytes, no NUL","observed_shape":result_shape(result)["interaction"]["id"]}));
    }
    if mismatches.is_empty(){Ok(())}else{Err(json!({"mismatches":mismatches}))}
}
impl Recorder<Value> for Recording {
    fn steering(&mut self,completed:usize) { self.steering_after=Some(completed); }
    async fn checkpoint(&mut self,history:&[Entry<Value>],model:&[Value],execution:&[Value],artifacts:&[TurnArtifact])->Result<(),Failure> {
        if self.config.is_none() {return Ok(());}
        let mut conversation=vec![];
        let mut pending = Vec::new();
        let steering=self.steering_after.take();
        for index in self.pending_recalls.iter().copied().chain(self.history_count..history.len()) {
            match &history[index] {
                Entry::PendingRecall {..} => pending.push(index),
                Entry::Message(message)=>{
                    let mut row=json!({"kind":"message","role":message.role,"content":message.content});
                    if let Some(n)=steering {row["steering_after_calls"]=json!(n);}
                    conversation.push(row);
                },
                Entry::ToolResult {id,output}=>{
                    if !id.is_empty()&&!id.contains('\0') {let at=std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok().map(|d|d.as_millis() as u64);
                        conversation.push(json!({"kind":"tool_result","call_id":id,"result":output,"recorded_at_ms":at}));}
                },
                Entry::Turn(data)=>{
                    // Retain the readable projection. Only the live Run needs the native ciphertext.
                    let provider=data["provider"].as_str().filter(|s|!s.is_empty()&&s.len()<=256&&!s.contains('\0')).unwrap_or("mrc-turn");
                    conversation.push(json!({"kind":"continuation","provider":provider,"data":mrc_wire_provider::turn::readable_provider_data(data)}));
                }
            }
        }
        let mut evidence=vec![];
        evidence.extend(model[self.model_count..].iter().map(|data|json!({"source":"turn","data":data})));
        evidence.extend(execution[self.execution_count..].iter().map(|data|json!({"source":"execute","data":retained_execution(data)})));
        let artifact_value=serde_json::to_value(artifacts).expect("artifact projection");
        evidence.extend(artifact_changes(&self.artifacts,&artifact_value).into_iter().map(|data|json!({"source":"artifact","data":data})));
        if !conversation.is_empty() || !evidence.is_empty() {
            self.append(conversation,evidence,None).await?;
            // Count only producer-confirmed paths in acknowledged receipts.
            for product in &execution[self.execution_count..] {
                for call in product.pointer("/product/result/batch/results").and_then(Value::as_array).into_iter().flatten() {
                    if let Some(name)=call["name"].as_str() {
                        mrc_file_review::collect_paths(name,&call["delivery"]["output"],&mut self.reported);
                    }
                }
            }
        }
        self.pending_recalls=pending;
        self.history_count=history.len();self.model_count=model.len();self.execution_count=execution.len();self.artifacts=artifact_value;
        Ok(())
    }
}
// Artifact evidence is an ordered series of per-turn changes, not repeated snapshots.
// Identity selects the turn; location/hints replace only those fields when present.
// Calls are indexed upserts, so additions/updates never repeat unchanged earlier calls.
fn artifact_changes(previous:&Value,current:&Value)->Vec<Value> {
    let previous=previous.as_array().expect("artifact baseline");
    let current=current.as_array().expect("artifact projection");
    assert!(current.len()>=previous.len(),"artifact records are not removed");
    let mut changes=Vec::new();
    for (index,record) in current.iter().enumerate() {
        let old=previous.get(index);
        if old==Some(record) {continue;}
        if let Some(old)=old {assert_eq!(old["turn_id"],record["turn_id"],"artifact identity is stable");}
        let mut change=json!({"format":"turn_artifact_delta_v1","artifact_index":index,"turn":record["turn"],"turn_id":record["turn_id"]});
        for field in ["location","hints"] {
            if old.is_none_or(|old|old[field]!=record[field]) {change[field]=record[field].clone();}
        }
        let calls=record["calls"].as_array().expect("artifact calls");
        let old_calls=old.and_then(|old|old["calls"].as_array());
        assert!(old_calls.is_none_or(|old|calls.len()>=old.len()),"artifact calls are not removed");
        let updates:Vec<_>=calls.iter().enumerate().filter(|(i,call)|old_calls.and_then(|old|old.get(*i))!=Some(*call))
            .map(|(index,value)|json!({"index":index,"value":value})).collect();
        if !updates.is_empty() {change["calls"]=json!(updates);}
        changes.push(change);
    }
    changes
}
// Execute's declared product contains captured exchange streams as well as
// intended tool products. Retain facts/references, never arbitrary diagnostics
// or encoded invocation requests. This is a specific public-wire projection,
// not a recursive content scrubber or a claim to preserve the entire envelope.
fn retained_execution(data:&Value)->Value {
    fn exchange(value:&mut Value) {
        if let Some(object)=value.as_object_mut() {
            let stdout=object.remove("stdout_base64").and_then(|v|v.as_str().map(str::len));
            object.remove("request_base64");object.remove("arguments");
            object.insert("capture_content_omitted".into(),json!(true));
            object.insert("stdout_encoded_bytes".into(),json!(stdout));
        }
    }
    let mut retained=data.clone();
    if let Some(result)=retained.get_mut("product").and_then(|p|p.get_mut("result")) {
        if let Some(value)=result.get_mut("index").and_then(|index|index.get_mut("exchange")) {exchange(value);}
        if let Some(discovery)=result.get_mut("discovery") {
            if let Some(exchanges)=discovery.get_mut("exchanges").and_then(Value::as_array_mut) {for item in exchanges {exchange(item);}}
        }
        if let Some(batch)=result.get_mut("batch") {
            if let Some(value)=batch.get_mut("index").and_then(|index|index.get_mut("exchange")) {exchange(value);}
            if let Some(results)=batch.get_mut("results").and_then(Value::as_array_mut) {for item in results {if let Some(value)=item.get_mut("exchange") {exchange(value);}}}
        }
        retained["retained_product"]=json!("projection_without_captured_streams_or_invocation_requests");
    }
    retained
}
pub fn status_schema()->Value {
    json!({"type":"object","additionalProperties":false,"required":["interaction_id","conversation_count","evidence_count","settlement_confirmed","failed","unrecorded_conversation_count","unrecorded_evidence_count","failure_stage"],"properties":{
        "interaction_id":{"type":["string","null"]},"conversation_count":{"type":"integer","minimum":0},"evidence_count":{"type":"integer","minimum":0},
        "settlement_confirmed":{"type":"boolean"},"failed":{"type":"boolean"},"unrecorded_conversation_count":{"type":"integer","minimum":0},"unrecorded_evidence_count":{"type":"integer","minimum":0},"failure_stage":{"type":["string","null"]}}})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn receipt_evidence_distinguishes_each_failed_invariant() {
        let expected=json!({"receipt":{"interaction_id":"interaction-a","conversation_count":3,"evidence_count":7,"lifecycle":"settled"}});
        assert!(validate_result(&expected,&expected).is_ok());
        for (field,wrong) in [("interaction_id",json!("interaction-b")),("conversation_count",json!(2)),("evidence_count",json!(6)),("lifecycle",json!("pending"))] {
            let mut observed=expected.clone();observed["receipt"][field]=wrong.clone();
            let evidence=validate_result(&observed,&expected).unwrap_err();
            assert_eq!(evidence["mismatches"][0],json!({"field":format!("receipt.{field}"),"expected":expected["receipt"][field],"observed":wrong}));
            assert_eq!(evidence["mismatches"].as_array().unwrap().len(),1);
        }
    }
    #[test]
    fn shape_evidence_excludes_unknown_content_and_begin_keeps_id_rules() {
        let shape=result_shape(&json!({"receipt":{"lifecycle":"secret","unknown-secret":"secret"},"secret":"secret"}));
        assert!(!shape.to_string().contains("secret"));
        assert_eq!(shape["receipt"]["lifecycle"]["shape"]["bytes"],6);
        let expected=json!({"interaction":{"scope_id":"scope","lifecycle":"pending"}});
        for id in ["".into(),"x".repeat(257),"bad\0id".into()] {
            let evidence=validate_result(&json!({"interaction":{"id":id,"scope_id":"scope","lifecycle":"pending"}}),&expected).unwrap_err();
            assert_eq!(evidence["mismatches"][0]["field"],"interaction.id");
        }
    }
    #[test]
    fn artifact_changes_preserve_updates_without_repeating_unchanged_metadata() {
        let first=json!({"turn":1,"turn_id":"t1","location":{"artifact_id":"a1"},"hints":null,"calls":[{"id":"c1","status":"completed"}]});
        let baseline=json!([first]);
        let initial=artifact_changes(&json!([]),&baseline);
        assert_eq!(initial.len(),1);
        assert_eq!(initial[0]["location"],baseline[0]["location"]);
        assert_eq!(initial[0]["calls"][0]["value"],baseline[0]["calls"][0]);
        assert!(artifact_changes(&baseline,&baseline).is_empty());
        let mut current=baseline.clone();
        current[0]["hints"]=json!({"status":"ok"});
        current[0]["calls"].as_array_mut().unwrap().push(json!({"id":"c2"}));
        let changes=artifact_changes(&baseline,&current);
        assert_eq!(changes.len(),1);
        assert!(changes[0].get("location").is_none());
        assert_eq!(changes[0]["hints"],current[0]["hints"]);
        assert_eq!(changes[0]["calls"],json!([{"index":1,"value":{"id":"c2"}}]));
        let mut updated=current.clone();updated[0]["calls"][0]["status"]=json!("failed");
        let changes=artifact_changes(&current,&updated);
        assert_eq!(changes[0]["calls"],json!([{"index":0,"value":{"id":"c1","status":"failed"}}]));
        assert!(changes[0].get("hints").is_none());
        // A second allocation within the same model turn is a distinct indexed record.
        updated.as_array_mut().unwrap().push(baseline[0].clone());
        let changes=artifact_changes(&current,&updated);
        assert_eq!(changes[1]["artifact_index"],1);
        assert_eq!(changes[1]["location"],baseline[0]["location"]);
    }
    #[test]
    fn growing_artifact_history_records_each_allocation_and_call_once() {
        let mut baseline=json!([]);let mut retained=Vec::new();
        for turn in 0..64 {
            let mut current=baseline.clone();
            current.as_array_mut().unwrap().push(json!({"turn":turn,"turn_id":format!("t{turn}"),"location":{"artifact_id":format!("a{turn}"),"padding":"x".repeat(1024)},"hints":null,"calls":[]}));
            retained.extend(artifact_changes(&baseline,&current));baseline=current;
            for call in 0..4 {
                let mut current=baseline.clone();
                current[turn]["calls"].as_array_mut().unwrap().push(json!({"id":format!("{turn}-{call}"),"padding":"y".repeat(256)}));
                retained.extend(artifact_changes(&baseline,&current));baseline=current;
            }
        }
        assert_eq!(retained.iter().filter(|v|v.get("location").is_some()).count(),64);
        assert_eq!(retained.iter().filter_map(|v|v["calls"].as_array()).map(Vec::len).sum::<usize>(),256);
        assert!(serde_json::to_vec(&retained).unwrap().len()<256*1024);
    }
}
