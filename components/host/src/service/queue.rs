//! Host-owned mechanical draining, sharing ordinary admission and settlement.
use super::*;

/// Hosting boundary only: Queue dispatches data operations; Host retains its
/// existing drain-fault policy if a storage mutation becomes uncertain.
pub(super) fn submission_command(state: &mut State, command: protocol::interfaces::queue::SubmissionCommand, reports: &RequestReports) -> Reply {
    use protocol::interfaces::queue::SubmissionCommand as Data;
    let fault_scope = match &command {
        Data::QueueMove { source_queue_id, destination_queue_id, .. } => Some((source_queue_id.clone(), Some(destination_queue_id.clone()))),
        Data::QueueClear { queue_id } => Some((queue_id.clone(), None)),
        Data::QueueCreate { .. } | Data::QueueCollections { .. } | Data::QueueRename { .. } => None,
        Data::QueueRead { queue_id, .. } | Data::QueueDelete { queue_id, .. } | Data::QueueRestore { queue_id, .. }
            | Data::QueueReplace { queue_id, .. } | Data::QueueReserve { queue_id, .. } | Data::QueueCheckReservations { queue_id, .. }
            | Data::QueueActivate { queue_id, .. } | Data::QueueComplete { queue_id, .. } | Data::QueueRelease { queue_id, .. }
            | Data::QueueContainsOrigin { queue_id, .. } => Some((queue_id.clone(), None)),
    };

    let Some(queue) = state.queue.as_mut() else { return error("queue_unconfigured"); };
    match queue.submission_command(command) {
        Ok(result) => Reply::QueueData { result },
        Err(e) if e.kind() == io::ErrorKind::InvalidInput => error("input_invalid"),
        Err(e) if e.kind() == io::ErrorKind::NotFound => error("not_found"),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => error("conflict"),
        Err(e) => match fault_scope {
            Some((source, destination)) => {
                if let Some(destination) = destination { state.queue_enabled.remove(&destination); }
                queue_error(state, &source, e, Some(reports))
            }
            None => units::failure(e),
        },
    }
}

