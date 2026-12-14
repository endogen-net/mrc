//! Reconstruction tests use real HTTP peers and the durable Error store. No
//! operational Error endpoint, provider credentials, or model submissions.
use super::*;
use super::tests::{complete, credentials, fixture, fixture_http, message, provider, request, sse};
use crate::observation::{Ignore, Event, Observer};
use base64::{Engine, engine::general_purpose::STANDARD};
use mrc_error::store::Store;
use std::{io::{self, Write}, sync::{Arc, Mutex}};

const TRACE: &str="12345678-1234-4234-8234-123456789abc";
#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<u8>>>);
impl Write for Capture {
    fn write(&mut self, bytes:&[u8])->io::Result<usize>{self.0.lock().unwrap().extend_from_slice(bytes);Ok(bytes.len())}
    fn flush(&mut self)->io::Result<()>{Ok(())}
}
fn reporting()->(mrc_reporting::Context,Capture){
    let capture=Capture::default();
    (mrc_reporting::Reporter::with_writer("turn",env!("CARGO_PKG_VERSION"),capture.clone())
        .context(Some(TRACE.parse().unwrap()),Some("diagnostic-fixture".into()),Some("turn".into())),capture)
}
fn recorded_provider(url:String,context:mrc_reporting::Context)->OpenAi{
    let mut p=provider(credentials(),url);p.select_reporting(context);p
}
fn query(store:&mut Store,operation:&str,input:Value)->Value{
    store.execute(&protocol::error_store::Request::new(mrc_reporting::fresh_id(),operation,input).unwrap()).unwrap()
}
fn retain(capture:&Capture)->(tempfile::TempDir,Store){
    let directory=tempfile::tempdir().unwrap();let path=directory.path().join("archive");
    let mut store=Store::open(&path,None).unwrap();let observation=mrc_reporting::fresh_id();
    let bytes=capture.0.lock().unwrap().clone();assert!(!bytes.is_empty());
    for(offset,chunk)in bytes.chunks(protocol::error_store::APPEND_BYTES).enumerate(){
        let offset=offset*protocol::error_store::APPEND_BYTES;
        let mut input=json!({"observation_id":observation,"offset":offset,"data_base64":STANDARD.encode(chunk)});
        if offset==0{input["descriptor"]=json!({"observer":{"component":"fixture","instance_id":mrc_reporting::fresh_id()},
            "boundary_kind":"mrc_process","expected":{"trace_id":TRACE,"component":"turn","request_id":"diagnostic-fixture"}});}
        assert_eq!(query(&mut store,"append",input)["durable_through"],offset+chunk.len());
    }
    drop(store);
    (directory,Store::open(&path,None).unwrap())
}
fn report(store:&mut Store,id:&str)->Value{
    let mut metadata=query(store,"get",json!({"report_id":id}));
    assert_eq!(metadata["header"]["report_id"],id);
    assert!(metadata["storage"]["durable_through"].as_u64().unwrap()>0);
    for attachment in metadata["attachments"].as_array().unwrap(){assert_eq!(attachment["valid"],true);assert_eq!(attachment["report_complete"],true);}
    if metadata["attachments"].as_array().is_some_and(|items|items.iter().any(|a|a["name"]=="owner_facts")){
        let expected=metadata["attachments"].as_array().unwrap().iter().find(|a|a["name"]=="owner_facts").unwrap()["bytes_received"].as_u64().unwrap();
        let mut bytes=Vec::new();while (bytes.len() as u64)<expected{
            let page=query(store,"read_evidence",json!({"report_id":id,"attachment":"owner_facts","offset":bytes.len(),"length":65536}));
            let chunk=STANDARD.decode(page["data_base64"].as_str().unwrap()).unwrap();
            bytes.extend_from_slice(&chunk);assert!(!chunk.is_empty());
        }
        assert_eq!(bytes.len() as u64,expected);
        metadata["header"]["facts"]=serde_json::from_slice(&bytes).unwrap();
    }
    metadata
}
fn reports(store:&mut Store)->Vec<Value>{
    query(store,"list",json!({"trace_id":TRACE,"limit":100}))["reports"].as_array().unwrap().clone()
        .into_iter().map(|r|report(store,r["report_id"].as_str().unwrap())).collect()
}
fn overload()->Value{json!({"type":"error","sequence_number":3,"error":{"code":"server_is_overloaded",
    "type":"service_unavailable_error","message":"busy","headers":{"retry-after":"0"}}})}

// Structural reproduction of the retained event from invocation 30, without
// operational IDs, prompts, credentials or provider headers.
fn moderation_metadata()->Value{json!({"type":"response.metadata","sequence_number":2,"response_id":"response-1",
    "metadata":{"openai_chatgpt_moderation_metadata":{"generation":{},"prompt":{},"tool_call":{},"tool_response":{}}}})}

// Exact shape from report b51ac699-86bf-4ab0-8d34-74813f242d7b.
fn keepalive()->Value{json!({"type":"keepalive","sequence_number":2})}

