//! Explicit local reset only. No Host lookup, Queue mutation, or execution.
use super::{store::Store,*};
use serde_json::{Value,json};

pub(super) fn availability(p:&Plan)->RecoveryState {
    if p.phase==Phase::Completed{return RecoveryState::NotNeeded;}
    if p.worker.is_some()&&(p.paused||p.blocked.is_some()){return RecoveryState::Ready;}
    if p.blocked.is_some(){return RecoveryState::ReconciliationRequired;}
    RecoveryState::NotNeeded
}
fn already_recovered(p:&Plan,input:&RecoverInput)->bool {
    p.worker.is_none()&&p.paused&&p.blocked.is_none()&&p.job.is_none()
        &&p.recovered_attempts.last().is_some_and(|a|a.worker==input.expected_worker)
}
fn check(p:&Plan,input:&RecoverInput)->io::Result<()> {
    if p.worker!=Some(input.expected_worker){return Err(io::Error::other("Flow recovery worker changed; read status before recovery"));}
    if availability(p)!=RecoveryState::Ready{return Err(io::Error::other("Flow has no paused or blocked worker attempt to reset"));}
    if !p.paused{return Err(io::Error::other("pause Flow before recovery"));}
    if p.recovered_attempts.len()>=16{return Err(io::Error::other("Flow recovery history capacity reached"));}
    Ok(())
}
fn reset(p:&mut Plan,input:&RecoverInput)->io::Result<()> {
    if already_recovered(p,input){return Ok(());}
    check(p,input)?;
    let mut report_refs=p.report_refs.clone();
    if let Some(f)=&p.child_failure{for id in &f.reports{if !report_refs.contains(id){report_refs.push(id.clone());}}}
    if report_refs.len()>16{return Err(io::Error::other("recovered failure references exceed history bound"));}
    p.recovered_attempts.push(RecoveredAttempt{worker:input.expected_worker,index:p.index,phase:p.phase,
        blocked:p.blocked.take(),job:p.job.take(),last_implementation:p.last_implementation,preparation:p.preparation.clone(),report_refs});
    if p.preparation.as_ref().is_some_and(|h|h.preparation.outcome==PreparationOutcome::DecisionRequired){p.preparation=None;p.phase=Phase::Prepare;}
    p.child_failure=None;p.worker=None;p.launch_pending=false;p.paused=true;
    Ok(())
}
pub(super) fn recover(config:&Config,input:&RecoverInput)->io::Result<Value> {
    // Reuse the worker lock: reject a live local worker without consulting Host
    // history. Reset abandons references; it does not certify child settlement.
    let _lock=super::worker::worker_lock(config,input.id)?;
    Store::open(&config.database_path)?.update(input.id,|p|reset(p,input))
        .map(|p|json!(Status::from(&p)))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn interrupted()->(Plan,RecoverInput) {
        let worker=fresh();let p=Plan::new(fresh(),PlanInput{queue_id:"queue".into(),session_id:"session".into(),steps:vec![Step{item_id:fresh()}]});
        let input=RecoverInput{id:p.id,expected_worker:worker};
        let mut p=p;p.worker=Some(worker);p.blocked=Some("original failure".into());(p,input)
    }
    #[test]
    fn recovery_preserves_progress_failure_and_stays_paused(){
        let (mut p,input)=interrupted();let item=p.steps[0].item_id;
        reset(&mut p,&input).unwrap();
        assert!(already_recovered(&p,&input));assert!(p.paused&&p.blocked.is_none()&&p.worker.is_none());
        assert_eq!(p.index,0);assert!(p.finished.is_empty());assert_eq!(p.phase,Phase::Prepare);assert_eq!(p.steps[0].item_id,item);
        assert_eq!(p.recovered_attempts[0].blocked.as_deref(),Some("original failure"));
        assert_eq!(p.recovered_attempts[0].worker,input.expected_worker);
        assert!(check(&p,&input).is_err());
        p.worker=Some(fresh());assert!(!already_recovered(&p,&input));assert!(check(&p,&input).is_err());
    }
    #[test]
    fn resets_unconfirmed_admission_without_investigation(){
        let (mut p,input)=interrupted();p.launch_pending=true;
        p.job=Some(Job{trace:fresh(),invocation_id:None});
        let old=p.job.clone();reset(&mut p,&input).unwrap();
        assert!(!p.launch_pending&&p.job.is_none()&&p.blocked.is_none()&&p.paused);
        assert_eq!(p.recovered_attempts[0].job.as_ref().unwrap().trace,old.unwrap().trace);
        reset(&mut p,&input).unwrap();assert_eq!(p.recovered_attempts.len(),1);
    }
    #[test]
    fn paused_attempt_can_be_reset_without_a_blocker(){
        let (mut p,input)=interrupted();p.blocked=None;
        let job=Job{trace:fresh(),invocation_id:Some(fresh())};
        p.job=Some(job.clone());
        assert_eq!(availability(&p),RecoveryState::Ready);
        reset(&mut p,&input).unwrap();
        assert!(p.paused&&p.worker.is_none()&&p.job.is_none()&&p.blocked.is_none());
        assert_eq!(p.recovered_attempts[0].job.as_ref().unwrap().trace,job.trace);
        assert!(p.recovered_attempts[0].blocked.is_none());
        reset(&mut p,&input).unwrap();
        assert_eq!(p.recovered_attempts.len(),1);
    }
    #[test]
    fn fresh_pause_running_attempt_and_completed_plan_are_not_reset(){
        let (mut p,input)=interrupted();p.blocked=None;p.paused=false;
        assert_eq!(availability(&p),RecoveryState::NotNeeded);
        assert!(reset(&mut p,&input).is_err());
        p.paused=true;p.worker=None;
        assert_eq!(availability(&p),RecoveryState::NotNeeded);
        assert!(reset(&mut p,&input).is_err());
        p.worker=Some(input.expected_worker);p.phase=Phase::Completed;
        assert_eq!(availability(&p),RecoveryState::NotNeeded);
        assert!(reset(&mut p,&input).is_err());
    }
    #[test]
    fn preserves_finished_steps_and_ready_material(){
        let (mut p,input)=interrupted();let first=p.steps[0].item_id;
        p.steps.push(Step{item_id:fresh()});
        p.finished.push(Finished{item_id:first,implementation:fresh(),preparation:handoff()});
        p.index=1;p.phase=Phase::Implement;p.preparation=Some(handoff());
        reset(&mut p,&input).unwrap();
        p.validate_storage(input.id).unwrap();
        assert_eq!(p.index,1);assert_eq!(p.finished.len(),1);assert_eq!(p.finished[0].item_id,first);
        assert_eq!(p.phase,Phase::Implement);
        assert_eq!(p.preparation.as_ref().unwrap().preparation.material,"source reference");
        assert_eq!(p.recovered_attempts[0].preparation.as_ref().unwrap().preparation.material,"source reference");
        assert_eq!(p.last_implementation,p.recovered_attempts[0].last_implementation);
        assert!(p.paused);
    }
    #[test]
    fn completion_phase_is_preserved_not_inferred(){
        let (mut p,input)=interrupted();p.phase=Phase::CompleteStep;
        p.last_implementation=Some(fresh());p.preparation=Some(handoff());
        reset(&mut p,&input).unwrap();p.validate_storage(input.id).unwrap();
        assert_eq!(p.phase,Phase::CompleteStep);assert!(p.finished.is_empty());assert!(p.paused);
        assert_eq!(p.recovered_attempts[0].phase,Phase::CompleteStep);
    }
    fn handoff()->Handoff {Handoff{trace:fresh(),preparation:Preparation{outcome:PreparationOutcome::Ready,material:"source reference".into()}}}
    #[test]
    fn decision_reset_archives_material_and_requires_fresh_preparation(){
        let (mut p,input)=interrupted();let mut h=handoff();h.preparation.outcome=PreparationOutcome::DecisionRequired;
        p.preparation=Some(h);reset(&mut p,&input).unwrap();
        p.validate_storage(input.id).unwrap();
        assert_eq!(p.phase,Phase::Prepare);assert!(p.preparation.is_none()&&p.paused);
        assert_eq!(p.recovered_attempts[0].preparation.as_ref().unwrap().preparation.outcome,PreparationOutcome::DecisionRequired);
    }
}
