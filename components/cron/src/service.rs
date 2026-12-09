//! One daemon owns all entry triggers, including manual starts. No per-entry tasks.
use crate::{client::{host_call,Failure}, fresh, native, store::{Store,lock}};
use mrc_wire_automation::cron::*;
use mrc_wire_host::host;
use protocol::{validation::Validate, TraceId};
use std::{collections::BTreeMap, io, path::Path, fs::File, os::unix::fs::{FileTypeExt,PermissionsExt}, time::{Duration,Instant}};
use tokio::{net::{UnixListener,UnixStream},io::{AsyncReadExt,AsyncWriteExt,AsyncBufReadExt,BufReader}};

pub struct Prepared {
    listener:UnixListener, _lock:File, config:DaemonConfig, store:Store,
    // Runtime-only timing; deliberately reconstructed with fresh waits at startup.
    next:BTreeMap<String,Instant>,
    publisher:mrc_output::Publisher,
}
fn reset(next:&mut BTreeMap<String,Instant>, entry:&Entry, now:Instant) {
    next.remove(&entry.id.to_string());
    if entry.spec.enabled {
        if let Schedule::Interval{seconds}=entry.spec.schedule {
            next.insert(entry.id.to_string(),now+Duration::from_secs(seconds));
        }
    }
}
pub fn prepare(config:DaemonConfig)->io::Result<Prepared> {
    config.validate().map_err(native)?;
    let path=Path::new(&config.socket_path);
    let socket_lock=lock(&path.with_extension("lock"))?;
    let store=Store::open(Path::new(&config.database_path))?;
    let mut next=BTreeMap::new();
    for entry in store.all()? {
        // Verify stored submissions against the currently configured composer too.
        mrc_tool_runtime::compose_submission_as(&config.runtime,&entry.spec.submission,fresh(),&entry.actor_id).map_err(native)?;
        reset(&mut next,&entry,Instant::now());
    }
    match std::fs::symlink_metadata(path) {
        Ok(metadata)=>{
            if !metadata.file_type().is_socket(){return Err(io::Error::other("cron socket path is occupied by a non-socket"));}
            match std::os::unix::net::UnixStream::connect(path) {
                Ok(_)=>return Err(io::Error::new(io::ErrorKind::AddrInUse,"cron listener already responds")),
                Err(e) if matches!(e.kind(),io::ErrorKind::ConnectionRefused|io::ErrorKind::NotFound)=>std::fs::remove_file(path)?,
                Err(e)=>return Err(e),
            }
        },
        Err(e) if e.kind()==io::ErrorKind::NotFound=>{},Err(e)=>return Err(e),
    }
    let listener=UnixListener::bind(path)?;
    if let Err(error)=std::fs::set_permissions(path,std::fs::Permissions::from_mode(0o600)) {
        if let Err(cleanup)=std::fs::remove_file(path){return Err(io::Error::other(format!("{error}; socket cleanup also failed: {cleanup}")));}
        return Err(error);
    }
    let publisher=mrc_output::Publisher::new(&config.output_targets,fresh(),"mrc-crond",mrc_reporting::instance_id());
    Ok(Prepared{listener,_lock:socket_lock,config,store,next,publisher})
}
fn report(code:&str,error:&(dyn std::error::Error+'static),uncertain:bool)->io::Result<Reply> {
    let context=mrc_reporting::Reporter::new("mrc-crond",env!("CARGO_PKG_VERSION")).context(None,None,None);
    report_in(&context,Default::default(),code,error,uncertain,None)
}
fn report_in(context:&mrc_reporting::Context,mut facts:serde_json::Map<String,serde_json::Value>,code:&str,error:&(dyn std::error::Error+'static),uncertain:bool,cause:Option<&str>)->io::Result<Reply> {
    // Linked boundary reports already retain their native evidence. Add only
    // this owner's operation/resource context; do not copy that evidence again.
    if cause.is_none(){facts.extend(mrc_reporting::native_facts(error));}
    facts.insert("effects_uncertain".into(),uncertain.into());
    let mut header=context.header(protocol::report::Level::Error,protocol::report::Disposition::Observation,code,"Cron operation failed",facts)?;
    header.causes=cause.map(|id|vec![id.into()]);
    let report=context.emit(header)?;
    Ok(Reply::Error{code:code.parse().expect("Wire code"),effects_uncertain:uncertain,report_id:report.id().into()})
}
async fn trigger(runtime:&mrc_wire_routing::tool_runtime::ClientConfig,entry:&Entry,trace:TraceId)->Result<Reply,Failure> {
    let queue=&entry.spec.queue_id;
    if entry.spec.skip_if_queued {
        match host_call(&runtime.host_socket_path,trace,host::Command::QueueData{command:mrc_wire_host::queue::SubmissionCommand::QueueContainsOrigin{queue_id:queue.clone(),origin_id:entry.id}},runtime.timeout_seconds,false).await? {
            host::Reply::QueueData{result:mrc_wire_host::queue::SubmissionResult::Origin{queue_id,origin_id,present}} if &queue_id==queue && origin_id==entry.id=>{
                if present{return Ok(Reply::Triggered{id:entry.id,disposition:TriggerDisposition::Skipped,invocation_id:None});}
            },
            _=>return Err(Failure{report_id:None,error:io::Error::other("Queue origin receipt mismatch"),effects_uncertain:false}),
        }
    }
    let mut payload=mrc_tool_runtime::compose_submission_as(runtime,&entry.spec.submission,trace,&entry.actor_id).map_err(|e|Failure{report_id:None,error:native(e),effects_uncertain:false})?;
    payload["input"]["submission"]["path"]=serde_json::json!("queue");
    let submission=mrc_wire_host::queue::QueuedSubmission{text:entry.spec.submission.prompt.clone(),
        origin_id:Some(entry.id), queue_id:queue.clone(), mailbox:true,
        invocation:host::Invocation{reporting_component:Some("mrc-submit".into()),retention:protocol::interfaces::invocation::Retention::Prepared,endpoint:runtime.submit_endpoint.clone(),cwd:None,payload},
    };
    match host_call(&runtime.host_socket_path,trace,host::Command::QueueAppend{submission},runtime.timeout_seconds,true).await? {
        host::Reply::Queue{status} if &status.queue_id==queue=>Ok(Reply::Triggered{id:entry.id,disposition:TriggerDisposition::Enqueued,invocation_id:Some(trace)}),
        _=>Err(Failure{report_id:None,error:io::Error::other("Queue append receipt mismatch"),effects_uncertain:true}),
    }
}
// Only owner-known selectors, never submission prompts or full specifications.
fn command_context(command:&Command)->(&'static str,serde_json::Map<String,serde_json::Value>) {
    let (operation,facts)=match command {
        Command::Add(spec)=>("add",serde_json::json!({"queue_id":spec.queue_id})),
        Command::Update{id,spec}=>("update",serde_json::json!({"schedule_id":id,"queue_id":spec.queue_id})),
        Command::List{queue_id,after_id}=>("list",serde_json::json!({"queue_id":queue_id,"after_id":after_id})),
        Command::Read{id}=>("read",serde_json::json!({"schedule_id":id})),
        Command::Delete{id}=>("delete",serde_json::json!({"schedule_id":id})),
        Command::Start{id}=>("start",serde_json::json!({"schedule_id":id})),
    };
    (operation,facts.as_object().unwrap().clone())
}
impl Prepared {
    async fn dispatch(&mut self,command:Command,request_id:TraceId,context:&mrc_reporting::Context,facts:&serde_json::Map<String,serde_json::Value>)->io::Result<Reply> {
        let failure=|code:&str,error:&(dyn std::error::Error+'static),uncertain|report_in(context,facts.clone(),code,error,uncertain,None);
        // Operational validity is checked before any entry mutation.
        if let Command::Add(spec)|Command::Update{spec,..}=&command {
            if let Err(error)=mrc_tool_runtime::compose_submission(&self.config.runtime,&spec.submission,fresh()){return failure("input_invalid",&error,false);}
        }
        let result:io::Result<Option<Reply>>=match command {
            Command::Add(spec)=>{
                let entry=Entry{id:fresh(),actor_id:self.config.runtime.actor_id.clone(),spec};
                self.store.insert(&entry).map(|()|{reset(&mut self.next,&entry,Instant::now());Some(Reply::Entry{entry})})
            },
            Command::Update{id,spec}=>{
                let previous=match self.store.get(id){Ok(entry)=>entry,Err(error)=>return failure("database_error",&error,true)};
                let Some(previous)=previous else{return failure("not_found",&io::Error::other("cron entry not found"),false);};
                let entry=Entry{id,actor_id:previous.actor_id,spec};
                self.store.update(&entry).map(|found|if found{reset(&mut self.next,&entry,Instant::now());Some(Reply::Entry{entry})}else{None})
            },
            Command::List{queue_id,after_id}=>self.store.all().map(|entries|{
                let mut entries:Vec<_>=entries.into_iter().filter(|e|queue_id.as_ref().is_none_or(|q|&e.spec.queue_id==q) && after_id.is_none_or(|id|e.id.to_string()>id.to_string())).collect();
                let more=entries.len()>16;entries.truncate(16);let next_after=if more{entries.last().map(|e|e.id)}else{None};Some(Reply::Entries{entries,next_after})
            }),
            Command::Read{id}=>self.store.get(id).map(|e|e.map(|entry|Reply::Entry{entry})),
            Command::Delete{id}=>self.store.delete(id).map(|found|if found{self.next.remove(&id.to_string());Some(Reply::Deleted{id})}else{None}),
            Command::Start{id}=>match self.store.get(id) {
                Err(error)=>Err(error),Ok(None)=>Ok(None),Ok(Some(entry))=>{
                    let trace=fresh();
                    let context=mrc_reporting::Reporter::new("mrc-crond",env!("CARGO_PKG_VERSION")).context(Some(trace),Some(request_id.to_string()),Some("start".into()));
                    let mut facts=facts.clone();facts.insert("queue_id".into(),entry.spec.queue_id.clone().into());
                    return match trigger(&self.config.runtime,&entry,trace).await {
                        Ok(reply)=>Ok(reply),Err(failure)=>report_in(&context,facts,"dependency_error",&failure.error,failure.effects_uncertain,failure.report_id.as_deref()),
                    };
                },
            },
        };
        match result {Ok(Some(reply))=>Ok(reply),Ok(None)=>failure("not_found",&io::Error::other("cron entry not found"),false),Err(error)=>failure("database_error",&error,true)}
    }
    async fn connection(&mut self,mut stream:UnixStream)->io::Result<()> {
        let read=async {
            let mut bytes=Vec::new();
            let mut reader=BufReader::new((&mut stream).take((MAX_REQUEST+2) as u64));
            reader.read_until(b'\n',&mut bytes).await?;
            if bytes.last()!=Some(&b'\n') || bytes.len()>MAX_REQUEST+1 || !reader.buffer().is_empty(){return Err(io::Error::other("invalid cron request framing or bound"));}
            protocol::codec::decode_detailed::<Request>(&bytes,MAX_REQUEST).map_err(native)
        };
        let request=match tokio::time::timeout(Duration::from_secs(5),read).await {
            Ok(Ok(request))=>request,
            Ok(Err(error))=>{report("input_invalid",&error,false)?;return Ok(());},
            Err(error)=>{report("input_invalid",&error,false)?;return Ok(());},
        };
        let (operation,facts)=command_context(&request.command);
        let context=mrc_reporting::Reporter::new("mrc-crond",env!("CARGO_PKG_VERSION")).context(None,Some(request.request_id.to_string()),Some(operation.into()));
        let reply=self.dispatch(request.command,request.request_id,&context,&facts).await?;
        let response=Response{protocol:Protocol::Cron,version:VERSION,request_id:request.request_id,reply};
        let mut bytes=protocol::codec::encode(&response,MAX_RESPONSE).map_err(native)?;bytes.push(b'\n');
        match tokio::time::timeout(Duration::from_secs(5),stream.write_all(&bytes)).await {
            Ok(Ok(()))=>{},Ok(Err(error))=>{report_in(&context,facts,"output_delivery_failed",&error,true,None)?;},Err(error)=>{report_in(&context,facts,"output_delivery_failed",&error,true,None)?;},
        }
        Ok(())
    }
    async fn tick(&mut self)->io::Result<()> {
        let now=Instant::now();
        // Process one ready entry, then return to signal/control selection.
        let ready=self.next.iter().filter(|(_,at)|**at<=now).min_by_key(|(_,at)|**at).map(|(id,_)|id.clone());
        let Some(id)=ready else{return Ok(());};
        let id:TraceId=id.parse().expect("stored UUID");
        let entry=self.store.get(id)?.expect("timer owns existing entry");
        let trace=fresh();
        let context=mrc_reporting::Reporter::new("mrc-crond",env!("CARGO_PKG_VERSION")).context(Some(trace),None,Some("tick".into()));
        let facts=serde_json::json!({"schedule_id":entry.id,"queue_id":entry.spec.queue_id}).as_object().unwrap().clone();
        match trigger(&self.config.runtime,&entry,trace).await {
            Ok(reply)=>self.publisher.emit_surface(protocol::output::Kind::Diagnostic,"cron_trigger",&reply),
            Err(failure)=>{report_in(&context,facts,"dependency_error",&failure.error,failure.effects_uncertain,failure.report_id.as_deref())?;},
        }
        reset(&mut self.next,&entry,Instant::now());
        if mrc_reporting::delivery_failed(){return Err(io::Error::other("required cron reporting retention failed"));}
        Ok(())
    }
}
pub async fn serve(mut prepared:Prepared)->io::Result<()> {
    let result=async {
        let mut terminate=tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        let mut interrupt=tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
        loop {
            let next=prepared.next.values().min().copied().unwrap_or_else(||Instant::now()+Duration::from_secs(86400));
            tokio::select! {biased;
                _=terminate.recv()=>break,
                _=interrupt.recv()=>break,
                _=tokio::time::sleep_until(next.into())=>prepared.tick().await?,
                connection=prepared.listener.accept()=>{let(stream,_)=connection?;prepared.connection(stream).await?;},
            }
            if mrc_reporting::delivery_failed(){return Err(io::Error::other("required cron reporting retention failed"));}
        }
        Ok(())
    }.await;
    let cleanup=std::fs::remove_file(&prepared.config.socket_path);
    match(result,cleanup){(Ok(()),Ok(()))=>Ok(()),(Err(e),Ok(()))|(Ok(()),Err(e))=>Err(e),(Err(e),Err(cleanup))=>Err(io::Error::other(format!("{e}; socket cleanup also failed: {cleanup}")))}
}

#[cfg(test)]
mod tests {
    use super::*;
    fn entry(schedule:serde_json::Value,enabled:bool)->Entry {
        serde_json::from_value(serde_json::json!({"id":fresh(),"actor_id":"test-model","spec":{"queue_id":"queue","submission":{"runtime":"test","prompt":"work"},"schedule":schedule,"enabled":enabled,"skip_if_queued":true}})).unwrap()
    }
    #[tokio::test]
    async fn trigger_checks_origin_and_only_enqueues_to_its_queue_without_a_session(){
        use tokio::io::{AsyncBufReadExt,AsyncWriteExt,BufReader};
        use serde_json::json;
        let dir=tempfile::tempdir().unwrap();let socket=dir.path().join("host.sock");
        let listener=UnixListener::bind(&socket).unwrap();
        let entry=entry(json!({"type":"manual"}),true);let origin=entry.id;
        let server=tokio::spawn(async move {
            for operation in ["queue_contains_origin","queue_append"] {
                let (stream,_)=listener.accept().await.unwrap();let (read,mut write)=stream.into_split();
                let mut line=String::new();BufReader::new(read).read_line(&mut line).await.unwrap();
                let request:serde_json::Value=serde_json::from_str(&line).unwrap();let command=&request["command"];
                assert_eq!(command["operation"],operation);
                let reply=if operation=="queue_contains_origin" {
                    assert_eq!(command["queue_id"],"queue");assert_eq!(command["origin_id"],origin.to_string());
                    json!({"type":"queue_origin","queue_id":"queue","origin_id":origin,"present":false})
                }else {
                    let submission=&command["submission"];assert_eq!(submission["queue_id"],"queue");assert_eq!(submission["origin_id"],origin.to_string());
                    assert!(submission.get("session_id").is_none());
                    assert_eq!(submission["invocation"]["payload"]["input"]["actor"],json!({"kind":"model","id":"test-model"}));
                    assert_eq!(submission["invocation"]["payload"]["input"]["submission"]["path"],"queue");
                    json!({"type":"queue","status":{"queue_id":"queue","autostart":false,"enabled":true,"active":[],"queued_active":null,"pending_count":1,"items":[],"more":false,"fault":null,"unresolved_handoffs":[]}})
                };
                let response=json!({"protocol":"mrc-host","version":host::VERSION,"request_id":request["request_id"],"trace_id":request["trace_id"],"reply":reply});
                write.write_all(format!("{response}\n").as_bytes()).await.unwrap();
            }
        });
        let config=serde_json::from_value(json!({"host_socket_path":socket,"broker_socket_path":dir.path().join("unused-broker"),"submit_endpoint":{"command":"/bin/false","args":[]},"submission":{"setup_endpoint":{"command":"/bin/false","args":[]},"auth_endpoint":{"command":"/bin/false","args":[]},"consolidate_endpoint":{"command":"/bin/false","args":[]}},"runtime_directory":dir.path(),"actor_id":"daemon-model","timeout_seconds":2})).unwrap();
        let result=trigger(&config,&entry,fresh()).await.unwrap_or_else(|f|panic!("{}",f.error));
        assert!(matches!(result,Reply::Triggered{id,disposition:TriggerDisposition::Enqueued,invocation_id:Some(_)} if id==origin));
        tokio::time::timeout(Duration::from_secs(3),server).await.unwrap().unwrap();
    }
    #[test]
    fn restart_delayed_ticks_and_updates_always_wait_a_fresh_interval(){
        let e=entry(serde_json::json!({"type":"interval","seconds":60}),true);let mut next=BTreeMap::new();let now=Instant::now();
        reset(&mut next,&e,now);assert_eq!(next[&e.id.to_string()],now+Duration::from_secs(60));
        // No retained occurrence/countdown is used after a long interruption.
        let restarted=now+Duration::from_secs(10000);reset(&mut next,&e,restarted);
        assert_eq!(next[&e.id.to_string()],restarted+Duration::from_secs(60));assert_eq!(next.len(),1);
    }
    #[test]
    fn manual_and_disabled_entries_have_no_automatic_timer(){
        let mut next=BTreeMap::new();
        for e in [entry(serde_json::json!({"type":"manual"}),true),entry(serde_json::json!({"type":"interval","seconds":1}),false)]{reset(&mut next,&e,Instant::now());}
        assert!(next.is_empty());
    }
}