pub(super) fn live_session(state: &State, session: &str) -> Vec<TraceId> {
    state
        .activities
        .values()
        .filter(|a| {
            a.info.session_id.as_deref() == Some(session) && matches!(a.info.state,ActivityState::Running|ActivityState::Cancelling)
        })
        .map(|a| a.info.invocation_id)
        .collect()
}
pub(super) fn queue_error(state: &mut State, queue_id: &str, error: io::Error, reports:Option<&RequestReports>) -> Reply {
    state.queue_enabled.remove(queue_id);
    if state.queue_faults.len() < 1024 || state.queue_faults.contains_key(queue_id) {
        state.queue_faults.insert(
            queue_id.to_owned(),
            "queue storage operation failed; effects unconfirmed".into(),
        );
    }
    let background=mrc_reporting::Reporter::new("mrcd",env!("CARGO_PKG_VERSION")).context(None,None,Some("queue_storage".into()));
    let context=reports.map(|r|&r.context).unwrap_or(&background);
    let mut facts=mrc_reporting::io_facts(&error);
    facts.insert("queue_id".into(),serde_json::json!(queue_id));
    if let Ok(id)=context.error("database_error","Queue storage operation failed",facts,None,true) {
        if let Some(reports)=reports {reports.causes.borrow_mut().push(id.id().to_owned());}
    }
    Reply::Error {
        code: "database_error".parse().expect("Wire code"),
        uncertain: true,
    }
}
pub(super) fn queue_status(state: &mut State, queue_id: String, reports:Option<&RequestReports>) -> Reply {
    queue_status_page(state, queue_id, 0, queue_page_limit(),reports)
}
pub(super) fn queue_status_page(state: &mut State, queue_id: String, after_number: i64, limit: usize,reports:Option<&RequestReports>) -> Reply {
    let Some(queue) = state.queue.as_mut() else {
        return error("queue_unconfigured");
    };
    match queue.snapshot_page(&queue_id, after_number, limit) {
        Err(e) => queue_error(state, &queue_id, e,reports),
        Ok(mut snapshot) => {
            for item in &mut snapshot.items {
                if item.state == "in_flight" || item.state == "stop_requested" {
                    let live = state
                        .activities
                        .get(&item.invocation_id.to_string())
                        .is_some_and(|a| a.info.state != ActivityState::Exited);
                    item.state = if live {
                        if item.state == "stop_requested" {
                            "stopping"
                        } else {
                            "in flight"
                        }
                    } else {
                        "interrupted"
                    }
                    .into();
                }
            }
            snapshot.unresolved.retain(|id| {
                !state
                    .activities
                    .get(&id.to_string())
                    .is_some_and(|a| a.info.state != ActivityState::Exited)
            });
            Reply::Queue {
            status: QueueStatus {
                enabled: state.queue_enabled.contains_key(&queue_id),
                autostart: state.queue_auto.contains(&queue_id),
                active: state.activities.values().filter(|a|a.queue_id.as_deref()==Some(&queue_id)&&matches!(a.info.state,ActivityState::Running|ActivityState::Cancelling)).map(|a|a.info.invocation_id).collect(),
                queued_active: state
                    .activities
                    .values()
                    .find(|a| {
                        a.queued
                            && a.queue_id.as_deref() == Some(queue_id.as_str())
                            && a.info.state != ActivityState::Exited
                    })
                    .map(|a| a.info.invocation_id),
                pending_count: snapshot.count,
                more: snapshot.more,
                items: snapshot.items,
                fault: state.queue_faults.get(&queue_id).cloned().or_else(|| {
                    (!snapshot.unresolved.is_empty())
                        .then(|| "completion unconfirmed".into())
                }),
                unresolved_handoffs: snapshot.unresolved,
                queue_id,
            },
        }
        }
    }
}
/// A collection's drain remembers its explicitly selected session. Never infer it
/// from stored submissions, active interactions or a UI grouping identity.
pub(super) fn drain_session(state:&State,queue_id:&str)->Option<String> {
    state.units.units().values().find_map(|u|match &u.work {
        crate::scheduling::storage::Work::QueueDrain{queue_id:id} if id==queue_id=>Some(u.session_id.clone()),_=>None,
    })
}
pub(super) fn advance_queues(state: &mut State, shared: &Shared) {
    while let Some(result)=state.workers.try_join_next(){if let Err(e)=result{report_io("activity_worker_failed",&io::Error::other(e));}}
    if state.shutting_down{return;}
    let drains:Vec<_>=state.queue_enabled.iter().map(|(q,s)|(q.clone(),s.clone())).collect();
    for (queue_id,session) in drains {
        let Some(unit)=state.units.active(&session) else{continue;};
        let owns=state.units.units().get(&unit).is_some_and(|u|matches!(&u.work,crate::scheduling::storage::Work::QueueDrain{queue_id:id} if id==&queue_id));
        if !owns||state.units.blocked(&session)||!live_session(state,&session).is_empty(){continue;}
        match state.queue.as_mut().expect("queue").snapshot(&queue_id){
            Ok(snapshot) if !snapshot.unresolved.is_empty()=>{state.queue_enabled.remove(&queue_id);continue;},
            Err(e)=>{queue_error(state,&queue_id,e,None);continue;},_=>{},
        }
        match state.queue.as_mut().expect("queue").take(&queue_id){
            Err(e)=>{queue_error(state,&queue_id,e,None);},
            Ok(None)=>{state.queue_enabled.remove(&queue_id);units::finish_drain(state,&queue_id);},
            Ok(Some((trace,submission)))=>{
                let reply=units::child(state,shared,trace,submission.invocation,session,submission.mailbox,unit,true);
                if matches!(reply,Reply::Submitted{..}) {
                    if !state.queue_auto.contains(&queue_id){state.queue_enabled.remove(&queue_id);}
                }else{
                    state.queue_enabled.remove(&queue_id);
                    state.queue_faults.insert(queue_id,"extracted request not admitted; original package retained in handoffs".into());
                    report_io("conflict",&io::Error::other(format!("queued activity {trace} not admitted; handoff retained")));
                }
            },
        }
    }
    let finished:Vec<_>=state.units.units().values().filter_map(|u|match &u.work {
        crate::scheduling::storage::Work::QueueDrain{queue_id} if u.state==ActivityState::Running && !state.queue_enabled.contains_key(queue_id) && live_session(state,&u.session_id).is_empty()=>Some(queue_id.clone()),_=>None,
    }).collect();
    for queue_id in finished{units::finish_drain(state,&queue_id);}
}

