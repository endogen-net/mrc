//! The Run indexes native provider turns in its existing in-memory history.
//! A model request borrows a selection. Retained products use a readable projection.
use crate::core_contract::Entry;
use protocol::interfaces::turn::{Entry as Input, ToolDefinition};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeSet;

pub const TOOL: &str = "run_continuations";
const MAX_RECALL: usize = 8;

pub fn definition() -> ToolDefinition {
    ToolDefinition {
        name: TOOL.into(),
        description: "Earlier provider turns are available in this live Run. List an inclusive range to see tool names and text excerpts, or replay it once on the next model request. Past tool calls are never executed by replay. Turn numbers start at 1. Omit start and end to list the latest omitted turns. Each range contains at most eight turns.".into(),
        parameters: json!({"type":"object","properties":{
            "action":{"type":"string","enum":["list","replay"]},
            "start":{"type":"integer","minimum":1},"end":{"type":"integer","minimum":1}},
            "required":["action"],"additionalProperties":false}),
    }
}

#[derive(Clone, Default)]
pub struct Register {
    sizes: Vec<usize>,
    scanned: usize,
    requested: BTreeSet<usize>,
    pub recent: usize,
    pub omitted: usize,
    pub restored: usize,
    pub byte_limited: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Query {
    action: String,
    start: Option<usize>,
    end: Option<usize>,
}

impl Register {
    pub fn clear_requested(&mut self) { self.requested.clear(); }
    pub fn project(&mut self, history: &[Entry<Value>], initial: usize, fresh: usize,
        limit: usize, byte_limit: usize) -> (Vec<Input>, usize)
    {
        for item in history.iter().skip(self.scanned.max(initial)) {
            if let Entry::Turn(value) = item {
                self.sizes.push(serde_json::to_vec(value).expect("JSON value").len());
            }
        }
        self.scanned = history.len();
        self.recent = 0;
        self.byte_limited = false;
        let mut bytes = 0;
        for &size in self.sizes.iter().rev().take(limit) {
            if self.recent > 0 && bytes + size > byte_limit {
                self.byte_limited = true;
                break;
            }
            self.recent += 1;
            bytes += size;
        }
        self.omitted = self.sizes.len() - self.recent;
        let requested = std::mem::take(&mut self.requested);
        self.restored = requested.range(..=self.omitted).count();

        let mut context = Vec::new();
        let mut before_fresh = 0;
        let mut turn = 0;
        for (index, item) in history.iter().enumerate() {
            if index >= initial && matches!(item, Entry::Turn(_)) { turn += 1; }
            let expired = turn > 0 && turn <= self.omitted && !requested.contains(&turn);
            if index < fresh { before_fresh += 1; }
            context.push(match item {
                Entry::Message(message) => Input::Message { message: message.clone() },
                Entry::Turn(value) => Input::Continuation { continuation: if index < initial {
                    protocol::interfaces::turn::historical_continuation(value)
                } else if expired {
                    protocol::interfaces::turn::call_continuation(value)
                } else { value.clone() } },
                Entry::ToolResult { id, output } => Input::ToolResult { id: id.clone(), output: output.clone() },
            });
        }
        (context, before_fresh)
    }

