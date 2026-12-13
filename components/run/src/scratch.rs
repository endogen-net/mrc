//! Transient, model-authored working data. Conversation recording retains its
//! existing meaning. Only the current views are projected into a provider request.
use mrc_wire_provider::turn::{Entry,Message,Role};
use serde_json::Value;

#[derive(Clone,Default)]
pub struct Projection {
    pub(crate) run_enabled:bool,
    pub(crate) goal_enabled:bool,
    pub(crate) goal:Option<View>,
    pub(crate) run:Option<View>,
}
#[derive(Clone)]
pub(crate) struct View {
    message: Message,
    items: usize,
    total: usize,
    bytes: usize,
    working_notes_bytes: usize,
}
pub(crate) struct Section {pub name:&'static str,pub items:usize,pub total:usize,pub bytes:usize}

impl Projection {
    pub(crate) fn update(&mut self,goal:bool,data:&Value)->Result<(),crate::core_contract::Failure>{
        let invalid=||crate::core_contract::Failure::new("execute_protocol_invalid");
        let entries=data["entries"].as_array().ok_or_else(invalid)?;
        let items=entries.len();
        let total=if goal { usize::try_from(data["total"].as_u64().ok_or_else(invalid)?).map_err(|_|invalid())? }else{items};
        if total<items || entries.iter().any(|e| e["id"].as_u64().is_none() || e["revision"].as_u64().is_none()
            || !e["title"].is_string() || !(if goal {e["summary"].is_string()}
                else if e["kind"]=="progress" {e["progress"].is_string() && e["prospect"].is_string()}
                else {e["body"].is_string()})){
            return Err(invalid());
        }
        if goal {self.goal_enabled=true;} else {self.run_enabled=true;}
        let slot=if goal{&mut self.goal}else{&mut self.run};
        if items==0 { *slot=None;return Ok(()); }
        let label=if goal{format!("Goal Scratch — showing {items} of {total} current entries. Historical model notes.")}
            else{"Run Scratch — current working notes by the model.".to_owned()};
        let mut current:Vec<_>=entries.iter().map(|e|if goal {e.clone()} else {
            let mut item=serde_json::json!({"id":e["id"],"revision":e["revision"],"pad_revision":e["pad_revision"],
                "created_turn":e["created_turn"],"turn":e["turn"],"title":e["title"]});
            if e["kind"]=="progress" {
                item["progress"]=e["progress"].clone();
                item["prospect"]=e["prospect"].clone();
            } else {
                item["body"]=e["body"].clone();
            }
            item
        }).collect();
        let make_message = |entries: &[Value]| -> Result<Message, crate::core_contract::Failure> {
            let encoded = serde_json::to_string(entries).map_err(|_| invalid())?;
            Ok(Message { role: Role::Assistant, content: format!("{label}\n{encoded}") })
        };
        let message = make_message(&current)?;
        let bytes = serde_json::to_vec(&message).expect("provider message").len();
        // Measure once when the view changes. Working notes form the baseline.
        // The extra cost of Progress and Prospect includes JSON escaping and
        // its separator, or the whole message when it is the only entry.
        let working_notes_bytes = if goal {
            0
        } else {
            current.retain(|entry| entry.get("body").is_some());
            match current.len() {
                0 => 0,
                n if n == items => bytes,
                _ => serde_json::to_vec(&make_message(&current)?).expect("provider message").len(),
            }
        };
        *slot = Some(View { message, items, total, bytes, working_notes_bytes });
        Ok(())
    }
    pub(crate) fn complete_stats(&self,body:&mut Value) {
        for (name,enabled) in [("goal_scratch",self.goal_enabled),("run_scratch",self.run_enabled)] {
            if enabled && body.get(name).is_none() {
                body[name]=serde_json::json!({"items":0,"total":0,"bytes":0});
            }
        }
        if self.run_enabled {
            let (working, progress) = self.run.as_ref().map_or((0, 0), |view| {
                (view.working_notes_bytes, view.bytes - view.working_notes_bytes)
            });
            body["run_scratch"]["parts"] = serde_json::json!({
                "working_notes": working,
                "progress_and_prospect": progress,
            });
        }
    }
    pub(crate) fn insert(&self,context:&mut Vec<Entry>,start:usize)->Vec<Section>{
        let mut sections=vec![];
        for (name,view) in [("goal_scratch",&self.goal),("run_scratch",&self.run)] {
            if let Some(view)=view {
                let entry = Entry::Message { message: view.message.clone() };
                context.insert(start+sections.len(),entry);
                sections.push(Section{name,items:view.items,total:view.total,bytes:view.bytes});
            }
        }
        sections
    }
}