/// Explicit recovery admits owner-prepared bytes; Host owns only scheduling.
pub(super) fn resume_queue(state:&mut State,shared:&Shared,session:String,previous:TraceId,submission:QueuedSubmission,reports:Option<&RequestReports>)->Reply{
    let queue_id=submission.queue_id.clone();
    if !live_session(state,&session).is_empty() || drain_session(state,&queue_id).is_some(){return error("conflict");}
    let Some(queue)=state.queue.as_mut() else{return error("queue_unconfigured");};
    let next=match submission.trace(){Ok(id)=>id,Err(_)=>return error("input_invalid")};
    if let Err(e)=queue.resume(previous,next,&submission){return queue_error(state,&queue_id,e,reports);}
    state.queue_faults.remove(&queue_id);
    if let Err(e)=units::start_drain(state,shared,&queue_id,&session){return units::failure(e);}
    queue_status(state,queue_id,reports)
}
pub(super) fn abandon_queue(state:&mut State,shared:&Shared,trace:TraceId,session:String,previous:TraceId,acknowledgement:Invocation,restorable:QueuedSubmission,reports:Option<&RequestReports>)->Reply{
    let queue_id=restorable.queue_id.clone();
    if !live_session(state,&session).is_empty() || drain_session(state,&queue_id).is_some(){return error("conflict");}
    let Some(queue)=state.queue.as_ref() else{return error("queue_unconfigured");};
    match queue.has_handoff(&queue_id,previous){Ok(true)=>(),Ok(false)=>return error("conflict"),Err(e)=>return queue_error(state,&queue_id,e,reports)}
    state.queue_enabled.remove(&queue_id);state.queue_auto.remove(&queue_id);
    let reply=admit(state,shared,trace,acknowledgement,Some(session),false,false);
    if !matches!(reply,Reply::Submitted{..}){return reply;}
    state.activities.get_mut(&trace.to_string()).expect("admitted recovery").abandon_previous=Some((previous,restorable));
    state.queue_faults.insert(queue_id.clone(),"abandon acknowledgement in progress; original handoff retained".into());
    queue_status(state,queue_id,reports)
}

