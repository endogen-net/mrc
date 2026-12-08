use super::*;
use crate::contract;
fn build() -> Build {
    let source = json!({"endpoint":{"command":"/unused", "args":[]},"config":{"database_path":"/unused"}});
    let request = json!({"trace_id":"11111111-1111-4111-8111-111111111111","protocol":"mrc-component","version":1,"operation":"build",
        "input":{"scope_id":"s","prompt":"CURRENT\n\"é","policies":[]},
        "config":{"state":source,"understanding":source,"policy":source,
            "replay_format":"openai_responses_v1","history_projection":"execution_replay_v1","budget_bytes":16777216}});
    contract::normalize(&request).unwrap_or_else(|_| panic!("test request")).build
}
fn message(role: &str, text: &str) -> Evidence {
    Evidence::Message { role:role.into(), content:json!(text) }
}
fn record(conversation: Vec<Evidence>) -> HistoryRecord {
    HistoryRecord { id:"i".into(),scope:"s".into(),ordinal:1,settled:true,outcome:Some("completed".into()),conversation,input:Value::Null,response:Value::Null,legacy:false }
}
fn snapshot(conversation: Vec<Evidence>) -> SourceSnapshot {
    SourceSnapshot { notes:vec![], policies:vec![], consolidation:None, history:vec![record(conversation)], after:0,through:1,bytes:10 }
}
fn continuation(output: Value) -> Evidence {
    Evidence::Continuation { provider:"openai_responses".into(),data:json!({"version":1,"provider":"openai_responses","output":output}) }
}
fn call(id: &str) -> Value {
    json!({"type":"function_call","status":"completed","call_id":id,"name":"read","arguments":"{\"p\":1}","namespace":"mrc","async":false,"extra":{"preserve":true}})
}
fn answer() -> Value {
    json!({"type":"message","role":"assistant","status":"completed","content":[{"type":"output_text","text":"answer","annotations":[]}],"provider_extra":123})
}
fn result(id: &str) -> Evidence { Evidence::ToolResult { id:id.into(), result:json!({"ok":true}) } }
fn run(build: &Build, snapshot: &SourceSnapshot) -> Result<Prepared, Outcome> { prepare(build, snapshot, &Cancellation::new(false), Some(Instant::now() + std::time::Duration::from_secs(120))) }
fn rejects(snapshot: SourceSnapshot, code: &str) {
    let error = run(&build(), &snapshot).err().expect("must reject"); assert_eq!(error.code,code);
}

#[test]
fn instruction_sections_omit_empty_text_and_keep_the_prompt_unchanged() {
    let mut b=build();
    let empty=SourceSnapshot{notes:vec![],policies:vec![],consolidation:None,history:vec![],after:0,through:0,bytes:0};
    let p=run(&b,&empty).unwrap_or_else(|_| panic!("valid instruction sections"));
    assert_eq!(p.instructions,"");
    b.additional_instructions="## Documents\n\nPlace them in docs/.".into();
    let p=run(&b,&empty).unwrap_or_else(|_| panic!("valid instruction sections"));
    assert_eq!(p.instructions,format!("# Goal instructions\n\n{}",b.additional_instructions));
    b.additional_instructions.clear();
    b.paths=serde_json::from_value(json!([{"path":"/tmp","working_directory":false}])).unwrap();
    let p=run(&b,&empty).unwrap_or_else(|_| panic!("valid instruction sections"));
    assert_eq!(p.instructions,format!("# Goal locations\n\n{}",serde_json::to_string(&b.paths).unwrap()));
    assert_eq!(p.history,json!([{"type":"message","message":{"role":"user","content":b.prompt}}]).as_array().unwrap().clone());
}