#[tokio::test]
async fn keepalives_then_overload_retry_identical_request(){
    let body=sse(json!({"type":"response.created","sequence_number":0,"response":{"id":"response-1","status":"in_progress","output":[]}}))
        +&sse(keepalive())+&sse(json!({"type":"keepalive","sequence_number":3}))
        +&sse(json!({"type":"keepalive","sequence_number":4}))+&sse(overload());
    let(url,task)=fixture(vec![(body,"",false),(complete(vec![message("done")]),"",false)]).await;
    let(context,capture)=reporting();let mut p=recorded_provider(url,context);p.timeout=Duration::from_secs(10);
    assert_eq!(p.turn(&request(),&CancellationToken::new(),&mut Ignore).await.unwrap().text,"done");
    let wire=task.await.unwrap();assert_eq!(wire.len(),2);assert_eq!(wire[0],wire[1]);
    let(_directory,mut store)=retain(&capture);let retained=reports(&mut store);
    assert_eq!(retained.len(),3); // scheduled, dispatched, completed; no heartbeat warning
    let facts=&retained[0]["header"]["facts"];
    assert_eq!(facts["retry_decision"]["action"],"retry_scheduled");
    assert_eq!(facts["retry_decision"]["blockers"],json!([]));
    assert_eq!(facts["attempt_evidence"]["keepalive_events"],3);
    assert!(facts["attempt_evidence"]["first_retry_blocking_event"].is_null());
    assert_eq!(retained[1]["header"]["facts"]["stage"],"retry_dispatched");
    assert_eq!(retained[2]["header"]["facts"]["stage"],"retry_completed");
}

#[test]
fn malformed_or_extended_keepalives_block_retry(){
    for event in [
        json!({"type":"keepalive"}),
        json!({"type":"keepalive","sequence_number":null}),
        json!({"type":"keepalive","sequence_number":"2"}),
        json!({"type":"keepalive","sequence_number":-1}),
        json!({"type":"keepalive","sequence_number":2.5}),
        json!({"type":"keepalive","sequence_number":2,"delta":"output"}),
        json!({"type":"keepalive","sequence_number":2,"extension":{}}),
    ]{
        assert!(matches!(evidence::classify(&event),evidence::EventClass::ReplayBarrier("unrecognized_event")));
        let mut attempt=AttemptEvidence::default();attempt.observe(&event);attempt.observe(&keepalive());attempt.observe(&overload());
        let decision=RetryDecision::response(&Failure::new("provider_stream_error"),&attempt,true,None,false,false,1);
        assert!(decision.delay.is_none());assert_eq!(decision.facts["blockers"],json!(["unrecognized_event"]));
    }
}

#[tokio::test]
async fn keepalives_never_clear_output_tool_or_unknown_barriers(){
    for(prefix,reason)in [
        (json!({"type":"response.output_text.delta","delta":"provisional"}),"output_event_observed"),
        (json!({"type":"response.function_call_arguments.delta","delta":"{}"}),"output_event_observed"),
        (json!({"type":"future.progress","state":"unknown"}),"unrecognized_event"),
    ]{
        let body=sse(prefix)+&sse(keepalive())+&sse(keepalive())+&sse(overload());
        let(url,task)=fixture(vec![(body,"",false)]).await;let(context,capture)=reporting();
        let failure=recorded_provider(url,context).turn(&request(),&CancellationToken::new(),&mut Ignore).await.unwrap_err();
        assert_eq!(task.await.unwrap().len(),1);assert_eq!(failure.code,"provider_stream_error");
        let(_directory,mut store)=retain(&capture);let retained=report(&mut store,failure.report_id.as_deref().unwrap());
        assert_eq!(retained["header"]["facts"]["retry_decision"]["blockers"],json!([reason]));
        assert_eq!(retained["header"]["facts"]["attempt_evidence"]["keepalive_events"],2);
    }
}

#[tokio::test]
async fn keepalive_overload_honors_344_seconds_and_cancellation(){
    struct CancelOnRetry(CancellationToken);
    impl Observer for CancelOnRetry {fn emit(&mut self,event:Event<'_>){if let Event::Retry{delay_seconds,provider_delay_seconds,..}=event{
        assert!(delay_seconds>=344);assert_eq!(provider_delay_seconds,Some(344));self.0.cancel();
    }}}
    let mut error=overload();error["error"]["headers"]["retry-after"]=json!("344");
    let(url,task)=fixture(vec![(sse(keepalive())+&sse(error),"",false)]).await;
    let(context,capture)=reporting();let cancel=CancellationToken::new();
    let failure=recorded_provider(url,context).turn(&request(),&cancel,&mut CancelOnRetry(cancel.clone())).await.unwrap_err();
    assert_eq!(failure.code,"cancelled");assert!(!failure.uncertain);assert_eq!(task.await.unwrap().len(),1);
    let(_directory,mut store)=retain(&capture);let retained=report(&mut store,failure.report_id.as_deref().unwrap());
    assert_eq!(retained["header"]["facts"]["provider_phase"],"retry_wait");
}

