//! Presentation of Flow-owned facts, independent of the selected model interaction.
use super::{Entry,Fields};
use mrc_wire_automation::flow::{Phase,Progress,ProgressEvent};
use protocol::output::{Kind,Record};

pub fn flow_progress(record:&Record)->Option<Entry>{
    if record.component!="mrc-flow"||record.kind!=Kind::Data||record.surface!="progress"{return None;}
    let p:Progress=serde_json::from_value(record.values.get("")?.clone()).ok()?;
    if p.worker!=record.trace_id||p.total==0||p.index>p.total||p.finished>p.total{return None;}
    let phase=match p.phase{Phase::Prepare=>"preparation",Phase::Implement=>"implementation",Phase::CompleteStep=>"recording completion",Phase::Completed=>"completed"};
    let title=match p.event{
        ProgressEvent::Started=>"Worker started",ProgressEvent::PhaseChanged=>"Phase changed",
        ProgressEvent::Dispatched=>"Interaction dispatched",ProgressEvent::Prepared=>"Preparation retained",
        ProgressEvent::StepFinished=>"Step finished",ProgressEvent::Completed=>"Flow completed",ProgressEvent::Paused=>"Flow paused",
        ProgressEvent::Blocked=>"Flow blocked",ProgressEvent::Interrupted=>"Worker interrupted",
    };
    let mut f=Fields::from(title).separator(" · ").description("flow ").value(p.flow_id)
        .separator(" · ").description("worker ").value(p.worker);
    if p.item_id.is_some(){f=f.separator(" · ").description("step ").value(p.index+1).description("/").value(p.total);}
    f=f.separator(" · ").description(phase).separator(" · ").value(p.finished).description(" finished");
    if let Some(item)=p.item_id{f=f.separator(" · ").description("item ").value(item);}
    if let Some(activity)=p.activity{f=f.separator(" · ").description("activity ").value(activity);}
    if let Some(trace)=p.preparation{f=f.separator(" · ").description("preparation ").value(trace);}
    if let Some(trace)=p.implementation{f=f.separator(" · ").description("implementation ").value(trace);}
    if p.decision_required{f=f.separator(" · ").description("user decision required; read Flow supporting material");}
    if let Some(reason)=p.blocked{f=f.separator(" · ").description(&reason);}
    for report in p.report_refs{f=f.separator(" · ").description("report ").value(report);}
    // Dispatch adds correlation details, not another phase transition. Keep its
    // diagnostic row without repeating the themed phase marker.
    if p.event == ProgressEvent::Dispatched {
        return Some(Entry::Status(f));
    }
    use presentation::model::Purpose;
    let step=if p.index<p.total{format!("flow {}/{}",p.index+1,p.total)}else{"flow".into()};
    let phase=match p.phase {
        Phase::Prepare=>"preparing",Phase::Implement=>"implementing",
        Phase::CompleteStep=>"recording completion",Phase::Completed=>"completed",
    };
    let finished=format!("{}/{} finished",p.finished,p.total);
    let (label,purpose)=match p.event {
        ProgressEvent::Started=>(format!("flow: started · {finished}"),Purpose::Progress),
        ProgressEvent::PhaseChanged|ProgressEvent::Dispatched=>(if p.phase==Phase::Completed{format!("flow: finalizing · {finished}")}else{format!("{step}: {phase}")},Purpose::Progress),
        ProgressEvent::Prepared=>(format!("{step}: {}",if p.decision_required{"decision required"}else{"prepared"}),if p.decision_required{Purpose::Warning}else{Purpose::Progress}),
        ProgressEvent::StepFinished=>(format!("{step}: finished · {finished}"),Purpose::Success),
        ProgressEvent::Completed=>(format!("flow: completed · {finished}"),Purpose::Success),
        ProgressEvent::Paused=>(format!("flow: paused · {finished}"),Purpose::Warning),
        ProgressEvent::Blocked=>(format!("{step}: blocked · {finished}"),Purpose::Error),
        ProgressEvent::Interrupted=>(format!("flow: interrupted · {finished}"),Purpose::Error),
    };
    Some(Entry::Flow{marker:format!("<{label}>"),purpose,details:f})
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn fixture(event:&str)->Record{
        let id="12345678-1234-4234-8234-123456789abc";
        serde_json::from_value(json!({"protocol":"mrc-output","version":2,"trace_id":id,"timestamp_ms":1,
            "target_id":"cli.progress","component":"mrc-flow","instance_id":"fixture","kind":"data","surface":"progress",
            "values":{"":{"flow_id":id,"queue_id":"queue","session_id":"session","worker":id,"event":event,"index":0,"total":6,
                "item_id":id,"phase":"prepare","finished":0,"activity":null,"implementation":id,"preparation":id,
                "decision_required":false,"blocked":"detail\u{1b}[31m","report_refs":[]}}})).unwrap()
    }
    #[test]
    fn flow_facts_have_readable_prompt_safe_presentation(){
        for (event,label) in [("started","Worker started"),("phase_changed","Phase changed"),("dispatched","Interaction dispatched"),("prepared","Preparation retained"),("step_finished","Step finished"),("completed","Flow completed"),("paused","Flow paused"),("blocked","Flow blocked"),("interrupted","Worker interrupted")]{
            let record=fixture(event);
            let entry=flow_progress(&record).unwrap();
            let fields=match entry{Entry::Flow{details:f,..}|Entry::Status(f)=>f,_=>panic!("unexpected entry")};
            assert!(fields.plain().contains(label));assert!(fields.plain().contains("step 1/6"));
            let rendered=fields.render("mrc-flow",&presentation::Options::default(),14,100).plain();
            assert!(!rendered.contains('\u{1b}'));assert!(!rendered.contains("\"flow_id\""));
        }
    }
    #[test]
    fn flow_markers_cover_preparation_execution_and_terminal_states_with_theme_roles(){
        use presentation::model::{Origin,Purpose,Role};
        for (event,phase,decision,finished,label,purpose) in [
            ("phase_changed","prepare",false,0,"<flow 1/6: preparing>",Purpose::Progress),
            ("phase_changed","implement",false,0,"<flow 1/6: implementing>",Purpose::Progress),
            ("prepared","implement",false,0,"<flow 1/6: prepared>",Purpose::Progress),
            ("prepared","prepare",true,0,"<flow 1/6: decision required>",Purpose::Warning),
            ("step_finished","complete_step",false,1,"<flow 1/6: finished · 1/6 finished>",Purpose::Success),
            ("paused","prepare",false,0,"<flow: paused · 0/6 finished>",Purpose::Warning),
            ("blocked","prepare",true,0,"<flow 1/6: blocked · 0/6 finished>",Purpose::Error),
            ("interrupted","implement",false,0,"<flow: interrupted · 0/6 finished>",Purpose::Error),
            ("completed","completed",false,6,"<flow: completed · 6/6 finished>",Purpose::Success),
        ] {
            let mut r=fixture(event);r.values.get_mut("").unwrap()["phase"]=json!(phase);r.values.get_mut("").unwrap()["decision_required"]=json!(decision);r.values.get_mut("").unwrap()["finished"]=json!(finished);
            let Entry::Flow{marker,purpose:actual,..}=flow_progress(&r).unwrap()else{panic!("marker");};
            assert_eq!(marker,label);assert_eq!(actual,purpose);
            let style=presentation::Options::default().theme.resolve(presentation::model::Context{origin:Origin::System,purpose},Role::Label,true);
            assert!(style.foreground_color.is_some());assert!(style.background_color.is_some());
        }
    }
    #[test]
    fn dispatch_preserves_details_without_repeating_phase_markers(){
        for phase in ["prepare", "implement"] {
            let mut changed=fixture("phase_changed");
            changed.values.get_mut("").unwrap()["phase"]=json!(phase);
            assert!(matches!(flow_progress(&changed),Some(Entry::Flow{..})));
            let mut dispatched=fixture("dispatched");
            dispatched.values.get_mut("").unwrap()["phase"]=json!(phase);
            let Some(Entry::Status(details))=flow_progress(&dispatched)else{panic!("dispatch must not repeat the phase tag");};
            assert!(details.plain().contains("Interaction dispatched"));
            assert!(details.plain().contains("preparation "));
            assert!(details.plain().contains("implementation "));
        }
    }
    #[test]
    fn flow_facts_reject_wrong_correlation_and_incomplete_projections(){
        let mut r=fixture("completed");r.trace_id="22345678-1234-4234-8234-123456789abc".parse().unwrap();assert!(flow_progress(&r).is_none());
        r=fixture("completed");r.values.clear();assert!(flow_progress(&r).is_none());
    }
}
