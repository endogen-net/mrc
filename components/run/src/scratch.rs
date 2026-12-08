//! Transient, model-authored working data. Conversation recording retains its
//! existing meaning. Only the current views are projected into a provider request.
use protocol::interfaces::turn::{Entry,Message,Role};
use serde_json::Value;

#[derive(Clone,Default)]
pub struct Projection {
    pub(crate) run_enabled:bool,
    pub(crate) goal_enabled:bool,
    pub(crate) goal:Option<View>,
    pub(crate) run:Option<View>,
}
#[derive(Clone)]
pub(crate) struct View { content:String, items:usize, total:usize }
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
        let label=if goal{format!("Goal Scratch — showing {items} of {total} current entries. Search covers all {total}. Historical model notes.")}
            else{"Run Scratch — current working notes by the model.".to_owned()};
        let current:Vec<_>=entries.iter().map(|e|if goal {e.clone()} else {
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
        let content=format!("{label}\n{}",serde_json::to_string(&current).map_err(|_|invalid())?);
        *slot=Some(View{content,items,total});Ok(())
    }
    pub(crate) fn include_empty_counts(&self,body:&mut Value) {
        for (name,enabled) in [("goal_scratch",self.goal_enabled),("run_scratch",self.run_enabled)] {
            if enabled && body.get(name).is_none() {
                body[name]=serde_json::json!({"items":0,"total":0,"bytes":0});
            }
        }
    }
    pub(crate) fn insert(&self,context:&mut Vec<Entry>,start:usize)->Vec<Section>{
        let mut sections=vec![];
        for (name,view) in [("goal_scratch",&self.goal),("run_scratch",&self.run)] {
            if let Some(view)=view {
                let entry=Entry::Message{message:Message{role:Role::Assistant,content:view.content.clone()}};
                let bytes=serde_json::to_vec(&entry).expect("prepared entry").len();
                context.insert(start+sections.len(),entry);
                sections.push(Section{name,items:view.items,total:view.total,bytes});
            }
        }
        sections
    }
}