#[test]
fn canonical_continuation_and_correlated_results_preserved_without_projections() {
    let output = json!([{"type":"reasoning","encrypted_content":"opaque-required","future":[null,1]},call("a"),call("b")]);
    let data = json!({"version":1,"provider":"openai_responses","output":[call("a"),call("b")]});
    let snapshot = snapshot(vec![message("user","old prompt"), Evidence::Reasoning,
        continuation(output), result("a"),result("b"),continuation(json!([answer()]))]);
    let prepared = run(&build(), &snapshot).unwrap_or_else(|_| panic!("supported replay"));
    assert_eq!(prepared.history.len(),6); // user, canonical, results, canonical, current
    assert_eq!(prepared.history[1]["continuation"],data);
    assert_eq!(prepared.history[2]["id"],"a"); assert_eq!(prepared.history[3]["id"],"b");
    assert_eq!(prepared.reasoning,1);
    assert!(prepared.history.iter().all(|h| h["message"]["content"] != "answer"));
}

#[test]
fn authority_prompt_and_budget_are_exact() {
    let build = build();
    let mut snapshot = snapshot(vec![message("developer","expired path hints"),Evidence::Reasoning,
        message("user","old prompt"),message("assistant","old reply")]);
    snapshot.policies = vec![PolicyDocument { reference:PinnedPolicy { document:"p".into(),revision:1 }, content:"policy one".into() },
        PolicyDocument { reference:PinnedPolicy { document:"q".into(),revision:2 }, content:"policy two".into() }];
    snapshot.consolidation = Some(Consolidation { id:"c".into(),scope:"s".into(),revision:1,
        content:"past understanding".into(),through:0,boundary:None });
    let prepared = run(&build,&snapshot).unwrap_or_else(|_| panic!("valid"));
    assert_eq!(prepared.instructions,"policy one\n\npolicy two");
    assert_eq!(prepared.history.len(),4); assert_eq!(prepared.history[0]["message"]["role"],"user");
    assert_eq!(prepared.history.last().unwrap()["message"]["content"],build.prompt);
    let serialized = serde_json::to_vec(&json!({"instructions":prepared.instructions,"history":prepared.history})).unwrap();
    assert!(!String::from_utf8_lossy(&serialized).contains("expired path hints"));
    assert_eq!(prepared.used,serialized.len()); assert_eq!(prepared.developer,1); assert_eq!(prepared.reasoning,1);
    let mut exact = build; exact.limits.budget_bytes = prepared.used as u64;
    assert!(run(&exact,&snapshot).is_ok());
    exact.limits.budget_bytes -= 1;
    assert_eq!(run(&exact,&snapshot).err().unwrap().code,"budget_exceeded");
}

#[test]
fn incomplete_exchanges_are_excluded_atomically() {
    for conversation in [
        vec![continuation(json!([call("a")]))],
        vec![result("a")],
        vec![continuation(json!([call("a")])),result("a")],
        vec![continuation(json!([call("a"),call("b")])),result("b"),result("a")],
        vec![continuation(json!([call("a")])),result("a"),result("a")],
        vec![continuation(json!([call("a")])),result("a"),continuation(json!([call("a")])),result("a")],
        vec![continuation(json!([call("a")])),message("user","interrupt"),result("a")],
        vec![], vec![Evidence::Reasoning], vec![message("developer","old hints")],
    ] {
        let prepared = run(&build(), &snapshot(conversation)).unwrap_or_else(|_| panic!("can continue"));
        assert_eq!(prepared.history.len(), 1);
        assert_eq!(prepared.excluded[0].reason, "history_incomplete");
    }
    for outcome in ["failed","cancelled","limit","unknown"] {
        let mut s = snapshot(vec![message("user","possibly incomplete")]); s.history[0].outcome=Some(outcome.into());
        let prepared = run(&build(), &s).unwrap_or_else(|_| panic!("can continue"));
        assert_eq!(prepared.history.len(), 1);
        assert_eq!(prepared.excluded[0].reason, "not_completed");
    }
}

#[test]
fn ambiguous_projection_and_unsupported_message_are_not_silently_dropped() {
    rejects(snapshot(vec![continuation(json!([answer()])),message("assistant","answer")]),"history_unsupported");
    rejects(snapshot(vec![continuation(json!([call("a")])),Evidence::ToolCall,result("a")]),"history_unsupported");
    rejects(snapshot(vec![Evidence::Message { role:"user".into(),content:json!(["non-string"]) }]),"history_unsupported");
}

