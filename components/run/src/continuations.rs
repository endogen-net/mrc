//! The Run indexes native provider turns in its existing in-memory history.
//! A model request borrows a selection. Retained products use a readable projection.
use crate::core_contract::Entry;
use crate::working_context::ToolWindows;
use mrc_wire_provider::turn::{Entry as Input, ToolDefinition};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeSet;

pub const TOOL: &str = "run_continuations";
const MAX_RECALL: usize = 8;

pub fn definition() -> ToolDefinition {
    ToolDefinition {
        name: TOOL.into(),
        description: "List tool names and text excerpts for earlier Turns, or replay original items once on the next request. For arguments_omitted, replay reference.turn using start. Results follow their own window. Replay never executes calls. Select 1–8 consecutive Turns numbered from 1. Omit the range to list recent omissions.".into(),
        parameters: json!({"type":"object","properties":{
            "action":{"type":"string","enum":["list","replay"]},
            "start":{"type":"integer","minimum":1},"end":{"type":"integer","minimum":1}},
            "required":["action"],"additionalProperties":false}),
    }
}

#[derive(Clone, Default)]
pub struct Register {
    turns: usize,
    omitted_turns: BTreeSet<usize>,
    requested: BTreeSet<usize>,
    pub restored: usize,
    available: [usize; 3],

}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Query {
    action: String,
    start: Option<usize>,
    end: Option<usize>,
}

impl Register {
    pub fn project(&mut self, history: &[Entry<Value>], initial: usize, fresh: usize,
        limits: [usize; 3], tools: &mut ToolWindows) -> (Vec<Input>, usize)
    {
        self.turns = history.iter().skip(initial).filter(|e| matches!(e, Entry::Turn(_))).count();
        let requested = std::mem::take(&mut self.requested);
        self.omitted_turns.clear();
        self.available=[0;3];
        let [mut messages, mut summaries, mut encrypted] = limits;
        let mut turn = self.turns;
        let mut context = Vec::new();
        // Track the boundary in the projected vector, not the longer Run log.
        let mut projected_fresh = 0;
        for (index, entry) in history.iter().enumerate().rev() {
            context.push(match entry {
                Entry::Message(message) => Input::Message { message: message.clone() },
                Entry::ToolResult { id, output } | Entry::PendingRecall { id, output } => {
                    if index >= initial && !tools.interactions.include_result(
                        id, index >= fresh, requested.contains(&turn),
                    ) {
                        continue;
                    }
                    Input::ToolResult { id: id.clone(), output: output.clone() }
                }
                Entry::Turn(value) if index < initial => Input::Continuation {
                    continuation: mrc_wire_provider::turn::historical_continuation(value),
                },
                Entry::Turn(value) => {
                    let recall = requested.contains(&turn);
                    let mut selected = Vec::new();
                    let mut has_message = false;
                    for item in value["output"].as_array().into_iter().flatten().rev() {
                        match item["type"].as_str() {
                            Some("function_call") => {
                                let (call, omitted) = tools.call(item, turn, index >= fresh, recall);
                                if omitted { self.omitted_turns.insert(turn); }
                                if let Some(call) = call { selected.push(call); }
                            }
                            Some("message") => {
                                has_message = true;
                                if messages == 0 { self.omitted_turns.insert(turn); }
                                if messages > 0 || recall { selected.push(item.clone()); }
                            }
                            Some("reasoning") => {
                                let has_summary = item["summary"].as_array().is_some_and(|s| !s.is_empty());
                                let has_cipher = item["encrypted_content"].is_string();
                                let omit_summary = has_summary && summaries == 0;
                                let omit_cipher = has_cipher && encrypted == 0;
                                if has_summary { self.available[1]+=1; summaries = summaries.saturating_sub(1); }
                                if has_cipher { self.available[2]+=1; encrypted = encrypted.saturating_sub(1); }
                                if omit_summary || omit_cipher { self.omitted_turns.insert(turn); }
                                if recall || (!omit_summary && !omit_cipher) { selected.push(item.clone()); }
                                else if (has_summary && !omit_summary) || (has_cipher && !omit_cipher) {
                                    let mut projected = serde_json::Map::new();
                                    for (key, field) in item.as_object().expect("validated reasoning item") {
                                        if key=="encrypted_content" && omit_cipher { continue; }
                                        let value=if key=="summary" && omit_summary { json!([]) } else { field.clone() };
                                        projected.insert(key.clone(),value);
                                    }
                                    selected.push(Value::Object(projected));
                                }
                            }
                            _ => selected.push(item.clone()),
                        }
                    }
                    if has_message { self.available[0]+=1; messages = messages.saturating_sub(1); }
                    if selected.is_empty() && value["output"].as_array().is_some_and(|v| !v.is_empty()) {
                        turn -= 1;
                        continue;
                    }
                    selected.reverse();
                    let projection=if let Some(original)=value.as_object() {
                        let mut fields:serde_json::Map<String,Value>=original.iter().filter(|(k,_)|k.as_str()!="output")
                            .map(|(k,v)|(k.clone(),v.clone())).collect();
                        if original.contains_key("output") { fields.insert("output".into(), Value::Array(selected)); }
                        Value::Object(fields)
                    } else { value.clone() };
                    turn -= 1;
                    Input::Continuation { continuation: projection }
                }
            });
            projected_fresh += usize::from(index < fresh);
        }
        self.restored = requested.intersection(&self.omitted_turns).count();
        context.reverse();
        (context, projected_fresh)
    }

