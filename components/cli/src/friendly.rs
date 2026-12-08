use serde_json::Value;
#[path="account/view.rs"] mod account;
enum View {Identity,Quota,Credits,Limits}
struct Command {view:View,raw:bool}
impl Command{
    fn parse(line:&str)->Self {
        let view=match line.split_whitespace().next(){Some("/quota")=>View::Quota,_=>match line.split_whitespace().nth(1){
            Some("credits")=>View::Credits,Some("limits")=>View::Limits,_=>View::Identity}};
        Self{view,raw:line.split_whitespace().any(|w|w=="--raw")}
    }
}
pub fn render(name:&str,value:&Value,columns:usize)->Option<String>{
    use protocol::validation::Validate;
    use std::fmt::Write;
    if matches!(name,"/account"|"/quota"){
        let account:protocol::interfaces::auth::AccountData=serde_json::from_value(value.clone()).ok()?;
        account.validate().ok()?;
        let now=time::OffsetDateTime::now_utc().unix_timestamp();
        let content=account::render(&Command::parse(name),&[account],&Default::default(),columns,now);
        return Some(format!("{}\n",content.plain().trim_end()));
    }
    let data=value.get("data").unwrap_or(value);
    if let Some(status)=data.get("status").filter(|v|v.is_object()).or_else(||data.get("queue_id").map(|_|data)) {
        if let Ok(q)=serde_json::from_value::<protocol::interfaces::host::QueueStatus>(status.clone()){
            let mut text=format!("Queue {} · {} pending · drain {} · continuation {}\n",q.queue_id,q.pending_count,
                if q.enabled{"running"}else{"off"},if q.autostart{"on"}else{"off"});
            for item in q.items{let _=writeln!(text,"{}  {}  {}{}",item.position,item.state,crate::input::safe(&item.prompt_prefix),if item.prompt_truncated{"…"}else{""});}
            if q.more{text.push_str("More items available.\n");}
            if let Some(f)=q.fault{let _=writeln!(text,"{}",crate::input::safe(&f));}
            for id in q.unresolved_handoffs{let _=writeln!(text,"Unresolved handoff {id}");}
            return Some(text);
        }
    }
    if name=="/status" && let Some(id)=data["session_id"].as_str(){
        let mut text=format!("Session {}\n",crate::input::safe(id));
        if let Some(unit)=data["unit_id"].as_str(){let _=writeln!(text,"Active unit {unit}");}
        let activities=data["interactions"].as_array()?;
        if activities.is_empty(){text.push_str("No active interaction.\n");}
        for a in activities{let _=writeln!(text,"{}  {}",a["invocation_id"].as_str()?,a["state"].as_str()?);}
        return Some(text);
    }
    if name=="/cancel" && let Some(requested)=data["requested"].as_bool(){
        return Some(format!("{} {}\n",data["invocation_id"].as_str()?,if requested{"cancellation requested; wait for settlement before submitting again. Interrupted tools may have external effects."}else{"already exited; inspect settlement before retrying"}));
    }
    None
}