#[test]
fn malformed_or_incomplete_provider_output_rejected() {
    for output in [
        json!([{"type":"unknown"}]),json!([{"type":"message","role":"assistant","status":"in_progress","content":[]}]),
        json!([call("a"),call("a")]),json!([{"type":"function_call","status":"completed","call_id":"a","name":"read","arguments":"[]"}])
    ] { rejects(snapshot(vec![continuation(output)]),"continuation_invalid"); }
    for (field,value) in [("status",json!("incomplete")),("namespace",json!("wrong")),("async",json!(true)),("arguments",json!("bad-json"))] {
        let mut c=call("a"); c[field]=value;
        rejects(snapshot(vec![continuation(json!([c])),result("a")]),"continuation_invalid");
    }
    let mut e=continuation(json!([answer()]));
    if let Evidence::Continuation { provider,.. } = &mut e { *provider="wrong".into(); }
    rejects(snapshot(vec![e]),"continuation_invalid");
}

#[test]
fn assembly_observes_cancellation_and_shared_build_deadline() {
    let snapshot = snapshot(vec![message("user","old")]);
    let cancelled = prepare(&build(), &snapshot, &Cancellation::new(true), Some(Instant::now() + std::time::Duration::from_secs(120)));
    assert_eq!(cancelled.err().unwrap().code,"cancelled");
    let timed_out = prepare(&build(), &snapshot, &Cancellation::new(false), Some(Instant::now()));
    assert_eq!(timed_out.err().unwrap().code,"build_timeout");
}

#[test]
fn failed_and_pending_history_does_not_poison_later_completed_interactions() {
    let mut s = snapshot(vec![message("user", "last good"), message("assistant", "good reply")]);
    let mut failed = record(vec![message("user", "failed prompt"), continuation(json!([call("a")]))]);
    failed.id = "failed".into(); failed.outcome = Some("failed".into());
    s.history.push(failed);
    let mut incomplete = record(vec![message("user", "partial"), continuation(json!([call("a")]))]);
    incomplete.id = "partial".into(); s.history.push(incomplete);
    let mut pending = record(vec![message("user", "interrupted")]);
    pending.id = "pending".into(); pending.settled = false; pending.outcome = None;
    s.history.push(pending);
    s.history.push(record(vec![message("user", "recovered"), continuation(json!([call("a")])),
        result("a"), continuation(json!([answer()]))]));
    let original = format!("{:?}", s.history);
    let prepared = run(&build(), &s).unwrap_or_else(|_| panic!("can continue"));
    assert_eq!(prepared.excluded.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), vec!["failed", "partial", "pending"]);
    assert_eq!(prepared.history.len(), 7);
    assert_eq!(prepared.history[2]["message"]["content"], "recovered");
    assert_eq!(format!("{:?}", s.history), original);
}

