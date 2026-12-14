use crate::{Fault,Result,store::Args};
use base64::{Engine,engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::{Value,json};
use protocol::tools::Request;
use std::sync::atomic::{AtomicBool,Ordering};

static CANCELLED:AtomicBool=AtomicBool::new(false);
pub(crate) fn cancelled()->bool{CANCELLED.load(Ordering::Relaxed)}
extern "C" fn cancel(_:libc::c_int) { CANCELLED.store(true,Ordering::Relaxed); }

// The embedded Artifact client owns a helper process group. Give it the same
// cancellation signal its standalone entry point would receive.
pub(crate) fn select_cancellation()->Result<()> {
    unsafe {
        let mut action:libc::sigaction=std::mem::zeroed();
        action.sa_sigaction=cancel as *const () as usize;
        libc::sigemptyset(&mut action.sa_mask);
        for signal in [libc::SIGINT,libc::SIGTERM] {
            if libc::sigaction(signal,&action,std::ptr::null_mut())!=0 {
                let err=std::io::Error::last_os_error();
                return Err(Fault{code:"session_failed",message:"Could not establish Compare cancellation".into(),
                    facts:mrc_reporting::io_facts(&err),recoverable:false,terminal:None});
            }
        }
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(untagged,deny_unknown_fields)]
enum Operand {
    Text { text:String },
    Scratch { scratch:Reference },
    Artifact { artifact:mrc_wire_artifact::tool_artifact::Input },
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reference {pad:String,id:i64,revision:Option<i64>,field:Option<String>}
struct Text {data:String, range:Option<Value>}

fn load(value:&Value,req:&Request,reporter:&mrc_reporting::Context,spec:&Value)->Result<Text>{
    let operand = Operand::deserialize(value).map_err(|_| {
        let hint = spec["anyOf"].as_array().into_iter().flatten()
            .find(|branch| branch["required"][0].as_str().is_some_and(|k| value.get(k).is_some()))
            .and_then(|branch| protocol::tools::argument_hint(value, branch));
        Fault::input(hint.as_deref().unwrap_or("Expected one text, scratch or artifact operand."))
    })?;
    let data=match operand {
        Operand::Text{text}=>text,
        Operand::Scratch{scratch:r}=>{
            if !matches!(r.pad.as_str(),"run"|"goal"){return Err(Fault::input("scratch.pad must be run or goal."));}
            if r.id < 1 { return Err(Fault::input("scratch.id must be positive.")); }
            if r.revision.is_some_and(|n|n<1){return Err(Fault::input("scratch.revision must be positive."));}
            let field=r.field.as_deref().unwrap_or("body");
            if !matches!(field,"title"|"body"|"summary"|"progress"|"prospect"){return Err(Fault::input("Unknown scratch field."));}
            if r.pad=="goal" && req.config["scratch"]["goal_id"].as_str().is_none(){
                return Err(Fault::input("This Run has no selected Goal."));
            }
            let e=if r.pad=="goal" {
                let mut read:Request=serde_json::from_value(serde_json::to_value(req).map_err(|_|Fault::binding())?).map_err(|_|Fault::binding())?;read.operation="goal_scratch_read".into();
                read.input=json!({"id":r.id});if let Some(revision)=r.revision{read.input["revision"]=json!(revision);}
                crate::route::goal(&read,reporter)?
            }else{crate::bound_store(req,&r.pad,false,reporter)?.read(&Args{id:Some(r.id),revision:r.revision,..Default::default()})?};
            if e["is_error"]==true{return Err(Fault::input(e["error"]["message"].as_str().unwrap_or("No such Goal Scratch entry.")));}
            let selected=if r.field.is_none() && e["kind"]=="progress" {"progress"} else {field};
            let data=e.get(selected).and_then(Value::as_str)
                .ok_or_else(||Fault::input("This entry does not have the selected Scratch field."))?.to_owned();
            return Ok(Text{data,range:Some(json!({"pad":r.pad,"id":r.id,"revision":e["revision"],"field":selected}))});
        }
        Operand::Artifact{artifact}=>{
            let gate=req.config.get("artifact_gate").ok_or_else(Fault::binding)?;
            let binding:protocol::interfaces::runtime_gate::Binding=serde_json::from_value(gate.clone()).map_err(|_|Fault::binding())?;
            protocol::validation::Validate::validate(&binding).map_err(|_|Fault::binding())?;
            let request=json!({"protocol":"mrc-component","version":1,"trace_id":req.trace_id,
                "operation":"artifact_retrieve","input":artifact,"config":{"runtime_gate":gate}});
            // Give the model ordinary argument feedback before starting a Gate exchange.
            mrc_wire_artifact::tool_artifact::Request::parse(request.clone())
                .map_err(|e|Fault::input(&format!("Invalid Artifact range or binding: {e}")))?;
            let reply=mrc_tool_artifact::invoke(request,&||CANCELLED.load(Ordering::Relaxed),reporter);
            let result=&reply["result"];
            if reply["status"]!="completed" {
                return Err(Fault::dependency(reply));
            }
            if let Some(reason)=result["read_error"].as_str(){return Err(Fault::input(&format!("Artifact read failed: {reason}")));}
            let bytes=STANDARD.decode(result["data"].as_str().ok_or_else(Fault::binding)?).map_err(|_|Fault::binding())?;
            let data=String::from_utf8(bytes).map_err(|_|Fault::input("Artifact range must be UTF-8. Choose a range on character boundaries."))?;
            return Ok(Text{data,range:Some(json!({"artifact_id":result["artifact_id"],"offset":result["offset"],"bytes":result["bytes_read"],"eof":result["eof"]}))});
        }
    };
    if data.len()>65536{return Err(Fault::input("Compare supports up to 65536 UTF-8 bytes per inline operand."));}
    Ok(Text{data,range:None})
}

pub fn compare(req:&Request,reporter:&mrc_reporting::Context,parameters:&Value)->Result<Value>{
    if req.input["left"].get("artifact").is_some() || req.input["right"].get("artifact").is_some() {select_cancellation()?;}
    let read = |side: &str| {
        load(&req.input[side], req, reporter, &parameters["properties"][side]).map_err(|mut fault| {
            if fault.recoverable { fault.message = format!("{side} operand: {}", fault.message); }
            fault
        })
    };
    let left=read("left")?;
    let right=read("right")?;
    let mut result=json!({"equal_in_compared_ranges":left.data==right.data,"left_range":left.range,"right_range":right.range});
    if left.data!=right.data {
        let a:Vec<_>=left.data.split_inclusive('\n').collect();
        let b:Vec<_>=right.data.split_inclusive('\n').collect();
        let prefix=a.iter().zip(&b).take_while(|(x,y)|x==y).count();
        let suffix=a[prefix..].iter().rev().zip(b[prefix..].iter().rev()).take_while(|(x,y)|x==y).count();
        let span=|lines:&[&str]|{
            let change=&lines[prefix..lines.len()-suffix];
            let mut chars=change.iter().flat_map(|line|line.chars());
            let preview:String=chars.by_ref().take(1200).collect();
            json!({"start_line":prefix+1,"line_count":change.len(),"excerpt":preview,"truncated":chars.next().is_some()})
        };
        result["left_change"]=span(&a);result["right_change"]=span(&b);
    }
    Ok(result)
}