/// Stop requests use the same steering mailbox as ordinary user input. No kill,
/// timeout escalation, or special model-loop behavior is introduced.
pub(super) fn stop_queue(state: &mut State, shared:&Shared, queue_id: String, command:RuntimeControl,reports:Option<&RequestReports>) -> Reply {
    state.queue_enabled.remove(&queue_id);
    state.queue_auto.remove(&queue_id);
    let Some(queue) = state.queue.as_mut() else {
        return error("queue_unconfigured");
    };
    let id = state
        .activities
        .values()
        .find(|a| {
            a.queued
                && a.queue_id.as_deref() == Some(queue_id.as_str())
                && a.info.state != ActivityState::Exited
        })
        .map(|a| a.info.invocation_id);
    let Some(id) = id else {
        units::finish_drain(state,&queue_id);
        return queue_status(state, queue_id,reports);
    };
    match queue.original(id) {
        Ok((_, Some(_))) => return queue_status(state, queue_id,reports),
        Ok(_) => {}
        Err(e) => return queue_error(state, &queue_id, e,reports),
    }
    if state.activities[&id.to_string()].mailbox.is_none(){return error("session_failed");}
    // Persist the unresolved boundary before accepting the steering request.
    if let Err(e) = queue.stop_requested(id) {
        return queue_error(state, &queue_id, e,reports);
    }
    let a = state
        .activities
        .get_mut(&id.to_string())
        .expect("active item");
    a.stop_diagnostics = Some(mrc_output::Publisher::new(
        &a.output_targets,
        id,
        "mrcd",
        &uuid::Uuid::new_v4().to_string(),
    ));
    stop_event(a, QueueStopPhase::Requested);
    let submission_id = uuid::Uuid::new_v4().to_string().parse().expect("UUID");
    let a = state.activities.get_mut(&id.to_string()).unwrap();
    a.stop_control = Some(submission_id);
    let mailbox=a.mailbox.clone().expect("mailbox");let cancel=a.cancel.clone();let shared=shared.clone();let fault_queue=queue_id.clone();
    state.workers.spawn(async move {
        let payload=serde_json::to_value(command).expect("Run command");
        let correlation=protocol::interfaces::mailbox::LiveCorrelation{mailbox_id:mailbox.mailbox_id,instance_id:id,submission_id,
            interface:"run".into(),version:1,operation:payload["type"].as_str().expect("Run command").into()};
        let sender=mailbox.clone();
        let accepted=tokio::task::spawn_blocking(move||sender.push(submission_id,"run".into(),1,payload)).await;
        {let mut state=shared.lock().expect("state");
         let a=state.activities.get(&id.to_string()).expect("retained activity");
         match accepted {
          Ok(Ok(()))=>stop_event(a,QueueStopPhase::SteeringAccepted),
          other=>{
           let uncertain=!matches!(other,Ok(Err(Reply::Error{uncertain:false,..})));
           stop_event(a,if uncertain{QueueStopPhase::SteeringUnconfirmed}else{QueueStopPhase::SteeringRejected});
           if let Err(error)=other{report_io("activity_worker_failed",&io::Error::other(error));}
           state.queue_faults.insert(fault_queue.clone(),"stop steering failed or is unconfirmed; retained item requires inspection".into());
           return;
          },
         }
        }
        loop {
            let observer=mailbox.clone();
            let observed=tokio::select!{
                _=cancel.cancelled()=>break,
                result=tokio::task::spawn_blocking(move||observer.consumption(submission_id))=>result,
            };
            match observed {
                Ok(Ok(Some(true)))=>{
                    {
                        let mut state=shared.lock().expect("state");
                        if let Some(a)=state.activities.get_mut(&id.to_string()) {
                            if a.stop_control==Some(submission_id) {
                                a.stop_control=None;stop_event(a,QueueStopPhase::SteeringConsumed);
                            }
                        }
                    }
                    let sender=mailbox.clone();
                    match tokio::task::spawn_blocking(move||sender.release_submission(correlation)).await {
                        Ok(Reply::Accepted{})=>{},
                        Ok(reply)=>report_io("dependency_error",&io::Error::other(format!("Consumed Queue stop submission {submission_id}: receipt release unconfirmed: {}",serde_json::to_value(reply).expect("Host reply")))),
                        Err(error)=>report_io("dependency_error",&io::Error::other(format!("Consumed Queue stop submission {submission_id}: receipt release unconfirmed: {error}"))),
                    }
                    break;
                },
                Ok(Ok(None))=>{},
                _=>break,
            }
        }
    });
    queue_status(state, queue_id,reports)
}
pub(super) fn stop_event(activity: &Activity, phase: QueueStopPhase) {
    if let Some(p) = &activity.stop_diagnostics {
        p.emit_surface(
            protocol::output::Kind::Lifecycle,
            "queue.stop",
            &QueueStopEvent {
                phase,
                invocation_id: activity.info.invocation_id,
                queue_id: activity.queue_id.clone().expect("queue collection"),
                settlement: activity.info.result.clone(),
            },
        );
    }
}