fn conversational_build() -> Build {
    let mut b = build(); b.replay = ReplayFormat::ConversationV1;
    b.instructions = "current instructions".into(); b.additional_instructions = "## Work\n\nKeep documents in docs/.\nUse Unicode: λ".into(); b
}
fn retained_response(status: &str, texts: Vec<&str>) -> Value {
    json!({"run_id":"0123456789abcdef0123456789abcdef","output_delivery":"not_attempted",
        "summary":{"version":1,"status":status,"texts":texts,"turns":2,"tool_calls_completed":1,
            "error":if status == "final" {Value::Null} else {json!("provider_failed")},"effects_uncertain":false}})
}
#[test]
fn conversation_keeps_inputs_and_terminal_answer_not_execution_replay() {
    let mut s = snapshot(vec![message("user","old prompt"),message("developer","old hints"),
        continuation(json!([call("a")])),result("a"),Evidence::Reasoning,
        message("user","additional user message"),message("user","old prompt"),continuation(json!([answer()]))]);
    s.history[0].input = json!([{"type":"message","message":{"role":"user","content":"old prompt"}}]);
    s.history[0].response = retained_response("final",vec!["intermediate assistant text","confirmed final"]);
    let before = format!("{:?}",s.history);
    let prepared = run(&conversational_build(),&s).unwrap_or_else(|_|panic!("valid projection"));
    assert_eq!(prepared.instructions,format!("current instructions\n\n# Goal instructions\n\n{}",conversational_build().additional_instructions));
    assert_eq!(prepared.history,json!([
        {"type":"message","message":{"role":"user","content":"old prompt"}},
        {"type":"message","message":{"role":"user","content":"additional user message"}},
        {"type":"message","message":{"role":"user","content":"old prompt"}},
        {"type":"message","message":{"role":"assistant","content":"confirmed final"}},
        {"type":"message","message":{"role":"user","content":build().prompt}}
    ]).as_array().unwrap().clone());
    assert_eq!(prepared.developer,1); assert_eq!(prepared.reasoning,1); assert!(prepared.excluded.is_empty());
    assert_eq!(format!("{:?}",s.history),before);
}
#[test]
fn conversation_keeps_failed_user_requirements_even_without_receipts() {
    for outcome in ["failed","cancelled","limit","unknown"] {
        let mut s = snapshot(vec![]);
        s.history[0].outcome = Some(outcome.into());
        s.history[0].input = json!([{"type":"message","message":{"role":"user","content":"important requirement"}}]);
        s.history[0].response = retained_response("failed",vec!["partial output"]);
        let prepared = run(&conversational_build(),&s).unwrap_or_else(|_|panic!("valid failure"));
        assert_eq!(prepared.history[0]["message"]["content"],"important requirement");
        assert!(prepared.history[1]["message"]["content"].as_str().unwrap().contains(outcome));
        assert_eq!(prepared.history.len(),3); assert!(prepared.excluded.is_empty());
        assert!(!serde_json::to_string(&prepared.history).unwrap().contains("partial output"));
    }
    let mut s = snapshot(vec![message("user","pending input")]);
    s.history[0].settled=false;
    let p=run(&conversational_build(),&s).unwrap_or_else(|_|panic!("pending excluded"));
    assert_eq!(p.history.len(),1); assert_eq!(p.excluded[0].reason,"not_completed");
}
#[test]
fn conversation_missing_or_invalid_final_contract_is_explicit_not_guessed() {
    for response in [Value::Null,retained_response("failed",vec!["partial"]),retained_response("final",vec![])] {
        let mut s=snapshot(vec![message("user","old"),message("assistant","do not guess"),continuation(json!([answer()]))]);
        s.history[0].response=response;
        let p=run(&conversational_build(),&s).unwrap_or_else(|_|panic!("gap reported"));
        assert_eq!(p.excluded[0].reason,"history_incomplete");
        assert_eq!(p.history[0]["message"]["content"],"old");
        assert!(p.history.iter().all(|h|h["message"]["role"]!="assistant"));
    }
}
#[test]
fn conversation_rejects_unsupported_or_disagreeing_user_evidence() {
    let mut s=snapshot(vec![message("user","different")]);
    s.history[0].input=json!([{"type":"message","message":{"role":"user","content":"initial"}}]);
    assert_eq!(run(&conversational_build(),&s).err().unwrap().code,"history_unsupported");
    s.history[0].input=json!("unsupported input");
    assert_eq!(run(&conversational_build(),&s).err().unwrap().code,"history_unsupported");
}
#[test]
fn conversation_authority_consolidation_tail_prompt_and_budget_are_ordered() {
    let mut b=conversational_build();
    let mut s=snapshot(vec![message("user","tail")]);
    s.history[0].response=retained_response("final",vec!["tail answer"]);
    s.policies=vec![PolicyDocument {reference:PinnedPolicy {document:"p".into(),revision:1},content:"selected policy".into()}];
    s.consolidation=Some(Consolidation {id:"c".into(),scope:"s".into(),revision:1,content:"revisable past".into(),through:3,boundary:Some("covered".into())});
    s.after=3; s.through=4; s.history[0].ordinal=4;
    let p=run(&b,&s).unwrap_or_else(|_|panic!("valid"));
    assert_eq!(p.instructions,format!("current instructions\n\nselected policy\n\n# Goal instructions\n\n{}",b.additional_instructions));
    assert!(p.history[0]["message"]["content"].as_str().unwrap().contains("revisable past"));
    assert_eq!(p.history[1]["message"]["content"],"tail");
    assert_eq!(p.history.last().unwrap()["message"]["content"],b.prompt);
    assert_eq!(p.history.iter().filter(|h|h["message"]["content"]==b.prompt).count(),1);
    let stats=&p.stats;
    let parts: u64 = ["instructions","consolidation","history","prompt"].iter().map(|key|stats[key]["bytes"].as_u64().unwrap()).sum();
    assert_eq!(parts+stats["framing_bytes"].as_u64().unwrap(),p.used as u64);
    assert_eq!(stats["total_bytes"],p.used);
    assert_eq!(stats["instructions"]["additional_instructions_utf8_bytes"],b.additional_instructions.len());
    assert_eq!(stats["instructions"]["policy_count"],1);
    assert_eq!(stats["consolidation"]["items"],1);
    assert_eq!(stats["consolidation"]["revision"],1);
    assert_eq!(stats["consolidation"]["through_ordinal"],3);
    assert_eq!(stats["history"]["items"],2);
    assert_eq!(stats["history"]["after_ordinal"],3);
    assert_eq!(stats["history"]["through_ordinal"],4);
    assert_eq!(stats["history"]["bytes"],p.history[1..3].iter().map(|item|serde_json::to_vec(item).unwrap().len()).sum::<usize>());
    assert_eq!(stats["prompt"]["items"],1);
    assert!(!stats.to_string().contains("revisable past"));
    b.limits.budget_bytes=p.used as u64; assert!(run(&b,&s).is_ok());
    b.limits.budget_bytes-=1; assert_eq!(run(&b,&s).err().unwrap().code,"budget_exceeded");
}