    pub fn window_stats(&self, limits: [usize; 3]) -> Value {
        let mut stats = json!({});
        for (i,key) in ["assistant_messages","reasoning_summaries","encrypted_reasoning"].into_iter().enumerate() {
            stats[key]=json!({"recent":self.available[i].min(limits[i]),"limit":limits[i],"available":self.available[i]});
        }
        stats["recalled_turns"]=json!(self.restored);
        stats
    }

    pub fn has_omissions(&self) -> bool { !self.omitted_turns.is_empty() }

    pub fn query(&mut self, args: &Value, responses: &[Value]) -> Value {
        let error = |message: &str| json!({"is_error":true,"message":message});
        let Ok(query) = serde_json::from_value::<Query>(args.clone()) else {
            let hint = protocol::tools::argument_hint(args, &definition().parameters);
            return error(hint.as_deref().unwrap_or("Invalid action or Turn range."));
        };
        if query.start.is_none() && (query.action == "replay" || query.end.is_some()) {
            return error("Supply start for replay or when end is present.");
        }
        let last = self.omitted_turns.last().copied().unwrap_or(0);
        let start = query.start.unwrap_or_else(|| last.saturating_sub(MAX_RECALL - 1).max(1));
        let end = query.end.unwrap_or(if query.start.is_some() { start } else { last });
        if start == 0 || end < start || end > self.turns || end - start >= MAX_RECALL {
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
        let numbers: Vec<usize> = if query.start.is_some() { (start..=end).collect() } else {
            self.omitted_turns.iter().rev().take(MAX_RECALL).copied().collect::<Vec<_>>().into_iter().rev().collect()
        };
        for n in numbers {
            let turn = &responses[n - 1]["product"]["result"]["turn"];
            let names = turn["calls"].as_array().into_iter().flatten().take(16)
                .filter_map(|call| call["name"].as_str()).collect::<Vec<_>>();
            let text: String = turn["text"].as_str().unwrap_or_default().chars().take(160).collect();
            entries.push(json!({"turn":n,"calls":names,"text":text}));
        }
        json!({"earlier_turns":self.omitted_turns.len(),"available":self.turns,"turns":entries})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mrc_wire_provider::turn::{Message,Role};
    fn turn(n:usize) -> Entry<Value> {
        Entry::Turn(json!({"version":1,"provider":"openai_responses","output":[
            {"type":"reasoning","encrypted_content":format!("opaque-{n}")},
            {"type":"function_call","call_id":format!("c{n}"),"name":"test"}]}))
    }
    fn output(n:usize) -> Entry<Value> {
        Entry::ToolResult{id:format!("c{n}"), output:json!({"test":n})}
    }
    fn projected(register:&mut Register,history:&[Entry<Value>],limit:usize,_bytes:usize) -> Vec<Input> {
        let (value,_)=register.project(history,1,history.len(),[limit;3],&mut ToolWindows::new(65536,128));
        value
    }
    #[test]
    fn windows_are_independent_and_same_turn_message_groups_stay_together() {
        let m=|name:&str|json!({"type":"message","content":name});
        let r=|summary:&str,cipher:Option<&str>| {
            let mut item=json!({"type":"reasoning","summary":[{"text":summary},{"text":"second part"}]});
            if let Some(cipher)=cipher {item["encrypted_content"]=json!(cipher);}
            item
        };
        let build=|items:Vec<Value>|Entry::Turn(json!({"version":1,"provider":"openai_responses","output":items}));
        let history=vec![build(vec![m("first"),r("a",Some("e1"))]),
            build(vec![m("b1"),m("b2"),r("b",Some("e2")),r("c",None)]),
            build(vec![json!({"type":"function_call","call_id":"c","arguments":"{}"})]),
            Entry::ToolResult{id:"c".into(),output:json!({})}];
        let mut reg=Register::default();
        let sample=|reg:&mut Register| -> Value {
            let (items,_)=reg.project(&history,0,0,[1,1,2],&mut ToolWindows::new(65536,128));
            serde_json::to_value(items).unwrap()
        };
        let ordinary=sample(&mut reg);
        let old=&ordinary[0]["continuation"]["output"];
        assert_eq!(old.as_array().unwrap().len(),1);
        assert_eq!(old[0]["encrypted_content"],"e1");
        assert_eq!(old[0]["summary"],json!([]));
        let current=&ordinary[1]["continuation"]["output"];
        assert_eq!((current[0]["content"].as_str(),current[1]["content"].as_str()),(Some("b1"),Some("b2")));
        assert_eq!(current[2]["summary"],json!([]));
        assert_eq!(current[3]["summary"][0]["text"],"c");
        assert_eq!(reg.available,[2,3,2]);
        reg.query(&json!({"action":"replay","start":1}),&[]);
        assert_eq!(sample(&mut reg)[0]["continuation"]["output"][0]["content"],"first");
        assert_eq!(sample(&mut reg),ordinary);

        // Reverse the pressure. Retain the older summary without its ciphertext,
        // restore both on demand, and return to the same projection once consumed.
        let summaries = |reg:&mut Register| {
            let (items,_) = reg.project(&history,0,0,[1,3,1],&mut ToolWindows::new(65536,128));
            serde_json::to_value(items).unwrap()
        };
        let visible = summaries(&mut reg);
        let earlier = &visible[0]["continuation"]["output"][0];
        assert_eq!(earlier["summary"],r("a",None)["summary"]);
        assert!(earlier.get("encrypted_content").is_none());
        assert_eq!(visible[1]["continuation"]["output"][2],r("b",Some("e2")));
        reg.query(&json!({"action":"replay","start":1}),&[]);
        assert_eq!(summaries(&mut reg)[0]["continuation"]["output"][1],r("a",Some("e1")));
        assert_eq!(summaries(&mut reg),visible);
    }
    #[test]
    fn recall_is_once_ordered_and_keeps_tool_evidence_independent() {
        let mut history=vec![turn(0)];
        for n in 1..=4 {history.extend([turn(n),output(n)]);}
        history.insert(3,Entry::Message(Message{role:Role::User,content:"steer".into()}));
        let mut register=Register::default();
        let initial=serde_json::to_value(projected(&mut register,&history,2,usize::MAX)).unwrap();
        assert_eq!((register.omitted_turns.len(),register.restored),(2,0));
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
        assert!(!register.has_omissions());
    }

    fn call(n: usize, payload: &str) -> Value {
        json!({"type":"function_call","call_id":format!("c{n}"),"id":format!("fc{n}"),
            "name":"lookup","status":"completed","arguments":json!({"key":payload}).to_string()})
    }

    fn batch(calls: &[Value]) -> Entry<Value> {
        Entry::Turn(json!({"version":1,"provider":"openai_responses","output":calls}))
    }

    #[test]
    fn charge_whole_calls_by_encoded_bytes_and_stop_at_the_first_gap() {
        let calls = [call(1,"a"), call(2,&"large".repeat(200)), call(3,"ɸ\n\""), call(4,"z")];
        let history = [batch(&calls),output(1),output(2),output(3),output(4)];
        let size = |v:&Value| serde_json::to_vec(v).unwrap().len();
        let exact = size(&calls[2]) + size(&calls[3]);
        // Even with enough space left for c1, c2 sets the boundary.
        for (limit, refs) in [(exact - 1,3),(exact,2),(exact + size(&calls[0]),2)] {
            let mut tools = ToolWindows::new(limit,128);
            let mut reg = Register::default();
            let (mut context, fresh) = reg.project(&history,0,history.len(),[32;3],&mut tools);
            let Input::Continuation { continuation } = &context[0] else { panic!("missing calls") };
            let items = continuation["output"].as_array().unwrap();
            assert_eq!(items[refs..], calls[refs..]);
            for (i,item) in items[..refs].iter().enumerate() {
                assert_eq!(item["call_id"],calls[i]["call_id"]);
                assert_eq!(item["name"],"lookup");
                assert_eq!(serde_json::from_str::<Value>(item["arguments"].as_str().unwrap()).unwrap(),
                    json!({"arguments_omitted":true,"reference":{"turn":1}}));
            }
            let full_bytes = calls[refs..].iter().map(size).sum::<usize>();
            let ref_bytes = items[..refs].iter().map(size).sum::<usize>();
            let stats = serde_json::to_value(&tools.calls).unwrap();
            assert_eq!(stats["full"],json!({"items":4-refs,"bytes":full_bytes}));
            assert_eq!(stats["referenced"],json!({"items":refs,"bytes":ref_bytes}));
            let results = crate::working_context::apply(&mut context,98304,fresh,0);
            let input = mrc_wire_provider::turn::Input {
                origin:Some(mrc_wire_provider::turn::InputOrigin{initial_entries:0,invocation:2}),
                tools:vec![],context,
            };
            let body = crate::stats::body_with_scratch(&input,&results,&tools.calls,&[]);
            assert_eq!(body["call_references_bytes"],ref_bytes);
            assert_eq!(body["calls_bytes"].as_u64().unwrap()+body["arguments_bytes"].as_u64().unwrap(),full_bytes as u64);
            assert_eq!(body["total_bytes"],(full_bytes + ref_bytes) as u64 + body["full_results_bytes"].as_u64().unwrap());
        }
    }

    #[test]
    fn outer_cutoff_counts_ids_in_a_batch_and_remaps_freshness_after_removing_pairs() {
        let calls: Vec<_> = (1..=129).map(|id|call(id,"x")).collect();
        let mut history = vec![output(0),batch(&calls),output(1),
            Entry::Message(Message{role:Role::User,content:"steer".into()})];
        history.extend((2..=129).map(output));
        let mut reg = Register::default();
        let mut tools = ToolWindows::new(1,128);
        let (mut context,fresh) = reg.project(&history,1,1,[32;3],&mut tools);
        let stat = serde_json::to_value(&tools.interactions).unwrap();
        assert_eq!(stat,json!({"limit":128,"available":129,"recent":128,"fresh_overflow_items":1,"recalled_items":0}));
        assert_eq!(serde_json::to_value(&tools.calls).unwrap()["fresh_overflow_items"],129);
        assert_eq!(fresh,1);
        let results = crate::working_context::apply(&mut context,1,fresh,1);
        assert_eq!(serde_json::to_value(results).unwrap()["full"]["items"],129);
        assert!(!reg.has_omissions());

        let boundary = history.len();
        history.extend([batch(&[call(130,"next")]),output(130)]);
        let mut tools = ToolWindows::new(1,128);
        let (mut context,fresh) = reg.project(&history,1,boundary,[32;3],&mut tools);
        assert_eq!(fresh,context.len()-2);
        assert!(matches!(&context[0], Input::ToolResult{id,..} if id=="c0"));
        assert!(matches!(&context[2], Input::Message{message} if message.content=="steer"));
        let ids = context.iter().skip(1).filter_map(|item| match item {
            Input::ToolResult{id,..}=>Some(id.clone()),_=>None,
        }).collect::<Vec<_>>();
        let names = context.iter().filter_map(|item| match item {
            Input::Continuation{continuation}=>continuation["output"].as_array(),_=>None,
        }).flatten().map(|item|item["call_id"].as_str().unwrap()).collect::<Vec<_>>();
        assert_eq!(ids,(3..=130).map(|i|format!("c{i}")).collect::<Vec<_>>());
        assert_eq!(names,ids);
        let results = crate::working_context::apply(&mut context,1,fresh,1);
        let stats = serde_json::to_value(results).unwrap();
        assert_eq!(stats["full"]["items"],1);
        assert_eq!(stats["unavailable_items"],127);
        assert_eq!(serde_json::to_value(&tools.calls).unwrap()["referenced"]["items"],127);
        assert_eq!(reg.omitted_turns,BTreeSet::from([1]));
    }
}
