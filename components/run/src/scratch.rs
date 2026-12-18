//! Current Scratch views and append-only changes for the live provider input.
//! Replacing an earlier message would invalidate its reasoning prefix.
use mrc_wire_provider::turn::{Entry, Message, Role};
use serde_json::{Value, json};

#[derive(Clone, Default)]
pub struct Projection {
    pub(crate) run_enabled: bool,
    pub(crate) goal_enabled: bool,
    pub(crate) goal: Option<View>,
    pub(crate) run: Option<View>,
}

#[derive(Clone, PartialEq)]
pub(crate) struct View {
    entries: Vec<Value>,
    total: usize,
}

pub(crate) struct Section {
    pub index: usize,
    goal: bool,
    pub bytes: usize,
    working: usize,
}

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
        *slot = Some(View { entries: current, total });
        Ok(())
    }

    /// The first input after a boundary has no prior view. Subsequent messages
    /// contain just revised entries and IDs that left the view.
    pub(crate) fn append_changes(&self, prior: &Projection, context: &mut Vec<Entry>,
        sections: &mut Vec<Section>) {
        for (goal, latest, old) in [(true, &self.goal, &prior.goal), (false, &self.run, &prior.run)] {
            if latest == old { continue; }
            let entries = latest.as_ref().map_or(&[][..], |v| v.entries.as_slice());
            let total = latest.as_ref().map_or(0, |v| v.total);
            let earlier = old.as_ref().map_or(&[][..], |v| v.entries.as_slice());
            let mut changed: Vec<_> = entries.iter().filter(|e| !earlier.contains(e)).collect();
            let removed: Vec<_> = earlier.iter()
                .filter(|e| !entries.iter().any(|n| n["id"] == e["id"]))
                .map(|e| &e["id"]).collect();
            let mut label = if goal {
                format!("Goal Scratch — showing {} of {total} current entries. Historical model notes.", entries.len())
            } else {
                "Run Scratch — current working notes by the model.".to_owned()
            };
            if old.is_some() {
                label.push_str(" Changes since the previous view. Replace entries by ID.");
                if !removed.is_empty() {
                    let action = if goal { "No longer in the index" } else { "Retired" };
                    label.push_str(&format!(" {action} IDs {}.", json!(removed)));
                }
            }
            let message_for = |values: &[&Value]| Message {
                role: Role::Assistant,
                content: format!("{label}\n{}", json!(values)),
            };
            let message = message_for(&changed);
            let bytes = serde_json::to_vec(&message).expect("Scratch message").len();
            // Count the shared framing once, with working notes when present.
            let working = if goal { 0 } else if changed.is_empty() {
                if earlier.iter().any(|e| e.get("body").is_some()) { bytes } else { 0 }
            } else {
                changed.retain(|e| e.get("body").is_some());
                if changed.is_empty() { 0 } else {
                    serde_json::to_vec(&message_for(&changed)).expect("Scratch message").len()
                }
            };
            sections.push(Section { index: context.len(), goal, bytes, working });
            context.push(Entry::Message { message });
        }
    }

    pub(crate) fn complete_stats(&self, body: &mut Value, sections: &[Section]) {
        for (goal, name, enabled, current) in [
            (true, "goal_scratch", self.goal_enabled, &self.goal),
            (false, "run_scratch", self.run_enabled, &self.run),
        ] {
            let bytes: usize = sections.iter().filter(|s| s.goal == goal).map(|s| s.bytes).sum();
            if !enabled && bytes == 0 { continue; }
            let (items, total) = current.as_ref().map_or((0, 0), |v| (v.entries.len(), v.total));
            body[name] = json!({"items":items, "total":total, "bytes":bytes});
            if !goal {
                let working: usize = sections.iter().map(|s| s.working).sum();
                body[name]["parts"] = json!({
                    "working_notes":working, "progress_and_prospect":bytes - working
                });
            }
        }
    }
}
