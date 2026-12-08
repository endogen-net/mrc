//! One sequential worker per Flow, supervised as an ordinary Host activity.
use super::{client,store::Store,*};
use mrc_discovery_protocol::{interfaces::{host,turn}};
use serde_json::{Value,json};
use std::{fs::File,os::{fd::AsRawFd,unix::fs::OpenOptionsExt}};

pub(super) fn worker_lock(config:&Config,id:TraceId)->io::Result<File>{
    let path=std::path::Path::new(&config.database_path).with_extension(format!("{id}.worker"));
    let file=std::fs::OpenOptions::new().write(true).create(true).truncate(false).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(path)?;
    if unsafe{libc::flock(file.as_raw_fd(),libc::LOCK_EX|libc::LOCK_NB)}!=0{return Err(io::Error::last_os_error());}Ok(file)
}
pub(super) fn submission(mut package:mrc_discovery_protocol::interfaces::queue::QueuedSubmission,p:&Plan,actor:&str)->io::Result<mrc_discovery_protocol::interfaces::queue::QueuedSubmission>{
    let original=package.invocation.payload["input"]["prompt"].as_str().ok_or_else(||io::Error::other("step has no prompt"))?;
    let prompt=match p.phase {
        Phase::Prepare=>format!("Prepare supporting material for the task below; do NOT execute it. Work READ ONLY: inspect relevant source, documentation, public contracts and existing examples. Do not edit project files, run commands with effects, change configuration, submit work, or manage services. Return the supportive material in the requested JSON; Flow saves it, so you need not write any file. Include concrete file/declaration/document references, observed facts, ownership boundaries, constraints, useful implementation guidance and focused checks. Separate facts from assumptions; do not expand the original task. This is preparation, not verification or a guarantee of success. Return outcome ready with material, or decision_required with the exact unresolved user decision and gathered references. Do not infer a decision or schedule follow-ups.\n\nOriginal queued task:\n{original}"),
        Phase::Implement=>{
            let handoff=p.preparation.as_ref().ok_or_else(||io::Error::other("execution lacks preparation"))?;
            format!("Execute the ORIGINAL queued task below. Use the supporting material as referenced findings, not as authority to change the task or scope. Recheck facts where needed against current source. Perform appropriate focused implementation checks. There is no separate Flow verifier or automatic correction cycle.\n\nOriginal queued task:\n{original}\n\nSupporting material from preparation activity/State trace {}:\n{}",handoff.trace,handoff.preparation.material)
        },
        _=>return Err(io::Error::other("phase does not dispatch interactions")),
    };
    if prompt.len()>mrc_discovery_protocol::interfaces::submit::MAX_PROMPT{return Err(io::Error::other("Flow prompt exceeds ordinary submission bound"));}
    let input=&mut package.invocation.payload["input"];
    input["prompt"]=json!(prompt);
    input["actor"]=json!({"kind":"model","id":actor});
    input.as_object_mut().expect("input").remove("carry_forward");
    // Origin stays structured and the step's explicit selections are otherwise preserved.
    let phase=if p.phase==Phase::Prepare {mrc_discovery_protocol::interfaces::run::FlowPhase::Preparation}else{mrc_discovery_protocol::interfaces::run::FlowPhase::Implementation};
    input["submission"]=json!(mrc_discovery_protocol::interfaces::run::SubmissionOrigin{
        path:mrc_discovery_protocol::interfaces::run::SubmissionPath::Flow{flow_id:p.id,item_id:p.steps[p.index].item_id,phase},
        ..Default::default()
    });
    if p.phase==Phase::Prepare {
        if !input["overrides"].is_object(){input["overrides"]=json!({});}
        input["overrides"]["output_format"]=json!(turn::OutputFormat::JsonSchema{name:"flow_preparation".into(),schema:mrc_discovery_protocol::schemas::generated::<Preparation>(),strict:true});
    }
    Ok(package)
}
async fn monitor(config:&Config,trace:TraceId,cancel:&tokio_util::sync::CancellationToken)->io::Result<Option<host::ExitStatus>> {
    loop {
        if cancel.is_cancelled(){return Err(io::Error::other("Flow worker interrupted; child outcome remains unconfirmed"));}
        match client::host(config,fresh(),host::Command::Inspect{invocation_id:trace}).await.map_err(|error|{
            let f=client::boundary(&error);io::Error::other(client::BoundaryFailure{code:f.map_or("execution_failed",|f|f.code.as_str()).into(),uncertain:true,reports:f.map(|f|f.reports.clone()).unwrap_or_default(),detail:f.and_then(|f|f.detail.clone())})
        })? {
            host::Reply::Activity{activity,..} if activity.invocation_id==trace=>{
                if activity.state==host::ActivityState::Exited {
                    let exit=activity.result.ok_or_else(||io::Error::other("child settlement missing"))?;
                    if exit.exit_code==Some(0)&&exit.signal.is_none()&&!exit.uncertain&&!exit.cancellation_requested{return Ok(None);}
                    return Ok(Some(exit));
                }
                if activity.state==host::ActivityState::Interrupted{return Err(io::Error::other("Flow child interrupted; no replay"));}
            },_=>return Err(io::Error::other("Flow child inspection mismatch")),
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}
pub(super) async fn run(config:&Config,reference:&PlanRef,trace:TraceId,targets:&[mrc_discovery_protocol::output::Target],reporting:&mrc_reporting::Context,cancel:&tokio_util::sync::CancellationToken)->io::Result<Value>{
    let _lock=worker_lock(config,reference.id)?;
    let mut store=Store::open(&config.database_path)?;
    let p=store.get(reference.id)?;
    if p.worker!=Some(trace){return Err(io::Error::other("worker does not own this Flow generation"));}
    let publisher=mrc_output::Publisher::new(targets,trace,"mrc-flow",mrc_reporting::instance_id());
    super::diagnostics::emit(&publisher,&p,trace,ProgressEvent::Started);
    let work=async {
        loop {
            let p=store.get(reference.id)?;
            if let Some(job)=&p.job {
                if let Some(exit)=monitor(config,job.trace,cancel).await?{
                    let state=store.get(p.id)?;
                    if let Some(f)=state.child_failure.filter(|f|f.trace==job.trace){
                        return Err(io::Error::other(client::BoundaryFailure{code:f.code,uncertain:f.uncertain||exit.uncertain||exit.signal.is_some()||exit.cancellation_requested,reports:f.reports,detail:None}));
                    }
                    return Err(io::Error::other(format!("Flow child did not settle successfully: {}",json!(exit))));
                }
                let next=store.update(p.id,|p|{
                    if p.job.as_ref().map(|j|j.trace)!=Some(job.trace){return Err(io::Error::other("Flow child generation changed"));}
                    if p.last_implementation!=Some(job.trace)&&p.preparation.as_ref().map(|h|h.trace)!=Some(job.trace){return Err(io::Error::other("Flow child exited without committed required result"));}
                    p.job=None;p.child_failure=None;Ok(())
                })?;
                super::diagnostics::emit(&publisher,&next,trace,ProgressEvent::PhaseChanged);
                continue;
            }
            if p.blocked.is_some(){break;}
            if p.phase==Phase::Completed{
                // Receipts are needed only until the owner has committed its progress.
                client::accepted(config,host::Command::QueueData{command:mrc_discovery_protocol::interfaces::queue::SubmissionCommand::QueueRelease{queue_id:p.queue_id.clone(),owner_id:p.id}}).await?;
                break;
            }
            // A pause waits for already dispatched work, but dispatches nothing else.
            if (p.paused||cancel.is_cancelled())&&p.job.is_none(){break;}
            if p.phase==Phase::CompleteStep {
                client::accepted(config,host::Command::QueueData{command:mrc_discovery_protocol::interfaces::queue::SubmissionCommand::QueueComplete{queue_id:p.queue_id.clone(),owner_id:p.id,item_id:p.steps[p.index].item_id}}).await?;
                let next=store.update(p.id,|p|{
                    p.finished.push(Finished{item_id:p.steps[p.index].item_id,implementation:p.last_implementation.expect("implemented"),preparation:p.preparation.take().expect("prepared")});
                    p.index+=1;p.last_implementation=None;
                    p.phase=if p.index==p.steps.len(){Phase::Completed}else{Phase::Prepare};Ok(())
                })?;
                // Keep the finished item's identities in its event even though
                // the committed plan has already advanced to the next index.
                let mut finished=p;finished.finished=next.finished.clone();
                super::diagnostics::emit(&publisher,&finished,trace,ProgressEvent::StepFinished);
                super::diagnostics::emit(&publisher,&next,trace,ProgressEvent::PhaseChanged);
                continue;
            }
            if p.job.is_none(){
                client::accepted(config,host::Command::QueueData{command:mrc_discovery_protocol::interfaces::queue::SubmissionCommand::QueueActivate{queue_id:p.queue_id.clone(),owner_id:p.id,item_id:p.steps[p.index].item_id}}).await?;
                let package=client::package(config,&p.queue_id,p.steps[p.index].item_id).await?;
                let package=submission(package,&p,&config.runtime.actor_id)?;
                let job_trace=fresh();
                let payload=json!({"protocol":"mrc-component","version":1,"trace_id":job_trace,"operation":"flow_child",
                    "input":ChildInput{plan:PlanRef{id:p.id},worker:trace,invocation:package.invocation},"config":config});
                if serde_json::to_vec(&payload).map_err(native)?.len()>4*1024*1024{return Err(io::Error::other(client::BoundaryFailure{code:"input_limit".into(),uncertain:false,reports:vec![],detail:None}));}
                // Write intent before admission. A crash here never authorizes replay.
                let committed=store.update(p.id,|p|{
                    if p.paused||cancel.is_cancelled(){return Ok(());}
                    p.child_failure=None;p.job=Some(Job{trace:job_trace,invocation_id:None});Ok(())
                })?;
                if committed.job.is_none(){break;}
                let reply=client::host(config,job_trace,host::Command::SubmitChild{
                    invocation:host::Invocation{reporting_component:Some("mrc-flow".into()),retention:Default::default(),endpoint:config.worker_endpoint.clone(),cwd:None,payload},
                    session_id:p.session_id.clone(),unit_id:trace,mailbox:true,required_registrations:vec![]
                }).await;
                match reply {
                    Ok(host::Reply::Submitted{invocation_id}) if invocation_id==job_trace=>{
                        store.update(p.id,|p|{p.job.as_mut().ok_or_else(||io::Error::other("dispatch intent missing"))?.invocation_id=Some(job_trace);Ok(())})?;
                    },
                    Err(error)=>{
                        if !client::uncertain(&error){store.update(p.id,|p|{p.job=None;p.child_failure=None;Ok(())})?;}
                        return Err(error);
                    },_=>return Err(io::Error::other("child admission receipt mismatch; no replay")),
                }
                let dispatched=store.get(p.id)?;
                super::diagnostics::emit(&publisher,&dispatched,trace,ProgressEvent::Dispatched);
                continue;
            }

        }
        Ok::<_,io::Error>(())
    }.await;
    if let Err(error)=&work {
      if !cancel.is_cancelled() {
        let report=reporting.error("execution_failed","Flow stopped without advancing its step",client::facts(error),None,client::uncertain(error)).map_err(native)?;
        store.update(reference.id,|p|{if p.job.is_some()||client::uncertain(error){p.blocked=Some(error.to_string());}p.paused=true;p.report_refs.push(report.id().into());Ok(())})?;
    }
      }
    let state=store.update(reference.id,|p|{p.paused=work.is_err()||p.phase!=Phase::Completed;Ok(())})?;
    let event=if state.blocked.is_some(){ProgressEvent::Blocked}else if work.is_err(){ProgressEvent::Paused}else if state.phase==Phase::Completed{ProgressEvent::Completed}else if cancel.is_cancelled(){ProgressEvent::Interrupted}else{ProgressEvent::Paused};
    super::diagnostics::emit(&publisher,&state,trace,event);
    work?;
    if state.phase==Phase::Completed {store.remove_completed(reference.id)?;}
    Ok(json!(Status::from(&state)))
}
