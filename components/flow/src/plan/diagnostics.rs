//! Live facts only. Output owns selection/transport; clients own wording.
use super::*;
pub(super) fn emit(publisher:&mrc_output::Publisher,p:&Plan,worker:TraceId,event:ProgressEvent){
    publisher.emit_surface(mrc_discovery_protocol::output::Kind::Data,"progress",&Progress{
        flow_id:p.id,queue_id:p.queue_id.clone(),session_id:p.session_id.clone(),worker,event,index:p.index,total:p.steps.len(),
        item_id:p.steps.get(p.index).map(|s|s.item_id),phase:p.phase,
        finished:p.finished.len(),activity:p.job.as_ref().map(|j|j.trace),
        implementation:p.last_implementation,preparation:p.preparation.as_ref().map(|h|h.trace),
        decision_required:p.preparation.as_ref().is_some_and(|h|h.preparation.outcome==PreparationOutcome::DecisionRequired),
        blocked:p.blocked.clone(),report_refs:p.report_refs.clone(),
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use mrc_discovery_protocol::{interfaces::host,output::{Record,Target}};
    use serde_json::json;
    use std::io::{BufRead,BufReader};
    use tokio::io::{AsyncBufReadExt,AsyncWriteExt};

    // A spawned background worker and a real selected Output socket, not a
    // foreground control receipt. Host handles completion and owner release.
    async fn worker_output(blocked:bool,selected:bool,cleanup_failed:bool)->Vec<Record>{
        let dir=std::env::temp_dir().join(format!("mrc-flow-diag-{}",fresh()));
        std::fs::create_dir(&dir).unwrap();
        let output=std::os::unix::net::UnixListener::bind(dir.join("out")).unwrap();
        output.set_nonblocking(true).unwrap();
        let worker=fresh();
        let config:Config=serde_json::from_value(json!({
            "database_path":dir.join("flow.sqlite"),"worker_endpoint":{"command":"/bin/false","args":[]},
            "runtime":{"host_socket_path":dir.join("host"),"broker_socket_path":dir.join("broker"),
            "submit_endpoint":{"command":"/bin/false","args":[]},"submission":{
            "setup_endpoint":{"command":"/bin/false","args":[]},"auth_endpoint":{"command":"/bin/false","args":[]},"consolidate_endpoint":{"command":"/bin/false","args":[]}},
            "runtime_directory":dir,
            "actor_id":"fixture","timeout_seconds":1}
        })).unwrap();
        let mut p=Plan::new(fresh(),PlanInput{queue_id:"queue".into(),session_id:"session".into(),steps:vec![Step{item_id:fresh()}]});
        p.worker=Some(worker);p.paused=false;
        let host_task=if !blocked {
            p.phase=Phase::CompleteStep;p.last_implementation=Some(fresh());
            p.preparation=Some(Handoff{trace:fresh(),preparation:Preparation{outcome:PreparationOutcome::Ready,material:"references".into()}});
            let listener=tokio::net::UnixListener::bind(dir.join("host")).unwrap();
            Some(tokio::spawn(async move{
              for release in [false,true] {
                let (stream,_)=listener.accept().await.unwrap();let mut reader=tokio::io::BufReader::new(stream);
                let mut line=String::new();reader.read_line(&mut line).await.unwrap();
                let request:host::Request=serde_json::from_str(&line).unwrap();
                assert!(if release {matches!(request.command,host::Command::QueueData{command:mrc_discovery_protocol::interfaces::queue::SubmissionCommand::QueueRelease{..}})}else{matches!(request.command,host::Command::QueueData{command:mrc_discovery_protocol::interfaces::queue::SubmissionCommand::QueueComplete{..}})});
                let reply=if release&&cleanup_failed {host::Reply::Error{code:mrc_discovery_protocol::message::ErrorCode::Conflict,uncertain:false}}else{host::Reply::QueueData{result:mrc_discovery_protocol::interfaces::queue::SubmissionResult::Accepted{queue_id:"queue".into()}}};
                let response=host::Response{protocol:host::HostProtocol::MrcHost,version:host::VERSION,request_id:request.request_id,trace_id:request.trace_id,report_id:if release&&cleanup_failed{Some(fresh().to_string())}else{None},reply};
                let mut bytes=serde_json::to_vec(&response).unwrap();bytes.push(b'\n');reader.get_mut().write_all(&bytes).await.unwrap();
              }
            }))
        }else{None};
        let mut store=store::Store::create(&config.database_path).unwrap();store.insert(&p).unwrap();drop(store);
        let target:Target=serde_json::from_value(json!({"id":"fixture.progress","socket_path":dir.join("out"),"select":{"kinds":["data"],"components":["mrc-flow"],"surfaces":[if selected{"progress"}else{"other"}]}})).unwrap();
        let reference=PlanRef{id:p.id};
        let local=tokio::task::LocalSet::new();
        let result=local.run_until(async move{
            let task=tokio::task::spawn_local(async move{
                let reporting=mrc_reporting::Reporter::new("mrc-flow",env!("CARGO_PKG_VERSION")).context(Some(worker),None,Some("flow_work".into()));
                worker::run(&config,&reference,worker,&[target],&reporting,&tokio_util::sync::CancellationToken::new()).await
            });
            tokio::time::timeout(std::time::Duration::from_secs(5),task).await.unwrap().unwrap()
        }).await;
        assert_eq!(result.is_err(),blocked||cleanup_failed);
        let saved=store::Store::open(dir.join("flow.sqlite").to_str().unwrap()).unwrap().get(p.id);
        assert_eq!(saved.is_ok(),blocked||cleanup_failed,"only successfully finalized work is cleared");
        if let Some(task)=host_task{task.await.unwrap();}
        let records=match output.accept(){
            Ok((stream,_))=>{
                stream.set_read_timeout(Some(std::time::Duration::from_secs(2))).unwrap();
                BufReader::new(stream).lines().map(|l|serde_json::from_str::<Record>(&l.unwrap()).unwrap()).collect::<Vec<_>>()
            },
            Err(e) if e.kind()==io::ErrorKind::WouldBlock=>{assert!(!selected);vec![]},
            Err(e)=>panic!("{e}"),
        };
        for r in &records {
            assert_eq!(r.trace_id,worker);assert_eq!(r.component,"mrc-flow");assert_eq!(r.surface,"progress");
            let facts:Progress=serde_json::from_value(r.values[""].clone()).unwrap();
            assert_eq!(facts.flow_id,p.id);assert_eq!(facts.queue_id,p.queue_id);assert_eq!(facts.session_id,p.session_id);assert_eq!(facts.worker,worker);
        }
        std::fs::remove_dir_all(dir).unwrap();records
    }
    #[tokio::test]
    async fn background_worker_publishes_committed_completion(){
        let records=worker_output(false,true,false).await;
        assert_eq!(records.iter().map(|r|r.values[""]["event"].as_str().unwrap()).collect::<Vec<_>>(),["started","step_finished","phase_changed","completed"]);
        let finished=&records[1].values[""];assert_eq!(finished["index"],0);assert_eq!(finished["finished"],1);
        assert!(finished["item_id"].is_string()&&finished["implementation"].is_string()&&finished["preparation"].is_string());
        let last=&records.last().unwrap().values[""];
        assert_eq!(last["finished"],1);assert_eq!(last["index"],1);assert_eq!(last["item_id"],serde_json::Value::Null);
    }
    #[tokio::test]
    async fn background_worker_publishes_block_and_report_not_success(){
        let records=worker_output(true,true,false).await;
        assert_eq!(records.len(),2);let last=&records[1].values[""];
        assert_eq!(last["event"],"blocked");assert_eq!(last["finished"],0);assert!(last["blocked"].is_string());assert!(!last["report_refs"].as_array().unwrap().is_empty());
    }
    #[tokio::test]
    async fn unselected_worker_keeps_workflow_and_sends_nothing(){assert!(worker_output(false,false,false).await.is_empty());}
    #[tokio::test]
    async fn failed_cleanup_retains_work_and_does_not_publish_success(){
        let records=worker_output(false,true,true).await;
        assert_eq!(records.last().unwrap().values[""]["event"],"paused");
        assert!(records.iter().all(|r|r.values[""]["event"]!="completed"));
    }
}
