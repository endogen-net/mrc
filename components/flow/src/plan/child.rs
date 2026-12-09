//! Required Submit/Run exchange owned by Flow, under a Host-owned child activity.
use super::*;
use serde_json::{Value,json};
use mrc_wire_session::run;
use mrc_discovery_protocol::{interfaces::mailbox, validation::Validate};
pub(super) async fn run(config:&Config,input:&ChildInput,trace:TraceId,targets:&[mrc_discovery_protocol::output::Target],binding:Option<&mailbox::Binding>,cancel:&tokio_util::sync::CancellationToken)->io::Result<Value>{
    let result=execute(config,input,trace,targets,binding,cancel).await;
    if let Err(error)=&result {
        let f=client::boundary(error);
        let receipt=ChildFailure{trace,code:f.map_or("execution_failed",|f|f.code.as_str()).into(),uncertain:client::uncertain(error),reports:f.map(|f|f.reports.clone()).unwrap_or_default()};
        let saved=store::Store::open(&config.database_path).and_then(|mut store|store.update(input.plan.id,|p|{
            // Rejection of a duplicate never overwrites a committed successful result.
            if p.job.as_ref().map(|j|j.trace)==Some(trace)&&p.last_implementation!=Some(trace)&&p.preparation.as_ref().map(|h|h.trace)!=Some(trace){p.child_failure=Some(receipt);}Ok(())
        }));
        if let Err(storage)=saved{
            let context=mrc_reporting::Reporter::new("mrc-flow",env!("CARGO_PKG_VERSION")).context(Some(trace),None,Some("retain_child_failure".into()));
            let mut facts=mrc_reporting::io_facts(&storage);facts.insert("primary_failure".into(),json!(client::facts(error)));
            let _=context.error("database_error","Flow child failure could not be committed",facts,None,true);
        }
    }
    result
}
async fn execute(config:&Config,input:&ChildInput,trace:TraceId,targets:&[mrc_discovery_protocol::output::Target],binding:Option<&mailbox::Binding>,cancel:&tokio_util::sync::CancellationToken)->io::Result<Value>{
    let mut store=store::Store::open(&config.database_path)?;
    let p=store.get(input.plan.id)?;
    if p.job.as_ref().map(|j|j.trace)!=Some(trace){return Err(io::Error::other("Flow child does not own this dispatch"));}
    if p.preparation.as_ref().is_some_and(|h|h.trace==trace)||p.last_implementation==Some(trace){return Err(io::Error::other("Flow child result already committed; no replay"));}
    if let Some(f)=p.child_failure{return Err(io::Error::other(client::BoundaryFailure{code:f.code,uncertain:f.uncertain,reports:f.reports,detail:None}));}
    let phase=p.phase;
    if !matches!(phase,Phase::Prepare|Phase::Implement){return Err(io::Error::other("Flow child phase already committed; no replay"));}
    let mut payload=input.invocation.payload.clone();
    payload["trace_id"]=json!(trace);payload["output_targets"]=json!(targets);payload["result_delivery"]=json!("stdout");
    payload["config"]["output_mode"]=json!("single");
    let rejected=|detail:&str|io::Error::new(io::ErrorKind::InvalidInput,client::BoundaryFailure{
        code:"input_invalid".into(),uncertain:false,reports:vec![],detail:Some(detail.into()),
    });
    let binding=binding.ok_or_else(||rejected("Flow child requires its exact Mailbox binding"))?;
    binding.validate().map_err(|e|rejected(&e.to_string()))?;
    if binding.invocation_id!=trace{return Err(rejected("Flow Mailbox correlation mismatch"));}
    if binding.session_id.as_deref()!=Some(p.session_id.as_str()){return Err(rejected("Flow Mailbox session mismatch"));}
    payload["mailbox"]=json!(binding);
    let endpoint=crate::run_endpoint::Endpoint{command:input.invocation.endpoint.command.clone(),args:input.invocation.endpoint.args.clone(),ssh:input.invocation.endpoint.ssh.clone()};
    // Queue submissions are unresolved; their configured directory belongs to Submit.
    if input.invocation.cwd.is_some(){return Err(io::Error::other("Flow Submit endpoint cannot override the prepared working directory"));}
    let reply=crate::run_endpoint::invoke_submission(&endpoint,&payload,cancel).await.map_err(|f|io::Error::other(client::BoundaryFailure{code:f.code.into(),uncertain:f.effects_uncertain,reports:f.report_refs,detail:None}))?;
    if reply.outcome!=crate::run_endpoint::Outcome::Final{return Err(io::Error::other(client::BoundaryFailure{code:"dependency_error".into(),uncertain:reply.effects_uncertain,reports:reply.report_refs,detail:None}));}
    let product:run::Product=serde_json::from_value(reply.result).map_err(native)?;
    let run::ResponseResult::Complete(result)=product.result else{return Err(io::Error::other("Run result incomplete"));};
    if !result.result_complete{return Err(io::Error::other("Run application result incomplete"));}
    let preparation=if phase==Phase::Prepare {
        let text=result.texts.last().ok_or_else(||io::Error::other("preparation text missing"))?;
        Some(mrc_discovery_protocol::codec::decode_detailed::<Preparation>(text.as_bytes(),131072).map_err(native)?)
    }else{None};
    store.update(p.id,|p|{
        if p.job.as_ref().map(|j|j.trace)!=Some(trace)||p.phase!=phase{return Err(io::Error::other("Flow dispatch changed before result commit"));}
        match phase {
            Phase::Prepare=>{let preparation=preparation.unwrap();preparation.validate().map_err(native)?;
                if preparation.outcome==PreparationOutcome::DecisionRequired{p.blocked=Some("preparation requires a user decision; read supporting material".into());p.paused=true;}else{p.phase=Phase::Implement;}
                p.preparation=Some(Handoff{trace,preparation});},
            Phase::Implement=>{p.last_implementation=Some(trace);p.phase=Phase::CompleteStep;},
            _=>unreachable!(),
        }Ok(())
    })?;
    Ok(json!({"result_complete":true}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn required_stdout_commits_without_broker_or_output_viewers() {
        let dir=std::env::temp_dir().join(format!("mrc-flow-child-{}",fresh()));std::fs::create_dir(&dir).unwrap();
        let script=dir.join("submit.py");
        std::fs::write(&script,r#"import sys,json
r=json.loads(sys.stdin.readline())
assert r['mailbox']['invocation_id']==r['trace_id']
assert r['mailbox']['socket_path'].endswith('/consumer.sock')
assert 'control' not in r['config']
from pathlib import Path
Path(__file__).with_suffix('.invoked').touch()
print(json.dumps({'protocol':'mrc-component','version':1,'trace_id':r['trace_id'],'request_id':r['request_id'],'result':{'result_complete':True,'run_id':'a'*32,'turns':1,'tool_calls_completed':0,'texts':[json.dumps({'outcome':'ready','material':'verified fixture'})]}}))
"#).unwrap();
        let config:Config=serde_json::from_value(json!({"database_path":dir.join("flow.sqlite"),"worker_endpoint":{"command":"/bin/false","args":[]},"runtime":{"host_socket_path":dir.join("absent-host"),"broker_socket_path":dir.join("absent-broker"),"submit_endpoint":{"command":"/bin/false","args":[]},"submission":{"setup_endpoint":{"command":"/bin/false","args":[]},"auth_endpoint":{"command":"/bin/false","args":[]},"consolidate_endpoint":{"command":"/bin/false","args":[]}},"runtime_directory":dir,"actor_id":"flow","timeout_seconds":10,"collection_max_bytes":1048576}})).unwrap();
        let mut store=store::Store::create(&config.database_path).unwrap();
        let mut p=Plan::new(fresh(),PlanInput{queue_id:"queue".into(),session_id:"session".into(),steps:vec![Step{item_id:fresh()}]});
        let trace=fresh();let worker=fresh();p.worker=Some(worker);p.job=Some(Job{trace,invocation_id:Some(trace)});store.insert(&p).unwrap();
        let mut input=ChildInput{plan:PlanRef{id:p.id},worker,invocation:mrc_wire_host::host::Invocation{reporting_component:None,retention:Default::default(),endpoint:mrc_discovery_protocol::interfaces::invocation::Endpoint{client:None,command:"/usr/bin/python3".into(),args:vec![script.display().to_string()],ssh:None,discovery:Default::default()},cwd:None,payload:json!({"protocol":"mrc-component","version":1,"trace_id":trace,"operation":"run","input":{},"config":{}})}};
        let cancel=tokio_util::sync::CancellationToken::new();
        let missing=execute(&config,&input,trace,&[],None,&cancel).await.unwrap_err();
        assert!(!client::uncertain(&missing));assert_eq!(client::boundary(&missing).unwrap().code,"input_invalid");
        let mut binding=mailbox::Binding{mailbox_id:mailbox::Reference{service_id:"00000000-0000-4000-8000-000000000099".parse().unwrap(),allocation:1.try_into().unwrap()},socket_path:dir.join("consumer.sock").display().to_string(),invocation_id:fresh(),session_id:Some("session".into())};
        assert!(execute(&config,&input,trace,&[],Some(&binding),&cancel).await.is_err());
        binding.invocation_id=trace;binding.session_id=Some("other-session".into());
        assert!(execute(&config,&input,trace,&[],Some(&binding),&cancel).await.is_err());
        assert!(!script.with_extension("invoked").exists(),"invalid binding reached Submit");
        binding.session_id=Some("session".into());
        run(&config,&input,trace,&[],Some(&binding),&cancel).await.unwrap();
        let saved=store.get(p.id).unwrap();assert_eq!(saved.phase,Phase::Implement);assert_eq!(saved.preparation.unwrap().preparation.material,"verified fixture");
        assert!(run(&config,&input,trace,&[],Some(&mailbox::Binding{mailbox_id:mailbox::Reference{service_id:"00000000-0000-4000-8000-000000000099".parse().unwrap(),allocation:1.try_into().unwrap()},socket_path:dir.join("consumer.sock").display().to_string(),invocation_id:trace,session_id:Some("session".into())}),&tokio_util::sync::CancellationToken::new()).await.is_err());
        // Required failure receipt survives for the worker, and a repeated child
        // invocation cannot dispatch the failed Submit attempt again.
        std::fs::write(&script,r#"import sys,json
from pathlib import Path
r=json.loads(sys.stdin.readline())
p=Path(__file__).with_suffix('.count');p.write_text(str(int(p.read_text())+1) if p.exists() else '1')
print(json.dumps({'protocol':'mrc-message','version':2,'record':'report','report_id':'00000000-0000-4000-8000-000000000001','instance_id':'00000000-0000-4000-8000-000000000002','component':'mrc-submit','component_version':'1','timestamp_ms':1,'level':'error','disposition':'terminal','code':'input_invalid','message':'fixture rejection','facts_version':1,'facts':{},'outcome':'rejected','trace_id':r['trace_id'],'request_id':r['request_id']}),file=sys.stderr)
sys.exit(2)
"#).unwrap();
        let mut failed=Plan::new(fresh(),PlanInput{queue_id:"queue".into(),session_id:"session".into(),steps:vec![Step{item_id:fresh()}]});let failed_trace=fresh();
        failed.worker=Some(worker);failed.job=Some(Job{trace:failed_trace,invocation_id:Some(failed_trace)});store.insert(&failed).unwrap();input.plan.id=failed.id;
        for _ in 0..2{
            let error=run(&config,&input,failed_trace,&[],Some(&mailbox::Binding{mailbox_id:mailbox::Reference{service_id:"00000000-0000-4000-8000-000000000099".parse().unwrap(),allocation:1.try_into().unwrap()},socket_path:dir.join("consumer.sock").display().to_string(),invocation_id:failed_trace,session_id:Some("session".into())}),&tokio_util::sync::CancellationToken::new()).await.unwrap_err();
            assert!(!client::uncertain(&error));
        }
        assert_eq!(std::fs::read_to_string(script.with_extension("count")).unwrap(),"1");
        let receipt=store.get(failed.id).unwrap().child_failure.unwrap();assert!(!receipt.uncertain);assert_eq!(receipt.reports,vec!["00000000-0000-4000-8000-000000000001"]);
        drop(store);std::fs::remove_dir_all(dir).unwrap();
    }
}
