//! Admission/dispatch composition. Host owns ordering, not unit-specific phases.
use super::*;
use crate::scheduling::storage::Work;

pub(super) fn failure(error:io::Error)->Reply {
    report_io("io_error",&error);
    Reply::Error{code:"io_error".parse().expect("Wire"),uncertain:true}
}
fn targets(invocation:&Invocation)->Vec<protocol::output::Target> {
    match invocation.payload.get("output_targets") {
        Some(value)=>serde_json::from_value(value.clone()).expect("composed targets"),
        None=>vec![],
    }
}
pub(super) fn capacity(state:&State)->bool {
    let standalone=state.activities.values().filter(|a|a.unit.is_none()&&matches!(a.info.state,ActivityState::Running|ActivityState::Cancelling)).count();
    let units=state.units.units().values().filter(|u|u.state==ActivityState::Running).count();
    standalone+units<state.max_active
}
pub(super) fn restore_activities(state:&mut State) {
    for (id,unit) in state.units.units() {
        let Work::Invocation{invocation,..}=&unit.work else{continue;};
        state.activities.entry(id.to_string()).or_insert_with(||Activity{
            execution:ExecutionInfo{unit_id:Some(*id),coordinator:matches!(&unit.work,Work::Invocation{children:true,..}),order:0},
            unit:Some(*id),stop_diagnostics:None,stop_control:None,queued:false,queue_id:None,abandon_previous:None,
            info:ActivityInfo{invocation_id:*id,session_id:Some(unit.session_id.clone()),state:unit.state,result:None,mailbox_retirement:None,live_source:None},
            output_targets:targets(invocation),cancel:CancellationToken::new(),mailbox:None,
        });
    }
}
pub(super) fn status(state:&State,session:String)->Reply {
    let interruption=state.units.interruption(&session);
    Reply::Units{active:state.units.active(&session),waiting:state.units.waiting(&session),
        interruption:interruption.map(|i|i.id),previous_executions:interruption.map(|i|i.previous.clone()).unwrap_or_default(),session_id:session}
}
/// One coherent Host snapshot, including the between-child interval and closing mailbox.
pub(super) fn execution_view(state:&State,session:String)->Reply {
    let unit_id=state.units.active(&session);
    let activities:Vec<_>=state.activities.values().filter(|a|
        a.info.session_id.as_deref()==Some(session.as_str())&&a.unit==unit_id&&unit_id.is_some()
        &&!a.execution.coordinator&&matches!(a.info.state,ActivityState::Running|ActivityState::Cancelling)).collect();
    let control_target=if activities.len()==1 {activities[0].mailbox.as_ref().map(|_|activities[0].info.invocation_id)}else{None};
    Reply::SessionExecution{session_id:session,unit_id,interactions:activities.into_iter().map(|a|a.info.clone()).collect(),control_target}
}
pub(super) fn admit(state:&mut State,shared:&Shared,trace:TraceId,mut invocation:Invocation,session:Option<String>,mailbox:bool,children:bool)->Reply {
    if let Some(session)=&session {
        let receipt=match state.units.admission(trace){Ok(receipt)=>receipt,Err(e)=>return failure(e)};
        if let Some((_,fingerprint))=receipt{
            let work=Work::Invocation{invocation:invocation.clone(),mailbox,children};
            return if fingerprint==crate::scheduling::storage::Store::fingerprint(session,&work){Reply::Submitted{invocation_id:trace}}else{error("conflict")};
        }
    }
    if state.shutting_down||state.activities.contains_key(&trace.to_string()) {return error("conflict");}
    let Some(session)=session else{
        let selected=state.registrations.targets(trace,None);
        invocation.payload=match compose(invocation.payload,trace,selected.clone()){Ok(p)=>p,Err(code)=>return error(code)};
        return start_execution(state,shared,trace,invocation,None,mailbox,false,None,selected);
    };
    if let Err(code)=compose(invocation.payload.clone(),trace,vec![]){return error(code);}
    if let Err(e)=state.units.enqueue(trace,session,Work::Invocation{invocation,mailbox,children}) {return failure(e);}
    restore_activities(state);
    advance(state,shared);
    Reply::Submitted{invocation_id:trace}
}
pub(super) fn child(state:&mut State,shared:&Shared,trace:TraceId,mut invocation:Invocation,session:String,mailbox:bool,unit:TraceId,queued:bool)->Reply {
    if state.shutting_down||state.units.blocked(&session)||state.units.active(&session)!=Some(unit)||state.activities.contains_key(&trace.to_string()) {return error("conflict");}
    let allowed=state.units.units().get(&unit).is_some_and(|u|match &u.work{Work::QueueDrain{..}=>queued,Work::Invocation{children,..}=>*children&&!queued});
    if !allowed {return error("conflict");}
    let selected=state.registrations.targets(trace,Some(&session));
    invocation.payload=match compose(invocation.payload,trace,selected.clone()){Ok(p)=>p,Err(code)=>return error(code)};
    if let Err(e)=state.units.execution_started(&session,unit,trace){return failure(e);}
    start_execution(state,shared,trace,invocation,Some(session),mailbox,queued,Some(unit),selected)
}
pub(super) fn advance(state:&mut State,shared:&Shared) {
    if state.shutting_down {return;}
    loop {
        let Some(id)=state.units.ready().first().copied() else{break;};
        if !capacity(state) {break;}
        let unit=match state.units.dispatch(id){Ok(u)=>u,Err(e)=>{failure(e);return;}};
        match unit.work {
            Work::Invocation{mut invocation,mailbox,..}=>{
                let selected=state.registrations.targets(id,Some(&unit.session_id));
                invocation.payload=match compose(invocation.payload,id,selected.clone()){
                    Ok(payload)=>payload,
                    Err(code)=>{
                        if let Some(activity)=state.activities.get_mut(&id.to_string()) {
                            activity.info.state=ActivityState::Exited;
                            activity.info.result=Some(ExitStatus{exit_code:Some(1),signal:None,cancellation_requested:false,uncertain:false,code:Some(code.parse().expect("Wire"))});
                        }
                        let context=mrc_reporting::Reporter::new("mrcd",env!("CARGO_PKG_VERSION")).context(Some(id),None,Some("unit_dispatch".into()));
                        let _=context.error(code,"Unit dispatch composition failed",serde_json::json!({"unit_id":id,"session_id":unit.session_id}).as_object().unwrap().clone(),None,false);
                        if let Err(e)=state.units.release(&unit.session_id,id){failure(e);return;}
                        state.completed.push_back(id.to_string());continue;
                    },
                };
                if let Err(e)=state.units.prepared(id,invocation.clone()){failure(e);return;}
                if let Err(e)=state.units.execution_started(&unit.session_id,id,id){failure(e);return;}
                state.activities.remove(&id.to_string());
                let reply=start_execution(state,shared,id,invocation,Some(unit.session_id),mailbox,false,Some(id),selected);
                assert!(matches!(reply,Reply::Submitted{..}),"validated dispatch could not start");
            },
            Work::QueueDrain{queue_id}=>{
                state.queue_enabled.insert(queue_id.clone(),unit.session_id.clone());
                advance_queues(state,shared);
                if !state.queue_enabled.contains_key(&queue_id){finish_drain(state,&queue_id);}
            },
        }
    }
}
/// Revoke this exact unit before a newer one can receive input. The supervisor
/// still owns child cancellation and records its eventual exit independently.
pub(super) fn retire_failed(state:&mut State,session:&str,unit:TraceId)->io::Result<()> {
    state.units.retire(session,unit)?;
    for activity in state.activities.values_mut().filter(|a|a.unit==Some(unit)) {
        if let Some(queue)=&activity.queue_id {
            state.queue_enabled.remove(queue);
            state.queue_auto.remove(queue);
        }
        if matches!(activity.info.state,ActivityState::Running|ActivityState::Cancelling) {
            activity.info.state=ActivityState::Interrupted;
            activity.cancel.cancel();
        }
    }
    Ok(())
}