    pub fn query(&mut self, args: &Value, responses: &[Value]) -> Value {
        let error = |message: &str| json!({"is_error":true,"message":message});
        let Ok(query) = serde_json::from_value::<Query>(args.clone()) else {
            return error("Invalid range arguments.");
        };
        if query.start.is_none() && (query.action == "replay" || query.end.is_some()) {
            return error("Choose a start turn for this range.");
        }
        let start = query.start.unwrap_or_else(|| self.omitted.saturating_sub(MAX_RECALL - 1).max(1));
        let end = query.end.unwrap_or(if query.start.is_some() { start } else { self.omitted });
        if start == 0 || end < start || end > self.sizes.len() || end - start >= MAX_RECALL {
            return error("Choose one to eight existing turns, inclusive.");
        }
        if query.action == "replay" {
            let new_turns = (start..=end).filter(|n| !self.requested.contains(n)).count();
            if self.requested.len() + new_turns > MAX_RECALL {
                return error("At most eight requested turns per provider request.");
            }
            self.requested.extend(start..=end);
            return json!({"selected_for_next_request":[start,end]});
        }
        if query.action != "list" { return error("Choose list or replay."); }
        let mut entries = Vec::new();
        for n in start..=end {
            let turn = &responses[n - 1]["product"]["result"]["turn"];
            let names = turn["calls"].as_array().into_iter().flatten().take(16)
                .filter_map(|call| call["name"].as_str()).collect::<Vec<_>>();
            let text: String = turn["text"].as_str().unwrap_or_default().chars().take(160).collect();
            entries.push(json!({"turn":n,"calls":names,"text":text}));
        }
        json!({"earlier_turns":self.omitted,"available":self.sizes.len(),"turns":entries})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::interfaces::turn::{Message,Role};
    fn turn(n:usize) -> Entry<Value> {
        Entry::Turn(json!({"version":1,"provider":"openai_responses","output":[
            {"type":"reasoning","encrypted_content":format!("opaque-{n}")},
            {"type":"function_call","call_id":format!("c{n}"),"name":"test"}]}))
    }
    fn output(n:usize) -> Entry<Value> {
        Entry::ToolResult{id:format!("c{n}"), output:json!({"test":n})}
    }
    fn projected(register:&mut Register,history:&[Entry<Value>],limit:usize,bytes:usize) -> Vec<Input> {
        let (mut value,fresh)=register.project(history,1,history.len(),limit,bytes);
        crate::working_context::apply(&mut value,32,fresh,false);
        value
    }
    #[test]
    fn recall_is_once_ordered_and_keeps_tool_evidence_independent() {
        let mut history=vec![turn(0)];
        for n in 1..=4 {history.extend([turn(n),output(n)]);}
        history.insert(3,Entry::Message(Message{role:Role::User,content:"steer".into()}));
        let mut register=Register::default();
        let initial=serde_json::to_value(projected(&mut register,&history,2,usize::MAX)).unwrap();
        assert_eq!((register.recent,register.omitted,register.restored),(2,2,0));
        assert!(!initial.to_string().contains("opaque-0"));
        assert!(!initial.to_string().contains("opaque-1"));
        assert_eq!(initial[1]["continuation"]["output"][0]["call_id"],"c1");
        assert_eq!(initial[2]["type"],"tool_result");
        assert!(initial.to_string().contains("steer"));
        let evidence=(1..=4).map(|n|json!({"product":{"result":{"turn":{"calls":[{"name":"test"}],"text":format!("text-{n}")}}}})).collect::<Vec<_>>();
        let listed=register.query(&json!({"action":"list","start":1,"end":2}),&evidence);
        assert_eq!(listed["turns"][1]["text"],"text-2");
        assert_eq!(listed["turns"][0]["calls"][0],"test");
        assert!(!listed.to_string().contains("opaque"));
        assert!(register.query(&json!({"action":"replay","start":0}),&evidence)["is_error"]==true);
        assert!(register.query(&json!({"action":"replay","start":1,"end":2}),&evidence).get("is_error").is_none());
        let next=projected(&mut register,&history,2,usize::MAX);
        assert_eq!(register.restored,2);
        let calls:Vec<_>=next.iter().filter_map(|entry|match entry {
            Input::ToolResult{id,..}=>Some(id.as_str()),_=>None
        }).collect();
        assert_eq!(calls,["c1","c2","c3","c4"]);
        assert!(serde_json::to_string(&next).unwrap().contains("opaque-1"));
        assert_eq!(serde_json::to_value(projected(&mut register,&history,2,usize::MAX)).unwrap(),initial);
        projected(&mut register,&history,32,1);
        assert_eq!((register.recent,register.omitted),(1,3));
    }
}