#[tokio::test]
async fn recognized_metadata_on_success_is_quiet(){
    let body=sse(moderation_metadata())+&complete(vec![message("done")]);
    let(url,task)=fixture(vec![(body,"",false)]).await;
    let(context,capture)=reporting();
    let result=recorded_provider(url,context).turn(&request(),&CancellationToken::new(),&mut Ignore).await.unwrap();
    assert_eq!(result.text,"done");
    assert_eq!(task.await.unwrap().len(),1);
    assert!(capture.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn unknown_events_are_retained_even_when_the_response_succeeds(){
    let mut extended=moderation_metadata();
    extended["metadata"]["unknown"]=json!({"label":"fixture-secret"});
    for event in [
        extended,
        json!({"type":"future.progress","sequence_number":2,"details":{"label":"fixture-secret"}}),
    ]{
        let code="provider_event_unrecognized";
        let retry_effect="blocked";
        let(url,task)=fixture(vec![(sse(event.clone())+&complete(vec![message("done")]),"",false)]).await;
        let(context,capture)=reporting();
        let result=recorded_provider(url,context).turn(&request(),&CancellationToken::new(),&mut Ignore).await.unwrap();
        assert_eq!(result.text,"done");assert_eq!(task.await.unwrap().len(),1);
        let(_directory,mut store)=retain(&capture);let retained=reports(&mut store);
        assert_eq!(retained.len(),1);let header=&retained[0]["header"];let facts=&header["facts"];
        assert_eq!(header["code"],code);assert_eq!(header["disposition"],"observation");assert_eq!(header["trace_id"],TRACE);
        assert_eq!(facts["handling"]["action"],"continue_stream");assert_eq!(facts["handling"]["retry_eligibility"],retry_effect);
        let mut expected=event;scrub(&mut expected,"fixture-secret");assert_eq!(facts["event"],expected);
        assert_eq!(facts["attempt_evidence"]["events_observed"],1);
        assert_eq!(facts["attempt_evidence"]["dispatch"]["attempt"],1);
        assert!(!String::from_utf8_lossy(&capture.0.lock().unwrap()).contains("fixture-secret"));
    }
}

#[tokio::test]
async fn moderation_metadata_then_overload_retries_frozen_request_with_linked_evidence(){
    let body=sse(json!({"type":"response.created","sequence_number":0,"response":{"id":"response-1","status":"in_progress","output":[]}}))
        +&sse(json!({"type":"response.in_progress","sequence_number":1,"response":{"id":"response-1","status":"in_progress","output":[]}}))
        +&sse(moderation_metadata())+&sse(overload());
    let(url,task)=fixture(vec![(body,"",false),(complete(vec![message("done")]),"",false)]).await;
    let(context,capture)=reporting();let mut p=recorded_provider(url,context);p.timeout=Duration::from_secs(10);
    assert_eq!(p.turn(&request(),&CancellationToken::new(),&mut Ignore).await.unwrap().text,"done");
    let wire=task.await.unwrap();assert_eq!(wire.len(),2);assert_eq!(wire[0],wire[1]);
    let(_directory,mut store)=retain(&capture);let retained=reports(&mut store);
    assert_eq!(retained.len(),3);
    assert_eq!(retained[0]["header"]["facts"]["retry_decision"]["action"],"retry_scheduled");
    assert_eq!(retained[0]["header"]["facts"]["retry_decision"]["blockers"],json!([]));
    let attempt=&retained[0]["header"]["facts"]["attempt_evidence"];
    assert_eq!(attempt["events_observed"],4);assert_eq!(attempt["empty_lifecycle_events"],2);
    assert_eq!(attempt["non_consequential_metadata_events"],1);assert!(attempt["first_retry_blocking_event"].is_null());
    assert_eq!(retained[1]["header"]["facts"]["stage"],"retry_dispatched");
    assert_eq!(retained[2]["header"]["facts"]["stage"],"retry_completed");
    for pair in retained.windows(2){assert_eq!(pair[1]["header"]["related"],json!([pair[0]["header"]["report_id"]]));}
}

#[test]
fn malformed_or_extended_metadata_cannot_grant_retry(){
    let valid=moderation_metadata();let mut variants=Vec::new();
    for(key,value)in [
        ("metadata",Value::Null),("metadata",json!({})),
        ("metadata",json!({"future_metadata":{}})),
        ("metadata",json!({"openai_chatgpt_moderation_metadata":{"prompt":[]}})),
        ("metadata",json!({"openai_chatgpt_moderation_metadata":{"future_field":{}}})),
        ("metadata",json!({"openai_chatgpt_moderation_metadata":{},"future_metadata":{}})),
        ("response_id",json!("")),("sequence_number",json!("2")),
        ("output",json!([message("not metadata")])),
    ]{let mut event=valid.clone();event[key]=value;variants.push(event);}
    for key in ["metadata","sequence_number","response_id"]{
        let mut event=valid.clone();event.as_object_mut().unwrap().remove(key);variants.push(event);
    }
    for event in variants{
        assert!(matches!(evidence::classify(&event),evidence::EventClass::ReplayBarrier("unrecognized_event")));
        let mut attempt=AttemptEvidence::default();attempt.observe(&event);attempt.observe(&overload());
        let decision=RetryDecision::response(&Failure::new("provider_stream_error"),&attempt,true,None,false,false,1);
        assert!(decision.delay.is_none());assert_eq!(decision.facts["blockers"],json!(["unrecognized_event"]));
    }
}

#[tokio::test]
async fn metadata_never_clears_output_tool_or_unknown_replay_barriers(){
    for(prefix,reason)in [
        (json!({"type":"response.output_text.delta","delta":"provisional"}),"output_event_observed"),
        (json!({"type":"response.function_call_arguments.delta","delta":"{}"}),"output_event_observed"),
        (json!({"type":"future.progress","state":"unknown"}),"unrecognized_event"),
        (json!({"type":"response.metadata","metadata":{"future_metadata":{}}}),"unrecognized_event"),
    ]{
        let body=sse(prefix)+&sse(moderation_metadata())+&sse(overload());
        let(url,task)=fixture(vec![(body,"",false)]).await;let(context,capture)=reporting();
        let failure=recorded_provider(url,context).turn(&request(),&CancellationToken::new(),&mut Ignore).await.unwrap_err();
        assert_eq!(task.await.unwrap().len(),1);assert_eq!(failure.code,"provider_stream_error");
        let(_directory,mut store)=retain(&capture);let retained=report(&mut store,failure.report_id.as_deref().unwrap());
        assert_eq!(retained["header"]["facts"]["retry_decision"]["blockers"],json!([reason]));
        assert_eq!(retained["header"]["facts"]["attempt_evidence"]["non_consequential_metadata_events"],1);
    }
}

#[tokio::test]
async fn metadata_overload_honors_provider_delay_and_remains_cancellable(){
    struct CancelOnRetry(CancellationToken);
    impl Observer for CancelOnRetry {fn emit(&mut self,event:Event<'_>){if let Event::Retry{delay_seconds,provider_delay_seconds,..}=event{
        assert!(delay_seconds>=341);assert_eq!(provider_delay_seconds,Some(341));self.0.cancel();
    }}}
    let mut error=overload();error["error"]["headers"]["retry-after"]=json!("341");
    let(url,task)=fixture(vec![(sse(moderation_metadata())+&sse(error),"",false)]).await;
    let(context,capture)=reporting();let cancel=CancellationToken::new();
    let failure=recorded_provider(url,context).turn(&request(),&cancel,&mut CancelOnRetry(cancel.clone())).await.unwrap_err();
    assert_eq!(failure.code,"cancelled");assert!(!failure.uncertain);assert_eq!(task.await.unwrap().len(),1);
    let(_directory,mut store)=retain(&capture);let retained=report(&mut store,failure.report_id.as_deref().unwrap());
    assert_eq!(retained["header"]["facts"]["provider_phase"],"retry_wait");
    let scheduled=report(&mut store,retained["header"]["related"][0].as_str().unwrap());
    assert_eq!(scheduled["header"]["facts"]["retry_decision"]["provider_delay"]["seconds"],341);
    assert_eq!(scheduled["header"]["facts"]["attempt_evidence"]["non_consequential_metadata_events"],1);
}

#[test]
fn metadata_does_not_override_veto_or_ambiguous_guidance(){
    for(error,reason)in [
        (json!({"type":"error","code":"server_is_overloaded","headers":{"x-retry-metadata":"NO_MORE_RETRY"}}),"stream_provider_veto"),
        (json!({"type":"error","code":"server_is_overloaded","headers":{"retry-after":"invalid"}}),"stream_retry_after_invalid"),
    ]{
        let mut attempt=AttemptEvidence::default();attempt.observe(&moderation_metadata());attempt.observe(&error);
        let decision=RetryDecision::response(&Failure::new("provider_stream_error"),&attempt,true,None,false,false,1);
        assert!(decision.delay.is_none());assert_eq!(decision.withheld,reason=="stream_provider_veto");
        assert_eq!(decision.facts["blockers"],json!([reason]));
    }
}

#[tokio::test]
async fn retained_evidence_distinguishes_output_unknown_and_insufficient_lifecycle(){
    for(prefix,reason)in [
        (json!({"type":"response.output_item.added","sequence_number":2,"output_index":0,"item":{"type":"reasoning","id":"reason-1","encrypted_content":"private-replay"}}),"output_event_observed"),
        (json!({"type":"future.progress","sequence_number":2,"extension":{"state":"unfamiliar"}}),"unrecognized_event"),
        (json!({"type":"response.in_progress","sequence_number":2,"response":{"id":"response-1","status":"in_progress"}}),"lifecycle_evidence_insufficient"),
    ]{
        let lifecycle=json!({"type":"response.created","sequence_number":1,"response":{"id":"response-1","status":"in_progress","output":[]}});
        let body=sse(lifecycle)+&sse(prefix.clone())+&sse(overload());
        let(url,task)=fixture(vec![(body,"X-Request-Id: original-exchange\r\n",false)]).await;
        let(context,capture)=reporting();
        let failure=recorded_provider(url,context).turn(&request(),&CancellationToken::new(),&mut Ignore).await.unwrap_err();
        assert_eq!(task.await.unwrap().len(),1);assert_eq!(failure.code,"provider_stream_error");
        let(_directory,mut store)=retain(&capture);let retained=report(&mut store,failure.report_id.as_deref().unwrap());
        let facts=&retained["header"]["facts"];
        assert_eq!(facts["retry_decision"]["action"],"stop");assert_eq!(facts["retry_decision"]["blockers"],json!([reason]));
        assert_eq!(facts["provider_error"],overload());assert_eq!(facts["headers"]["x-request-id"],json!(["original-exchange"]));
        let attempt=&facts["attempt_evidence"];
        assert_eq!(attempt["events_observed"],3);assert_eq!(attempt["empty_lifecycle_events"],1);
        assert_eq!(attempt["first_retry_blocking_event"]["ordinal"],2);
        assert_eq!(attempt["first_retry_blocking_event"]["event"]["type"],prefix["type"]);
        assert_eq!(attempt["first_retry_blocking_event"]["event"]["sequence_number"],2);
        assert!(!facts.to_string().contains("private-replay"));
        assert_eq!(attempt["dispatch"]["request"]["request_sha256"].as_str().unwrap().len(),64);
        assert!(!facts.to_string().contains("fixture-secret"));
    }
}

#[tokio::test]
async fn retry_schedule_dispatch_and_completion_are_retained_and_correlated(){
    let prefix=sse(json!({"type":"response.created","response":{"status":"in_progress","output":[]}}));
    let(url,task)=fixture(vec![(prefix+&sse(overload()),"",false),(complete(vec![message("done")]),"",false)]).await;
    let(context,capture)=reporting();let mut p=recorded_provider(url,context);p.timeout=Duration::from_secs(10);
    let mut req=request();req.context=vec![Entry::Message{message:Message{role:Role::User,content:"private-prompt-not-evidence".into()}}];
    let result=p.turn(&req,&CancellationToken::new(),&mut Ignore).await.unwrap();assert_eq!(result.text,"done");
    let wire=task.await.unwrap();assert_eq!(wire.len(),2);assert_eq!(wire[0],wire[1]);
    let(_directory,mut store)=retain(&capture);let retained=reports(&mut store);
    assert_eq!(retained.len(),3);let failed=&retained[0]["header"];let dispatched=&retained[1]["header"];let completed=&retained[2]["header"];
    assert_eq!(failed["facts"]["retry_decision"]["action"],"retry_scheduled");
    assert_eq!(failed["facts"]["retry_decision"]["blockers"],json!([]));
    assert_eq!(dispatched["facts"]["stage"],"retry_dispatched");assert_eq!(completed["facts"]["stage"],"retry_completed");
    assert_eq!(dispatched["related"],json!([failed["report_id"]]));assert_eq!(completed["related"],json!([dispatched["report_id"]]));
    let a=&failed["facts"]["attempt_evidence"]["dispatch"];let b=&dispatched["facts"]["attempt_evidence"]["dispatch"];
    assert_eq!(a["request"]["request_sha256"],b["request"]["request_sha256"]);
    assert_eq!(a["request"]["request_sha256"],evidence::digest(&serde_json::to_vec(&wire[0]).unwrap()));
    assert_ne!(a["attempt_id"],b["attempt_id"]);assert_eq!(b["attempt"],2);
    let bytes=capture.0.lock().unwrap();let text=String::from_utf8_lossy(&bytes);
    assert!(!text.contains("private-prompt-not-evidence"));assert!(!text.contains("fixture-secret"));
}

#[tokio::test]
async fn malformed_rejection_and_veto_reasons_preserve_native_cause(){
    for(event,reason,code)in [
        (json!({"type":"error","error":{"code":42}}),"rejection_code_invalid","provider_stream_error"),
        (json!({"type":"error","code":"rate_limit_exceeded","error":{"code":"server_is_overloaded"}}),"conflicting_rejection_fields","provider_stream_error"),
        (json!({"type":"error","error":{"code":"server_is_overloaded","headers":{"retry-after":"invalid"}}}),"stream_retry_after_invalid","provider_stream_error"),
        (json!({"type":"error","error":{"code":"server_is_overloaded","headers":{"x-retry-metadata":"NO_MORE_RETRY"}}}),"stream_provider_veto","provider_retry_withheld"),
    ]{
        let(url,task)=fixture(vec![(sse(event.clone()),"",false)]).await;
        let(context,capture)=reporting();let failure=recorded_provider(url,context).turn(&request(),&CancellationToken::new(),&mut Ignore).await.unwrap_err();
        assert_eq!(failure.code,code);assert_eq!(task.await.unwrap().len(),1);
        let(_directory,mut store)=retain(&capture);let retained=report(&mut store,failure.report_id.as_deref().unwrap());let facts=&retained["header"]["facts"];
        assert_eq!(facts["retry_decision"]["blockers"],json!([reason]));assert_eq!(facts["retry_decision"]["native_failure_code"],"provider_stream_error");assert_eq!(facts["provider_error"],event);
    }
}

#[test]
fn malformed_units_preserve_redacted_bytes_parser_location_and_decoder_state(){
    for bytes in [
        b"data: {\"message\":\"fixture-secret fixture-\\u0073ecret\", bad}\n\n".to_vec(),
        b"data: \xfffixture-secret\n\n".to_vec(),
    ]{
        let(context,capture)=reporting();let mut evidence=AttemptEvidence::default();
        let mut failure=evidence.stream.feed(&bytes).unwrap_err();evidence.attach(&mut failure,"fixture-secret").unwrap();
        report_failure(&context,&mut failure,"fixture-secret",Some(1)).unwrap();
        let(_directory,mut store)=retain(&capture);let retained=report(&mut store,failure.report_id.as_deref().unwrap());let facts=&retained["header"]["facts"];
        assert!(facts["native"]["message"].is_string());assert!(facts["boundary"].is_string());
        let raw=STANDARD.decode(facts["decoder_units"][0]["data_base64"].as_str().unwrap()).unwrap();
        assert!(!raw.windows(b"fixture-secret".len()).any(|w|w==b"fixture-secret"));
        assert!(!raw.windows(b"fixture-\\u0073ecret".len()).any(|w|w==b"fixture-\\u0073ecret"));
        assert!(raw.windows(OMITTED_CREDENTIAL.len()).any(|w|w==OMITTED_CREDENTIAL.as_bytes()));
        assert!(facts["attempt_evidence"]["decoder"]["lines_consumed"].as_u64().unwrap()>0);
    }
}

#[tokio::test]
async fn eof_preserves_unfinished_unit_without_automatic_retry(){
    let body="data: {\"type\":\"future.progress\",\"token\":\"fixture-secret";
    let(url,task)=fixture(vec![(body.into(),"",false)]).await;let(context,capture)=reporting();
    let failure=recorded_provider(url,context).turn(&request(),&CancellationToken::new(),&mut Ignore).await.unwrap_err();
    assert_eq!(failure.code,"provider_stream_incomplete");assert_eq!(task.await.unwrap().len(),1);
    let(_directory,mut store)=retain(&capture);let retained=report(&mut store,failure.report_id.as_deref().unwrap());let facts=&retained["header"]["facts"];
    assert_eq!(facts["attempt_evidence"]["decoder"]["pending_line_bytes"],body.len());
    assert_eq!(facts["decoder_units"][0]["kind"],"unfinished_sse_line");
    assert!(!String::from_utf8(STANDARD.decode(facts["decoder_units"][0]["data_base64"].as_str().unwrap()).unwrap()).unwrap().contains("fixture-secret"));
}

#[tokio::test]
async fn cancellation_during_retry_wait_retains_scheduled_decision_and_final_phase(){
    struct CancelOnRetry(CancellationToken);
    impl Observer for CancelOnRetry {fn emit(&mut self,event:Event<'_>){if matches!(event,Event::Retry{..}){self.0.cancel();}}}
    let(url,task)=fixture_http(vec![("busy".into(),"Retry-After: 600\r\n",false,"503 Service Unavailable")]).await;
    let(context,capture)=reporting();let cancel=CancellationToken::new();
    let failure=recorded_provider(url,context).turn(&request(),&cancel,&mut CancelOnRetry(cancel.clone())).await.unwrap_err();
    assert_eq!(failure.code,"cancelled");assert!(!failure.uncertain);assert_eq!(task.await.unwrap().len(),1);
    let(_directory,mut store)=retain(&capture);let final_report=report(&mut store,failure.report_id.as_deref().unwrap());let facts=&final_report["header"]["facts"];
    assert_eq!(facts["retry_decision"]["action"],"interrupted");assert_eq!(facts["attempt_evidence"]["phase"],"retry_wait");
    let earlier=report(&mut store,final_report["header"]["related"][0].as_str().unwrap());
    assert_eq!(earlier["header"]["facts"]["retry_decision"]["selected_delay"]["seconds"],600);
}

#[tokio::test]
async fn cancellation_after_dispatch_retains_new_attempt_identity_and_uncertainty(){
    struct CancelOnSecondResponse(CancellationToken,usize);
    impl Observer for CancelOnSecondResponse {fn emit(&mut self,event:Event<'_>){if matches!(event,Event::Http{..}){self.1+=1;if self.1==2{self.0.cancel();}}}}
    let(url,task)=fixture_http(vec![("busy".into(),"",false,"503 Service Unavailable"),(String::new(),"",true,"200 OK")]).await;
    let(context,capture)=reporting();let cancel=CancellationToken::new();let mut p=recorded_provider(url,context);p.timeout=Duration::from_secs(10);
    let failure=p.turn(&request(),&cancel,&mut CancelOnSecondResponse(cancel.clone(),0)).await.unwrap_err();
    assert!(failure.uncertain);assert_eq!(task.await.unwrap().len(),2);
    let(_directory,mut store)=retain(&capture);let retained=report(&mut store,failure.report_id.as_deref().unwrap());let facts=&retained["header"]["facts"];
    assert_eq!(facts["attempt_evidence"]["dispatch"]["attempt"],2);assert_eq!(facts["retry_decision"]["exchange_in_flight"],true);
    let dispatch=report(&mut store,retained["header"]["related"][0].as_str().unwrap());assert_eq!(dispatch["header"]["facts"]["stage"],"retry_dispatched");
}

#[tokio::test]
async fn large_decisive_unknown_event_is_retrievable_through_owner_facts_attachment(){
    let prefix=json!({"type":"future.progress","sequence_number":1,"details":"x".repeat(100_000)});
    let(url,task)=fixture(vec![(sse(prefix.clone())+&sse(overload()),"",false)]).await;let(context,capture)=reporting();
    let failure=recorded_provider(url,context).turn(&request(),&CancellationToken::new(),&mut Ignore).await.unwrap_err();
    assert_eq!(task.await.unwrap().len(),1);let(_directory,mut store)=retain(&capture);
    let retained=report(&mut store,failure.report_id.as_deref().unwrap());
    assert_eq!(retained["attachments"][0]["name"],"owner_facts");
    assert_eq!(retained["header"]["facts"]["attempt_evidence"]["first_retry_blocking_event"]["event"],prefix);
    assert_eq!(retained["header"]["facts"]["retry_decision"]["blockers"],json!(["unrecognized_event"]));
}

#[test]
fn conflict_reports_preserve_both_compared_representations(){
    let mut state=StreamState::default();let previous=message("before");let incoming=message("after");
    state.accept(json!({"type":"response.output_item.done","output_index":0,"item":previous})).unwrap();
    let duplicate=state.accept(json!({"type":"response.output_item.done","output_index":0,"item":incoming})).unwrap_err();
    assert_eq!(duplicate.facts["previous"],previous);assert_eq!(duplicate.facts["incoming"],incoming);
    let mut state=StreamState::default();state.accept(json!({"type":"response.output_item.done","output_index":0,"item":previous})).unwrap();
    let conflict=state.accept(json!({"type":"response.completed","response":{"status":"completed","output":[incoming]}})).unwrap_err();
    assert_eq!(conflict.facts["completed_items"],json!([previous]));assert_eq!(conflict.facts["snapshot"],json!([incoming]));assert_eq!(conflict.facts["first_mismatch_index"],0);
    let mut decoder=crate::text::Decoder::default();
    decoder.updates(&json!({"type":"response.reasoning_summary_text.delta","output_index":0,"summary_index":0,"delta":"first"}),true).unwrap();
    let summary=decoder.updates(&json!({"type":"response.output_item.done","output_index":0,"item":{"type":"reasoning","summary":[{"type":"summary_text","text":"other"}]}}),true).unwrap_err();
    assert_eq!(summary.facts["previous"],"first");assert_eq!(summary.facts["incoming"],"other");
    let(context,capture)=reporting();for mut failure in [duplicate,conflict,summary]{report_failure(&context,&mut failure,"fixture-secret",Some(1)).unwrap();}
    let(_directory,mut store)=retain(&capture);assert_eq!(reports(&mut store).len(),3);
}

#[tokio::test]
async fn cancellation_preserves_decoder_state_outside_dropped_exchange(){
    struct CancelOnProgress(CancellationToken);
    impl Observer for CancelOnProgress {fn emit(&mut self,event:Event<'_>){if matches!(event,Event::Stream{..}){self.0.cancel();}}}
    let first=sse(json!({"type":"response.created","response":{"output":[]}}));
    let partial="data: {\"message\":\"fixture-secret\", unfinished";
    let body=first+partial;
    let(url,task)=fixture(vec![(body,"",true)]).await;let(context,capture)=reporting();let cancel=CancellationToken::new();
    let failure=recorded_provider(url,context).turn(&request(),&cancel,&mut CancelOnProgress(cancel.clone())).await.unwrap_err();
    assert!(failure.uncertain);assert_eq!(task.await.unwrap().len(),1);
    let(_directory,mut store)=retain(&capture);let retained=report(&mut store,failure.report_id.as_deref().unwrap());let facts=&retained["header"]["facts"];
    assert_eq!(facts["attempt_evidence"]["phase"],"reading_response");
    assert_eq!(facts["attempt_evidence"]["decoder"]["pending_line_bytes"],partial.len());
    assert_eq!(facts["attempt_evidence"]["events_observed"],1);
    let bytes=STANDARD.decode(facts["decoder_units"][0]["data_base64"].as_str().unwrap()).unwrap();
    assert!(String::from_utf8_lossy(&bytes).contains("unfinished"));assert!(!String::from_utf8_lossy(&bytes).contains("fixture-secret"));
}

#[test]
fn decision_explains_guidance_precedence_veto_and_uninterpreted_stream(){
    let failure=Failure::new("provider_stream_error");let mut evidence=AttemptEvidence::default();
    evidence.observe(&json!({"type":"error","code":"server_is_overloaded","headers":{"retry-after":"12"}}));
    let decision=RetryDecision::response(&failure,&evidence,true,Some(Duration::from_secs(6)),false,false,1);
    assert_eq!(decision.facts["http_retry_after"]["seconds"],6);assert_eq!(decision.facts["stream_retry_after"]["seconds"],12);
    assert_eq!(decision.facts["provider_delay"]["seconds"],12);assert_eq!(decision.facts["selected_delay"]["seconds"],12);
    assert_eq!(decision.facts["stream_classification"],"parsed");assert_eq!(decision.facts["stream_veto"],false);
    for(invalid,veto,reason)in [(true,false,"invalid_http_retry_after"),(false,true,"http_provider_veto")]{
        let decision=RetryDecision::response(&failure,&evidence,true,None,invalid,veto,1);
        assert!(decision.delay.is_none());assert!(decision.withheld);assert_eq!(decision.facts["blockers"],json!([reason]));
    }
    let mut evidence=AttemptEvidence::default();evidence.observe(&json!({"type":"future.event"}));evidence.observe(&overload());
    let decision=RetryDecision::response(&failure,&evidence,true,None,false,false,1);
    assert_eq!(decision.facts["stream_classification"],"not_evaluated");assert_eq!(decision.facts["stream_veto"],Value::Null);
    assert_eq!(RetryDecision::transport(false,1).facts["blockers"],json!(["transport_outcome_uncertain"]));
    assert!(RetryDecision::transport(true,1).delay.is_some());
}

#[tokio::test]
async fn credential_expiry_between_attempts_preserves_previous_recovery_cause(){
    let(url,task)=fixture_http(vec![("busy".into(),"Retry-After: 2\r\n",false,"503 Service Unavailable")]).await;
    let(context,capture)=reporting();let mut p=recorded_provider(url,context);
    let now=std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    p.credentials=Credentials::new("fixture-secret".into(),now+1).unwrap();p.timeout=Duration::from_secs(10);
    let failure=p.turn(&request(),&CancellationToken::new(),&mut Ignore).await.unwrap_err();
    assert_eq!(failure.code,"credentials_expired");assert_eq!(task.await.unwrap().len(),1);
    let(_directory,mut store)=retain(&capture);let retained=report(&mut store,failure.report_id.as_deref().unwrap());
    assert_eq!(retained["header"]["facts"]["retry_decision"]["reason"],"credentials_expired_before_dispatch");
    assert_eq!(retained["header"]["facts"]["retry_decision"]["dispatch_started"],false);
    let previous=report(&mut store,retained["header"]["related"][0].as_str().unwrap());
    assert_eq!(previous["header"]["facts"]["retry_decision"]["action"],"retry_scheduled");
}

#[test]
fn provider_source_fingerprint_identifies_build_inputs_without_git(){
    use sha2::{Digest,Sha256};let mut hash=Sha256::new();
    for path in env!("MRC_TURN_PROVIDER_SOURCE_PATHS").split(','){
        let bytes=std::fs::read(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(path)).unwrap();
        hash.update((path.len() as u64).to_le_bytes());hash.update(path.as_bytes());
        hash.update((bytes.len() as u64).to_le_bytes());hash.update(bytes);
    }
    assert_eq!(format!("{:x}",hash.finalize()),env!("MRC_TURN_PROVIDER_SOURCES_SHA256"));
}

#[tokio::test]
async fn http_error_attachment_projects_fresh_chunked_ciphertext_before_retention(){
    use tokio::{io::{AsyncReadExt,AsyncWriteExt},net::TcpListener};
    for (body,readable) in [
        (json!({"error":{"message":"readable explanation fixture-secret","encrypted_content":"fresh-ciphertext-not-in-request"}}).to_string(),true),
        (json!({"error":{"message":"readable explanation","details":[
            {"encrypted_content":"fresh-ciphertext-not-in-request"},
            {"type":"response.reasoning.encrypted_content.delta","delta":"fresh-ciphertext-not-in-request"}
        ]}}).to_string(),true),
        (json!({"error":{"message":"ordinary explanation","code":"bad_request"}}).to_string(),true),
        ("unparsed fresh-ciphertext-not-in-request".into(),false),
        (json!({"encrypted_content":"fresh-ciphertext-not-in-request","padding":"x".repeat(65_536)}).to_string(),false),
    ] {
        let listener=TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url=format!("http://{}/",listener.local_addr().unwrap());
        let sent=body.clone();
        let task=tokio::spawn(async move {
            let(mut stream,_)=listener.accept().await.unwrap();
            let mut request=Vec::new();
            let end=loop {
                let mut bytes=[0;1024];let n=stream.read(&mut bytes).await.unwrap();assert!(n>0);
                request.extend_from_slice(&bytes[..n]);
                if let Some(end)=request.windows(4).position(|w|w==b"\r\n\r\n"){break end+4;}
            };
            let length=String::from_utf8_lossy(&request[..end]).lines().find_map(|line|
                line.to_ascii_lowercase().strip_prefix("content-length: ").map(|v|v.parse::<usize>().unwrap())).unwrap();
            while request.len()<end+length {
                let mut bytes=[0;1024];let n=stream.read(&mut bytes).await.unwrap();assert!(n>0);request.extend_from_slice(&bytes[..n]);
            }
            assert!(!String::from_utf8_lossy(&request).contains("fresh-ciphertext"));
            stream.write_all(b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\nx-request-id: split-error\r\nTransfer-Encoding: chunked\r\n\r\n").await.unwrap();
            // HTTP chunk boundaries split the sensitive key and its value.
            for part in sent.as_bytes().chunks(11) {
                stream.write_all(format!("{:x}\r\n",part.len()).as_bytes()).await.unwrap();
                stream.write_all(part).await.unwrap();stream.write_all(b"\r\n").await.unwrap();
            }
            stream.write_all(b"0\r\n\r\n").await.unwrap();
        });
        let(context,capture)=reporting();
        let failure=recorded_provider(url,context).turn(&request(),&CancellationToken::new(),&mut Ignore).await.unwrap_err();
        task.await.unwrap();assert_eq!(failure.code,"provider_request_rejected");assert!(!failure.uncertain);
        let detail=failure.provider_error.as_ref().unwrap();
        assert_eq!(detail["http_status"],400);assert_eq!(detail["request_id"],"split-error");
        assert_eq!(detail["source_bytes"],body.len());
        let(_directory,mut store)=retain(&capture);
        let final_report=report(&mut store,failure.report_id.as_deref().unwrap());
        assert_eq!(final_report["header"]["facts"]["retry_decision"]["action"],"stop");
        let mut found=false;
        for retained in reports(&mut store) {
            let id=retained["header"]["report_id"].as_str().unwrap();
            assert!(!retained["header"]["facts"].to_string().contains("fresh-ciphertext-not-in-request"));
            for attachment in retained["attachments"].as_array().into_iter().flatten().filter(|a|a["name"]=="response_body") {
                found=true;
                let chunk=query(&mut store,"read_evidence",json!({"report_id":id,"attachment":"response_body","offset":0,"length":65_536}));
                let bytes=STANDARD.decode(chunk["data_base64"].as_str().unwrap()).unwrap();
                assert_eq!(bytes.len() as u64,attachment["bytes_received"].as_u64().unwrap());
                let text=String::from_utf8(bytes).unwrap();
                assert!(!text.contains("fresh-ciphertext-not-in-request"));assert!(!text.contains("fixture-secret"));
                let projected:Value=serde_json::from_str(&text).unwrap();
                assert_eq!(retained["header"]["attachments"][0]["representation"],"serialized_facts");
                if readable {
                    assert_eq!(projected["representation"],"readable_json_projection");
                    assert!(projected["body"]["error"]["message"].as_str().unwrap().contains("explanation"));
                    assert!(projected["body"]["error"].get("encrypted_content").is_none());
                }else {
                    assert_eq!(projected["representation"],"extent_and_sha256_only");
                    assert_eq!(projected["source_sha256"],evidence::digest(body.as_bytes()));
                }
            }
        }
        assert!(found,"HTTP response attachment was not retrievable through Error");
    }
}

#[test]
fn decisions_match_existing_retry_policy_for_stream_prefixes(){
    let failure=Failure::new("provider_stream_error");
    for prefix in [vec![],vec![moderation_metadata()],vec![json!({"type":"response.created","response":{"output":[]}})],
        vec![json!({"type":"response.created"})],vec![json!({"type":"future.event"})],
        vec![json!({"type":"response.output_text.delta","delta":""})]] {
        for error in [overload(),json!({"type":"error","code":"rate_limit_exceeded"}),
            json!({"type":"error","code":"bad_request"}),
            json!({"type":"error","code":"server_is_overloaded","headers":{"x-retry-metadata":"NO_MORE_RETRY"}}),
            json!({"type":"error","error":{"code":42}})] {
            let mut events=prefix.clone();events.push(error);let mut evidence=AttemptEvidence::default();for event in &events{evidence.observe(event);}
            let decision=RetryDecision::response(&failure,&evidence,true,None,false,false,1);
            assert_eq!(decision.delay.is_some(),retryable_stream_rejection(&failure,&events));
        }
    }
}