pub(super) fn settled(state:&mut State,execution:TraceId,confirmed:bool) {
    let Some(activity)=state.activities.get(&execution.to_string()) else{return;};
    let Some(unit)=activity.unit else{return;};
    let session=activity.info.session_id.clone().expect("unit session");
    if state.units.active(&session)!=Some(unit) {return;}
    let result=if confirmed {state.units.settled(&session,unit,execution,execution==unit)}
               else {retire_failed(state,&session,unit)};
    if let Err(error)=result {failure(error);}
}
pub(super) fn start_drain(state:&mut State,shared:&Shared,queue_id:&str,session:&str)->io::Result<()> {
    if !state.units.session_open(session) {return Err(io::Error::new(io::ErrorKind::NotFound,"open session not found"));}
    if state.units.units().values().any(|u|matches!(&u.work,Work::QueueDrain{queue_id:id} if id==queue_id)){return Err(io::Error::other("Queue drain already admitted"));}
    let id=uuid::Uuid::new_v4().to_string().parse().expect("UUID");
    state.units.enqueue(id,session.into(),Work::QueueDrain{queue_id:queue_id.into()})?;
    advance(state,shared);Ok(())
}
pub(super) fn finish_drain(state:&mut State,queue_id:&str) {
    let units:Vec<_>=state.units.units().iter().filter(|(_,u)|matches!(&u.work,Work::QueueDrain{queue_id:id} if id==queue_id)).map(|(id,u)|(*id,u.session_id.clone(),u.state)).collect();
    for (id,session,status) in units {
        let result=if status==ActivityState::Waiting {state.units.withdraw(&session,id)}else{state.units.release(&session,id)};
        if let Err(e)=result {failure(e);}
    }
}
