//! Recover session control from Host, independently of live output delivery.
//! Host owns process lifecycle; output events never establish control ownership.
use crate::{client, failure::Failure};
use protocol::{
    TraceId,
    interfaces::host::{ActivityInfo, Command, Reply},
};
use std::path::Path;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Attachment {
    #[default]
    Idle,
    Between { unit_id: TraceId },
    Selected {
        activity: ActivityInfo,
        accepts_steering: bool,
    },
    Ambiguous {
        invocation_ids: Vec<TraceId>,
    },
}

/// Host reports one coherent ownership/control snapshot. A coordinator never
/// becomes a selected interaction, including between children or after mailbox close.
pub async fn discover(path: &Path, session: &str) -> Result<Attachment, Failure> {
    match client::control(path,client::trace(),Command::SessionExecution{session_id:session.into()}).await? {
        Reply::SessionExecution{session_id,unit_id,interactions,control_target} if session_id==session=>{
            if interactions.len()>1{return Ok(Attachment::Ambiguous{invocation_ids:interactions.into_iter().map(|a|a.invocation_id).collect()});}
            match interactions.into_iter().next() {
                Some(activity)=>Ok(Attachment::Selected{accepts_steering:control_target==Some(activity.invocation_id),activity}),
                None if unit_id.is_some()=>Ok(Attachment::Between{unit_id:unit_id.unwrap()}),
                None=>Ok(Attachment::Idle),
            }
        },
        _=>Err(failed()),
    }
}

/// Only used on demand for a between-interactions diagnostic; never infer a
/// coordinator is a steerable Run or treat a cancelled request as settlement.
pub async fn between_notice(path:&Path,session:&str)->Result<String,Failure>{
    match client::control(path,client::trace(),Command::UnitStatus{session_id:session.into()}).await? {
        Reply::Units{session_id,active,interruption,..} if session_id==session=>{
            if interruption.is_some() {
                return Ok("The previous activity was interrupted.\n".into());
            }
            if let Some(id)=active {
                let input=serde_json::json!({"invocation_id":id});
                if inspect(path,id).await?.is_some_and(|a|matches!(a.state,protocol::interfaces::host::ActivityState::Running|protocol::interfaces::host::ActivityState::Cancelling)) {
                    return Ok(format!("No active Run; the owning coordinator is {id}. Inspect its state or explicitly cancel that activity with /bin host activity_cancel {input}.\n"));
                }
            }
            Ok("No active Run accepts steering or cancellation. Inspect the session with /status; for a managed queue use /queue stop.\n".into())
        },
        _=>Err(failed()),
    }
}

pub async fn inspect(path: &Path, id: TraceId) -> Result<Option<ActivityInfo>, Failure> {
    match client::control(
        path,
        client::trace(),
        Command::Inspect { invocation_id: id },
    )
    .await
    {
        Ok(Reply::Activity { activity, .. }) if activity.invocation_id == id => Ok(Some(activity)),
        Err(error) if error.code.as_str() == "not_found" => Ok(None),
        Err(error) => Err(error),
        _ => Err(failed()),
    }
}

pub async fn steering_open(path: &Path, id: TraceId) -> Result<bool, Failure> {
    match client::control(
        path,
        client::trace(),
        Command::MailboxInspect { invocation_id: id },
    )
    .await
    {
        Ok(Reply::Mailbox {
            invocation_id,
            component,
            closed,
            ..
        }) if invocation_id == id => Ok(component=="run" && !closed),
        Err(error) if error.code.as_str() == "not_found" => Ok(false),
        Err(error) => Err(error),
        _ => Err(failed()),
    }
}

fn failed() -> Failure {
    Failure::new("session_failed", false)
}

/// Output never proves admission. Verify a Host-dispatched successor and the previous
/// process's settlement through Host before changing the transcript selection.
pub struct Successor {
    pub activity: ActivityInfo,
    pub previous: Option<ActivityInfo>,
}
pub async fn successor(
    path: &std::path::Path,
    session: &str,
    candidate: protocol::TraceId,
    current: Option<protocol::TraceId>,
) -> Result<Option<Successor>, crate::failure::Failure> {
    use protocol::interfaces::host::{ActivityState, Command, Reply};
    let reply = match crate::client::control(
        path,
        crate::client::trace(),
        Command::Inspect {
            invocation_id: candidate,
        },
    )
    .await
    {
        Err(error) if error.code.as_str() == "not_found" && !error.uncertain => return Ok(None),
        result => result?,
    };
    let Reply::Activity {
        activity,
        execution,
        ..
    } = reply
    else {
        return Ok(None);
    };
    if activity.invocation_id != candidate {
        return Err(crate::failure::Failure::new("dependency_error", true));
    }
    if activity.session_id.as_deref() != Some(session) {
        return Ok(None);
    }
    if execution.coordinator || execution.order==0 {return Ok(None);}
    if !matches!(activity.state,ActivityState::Running|ActivityState::Cancelling) {return Ok(None);}
    let view=crate::client::control(path,crate::client::trace(),Command::SessionExecution{session_id:session.into()}).await?;
    let Reply::SessionExecution{session_id,unit_id,interactions,..}=view else{return Err(failed());};
    if session_id!=session || unit_id!=execution.unit_id || !interactions.iter().any(|a|a.invocation_id==candidate) {
        return Ok(None);
    }
    let previous = if let Some(previous) = current {
        let inspected=match crate::client::control(path,crate::client::trace(),Command::Inspect{invocation_id:previous}).await {
            Err(error) if error.code=="not_found" && !error.uncertain=>return Ok(None),
            result=>result?,
        };
        let Reply::Activity{activity:previous,execution:previous_execution,..}=inspected else{return Ok(None);};
        if previous.state!=ActivityState::Exited || previous.result.is_none() || execution.order<=previous_execution.order {return Ok(None);}
        Some(previous)
    } else {None};
    Ok(Some(Successor{activity,previous}))
}