#[test]
fn absent_consolidation_is_measured_without_inventing_a_revision() {
    let p=run(&conversational_build(),&snapshot(vec![message("user","tail")])).ok().unwrap();
    assert_eq!(p.stats["consolidation"]["bytes"],0);
    assert_eq!(p.stats["consolidation"]["items"],0);
    assert!(p.stats["consolidation"]["revision"].is_null());
    assert!(p.stats["consolidation"]["through_ordinal"].is_null());
    assert_eq!(p.stats["history"]["after_ordinal"],0);
    assert_eq!(p.stats["history"]["source_interactions"],1);
}

#[test]
fn unlimited_preparation_still_observes_cancellation() {
    let snapshot = snapshot(vec![]);
    assert!(prepare(&build(), &snapshot, &Cancellation::new(false), None).is_ok());
    assert_eq!(prepare(&build(), &snapshot, &Cancellation::new(true), None).err().unwrap().code, "cancelled");
}

#[test]
fn paths_are_in_instructions_once_and_have_exact_section_accounting() {
    let mut b = conversational_build();
    let paths = json!([
        {"path":"/example/project","working_directory":true,"description":"Main development directory"},
        {"path":"web:/var/www/mrc","working_directory":false}
    ]);
    b.paths = serde_json::from_value(paths.clone()).unwrap();
    let s = snapshot(vec![message("user", "earlier"), message("assistant", "answer")]);
    let p = run(&b, &s).unwrap_or_else(|_| panic!("path preparation"));
    let locations = p.instructions.split_once("# Goal locations\n\n").unwrap().1;
    assert_eq!(serde_json::from_str::<Value>(locations).unwrap(), paths);
    assert_eq!(p.instructions.matches("# Goal locations").count(), 1);
    assert!(p.history.iter().all(|h| !h.to_string().contains("/example/project")));
    let last = p.history.len()-1;
    assert_eq!(p.history[last]["message"]["content"], b.prompt);
    assert_eq!(p.stats["instructions"]["locations"], paths);
    assert_eq!(p.stats["instructions"]["locations_utf8_bytes"], "# Goal locations\n\n".len()+locations.len());
    let sum: u64 = ["instructions","consolidation","history","prompt"].iter()
        .map(|key| p.stats[*key]["bytes"].as_u64().unwrap()).sum();
    assert_eq!(sum + p.stats["framing_bytes"].as_u64().unwrap(), p.used as u64);
    b.limits.budget_bytes = p.used as u64 - 1;
    assert_eq!(run(&b, &s).err().unwrap().code, "budget_exceeded");
}
