//! Read Run's recorded tool calls on the selected State route. The mailbox
//! supplies the dispatch cursor, including while Run is parked between calls.
use crate::{client, component_commands::Commands, failure::Failure, last::state_call};
use protocol::TraceId;
use mrc_wire_host::host;
use mrc_wire_session::{state, submit::RecordingSelection};
use serde_json::{json, Value};
use std::{collections::{HashMap, HashSet}, path::Path};

fn invalid(reason: impl AsRef<str>) -> Failure {
    Failure::new("input_invalid",false).context("reason",reason.as_ref())
}
fn inconsistent() -> Failure {Failure::new("dependency_error",false)}
pub async fn position(host:&Path,id:TraceId)->Result<Value,Failure> {
    let reply=client::control(host,client::trace(),host::Command::MailboxInspect{invocation_id:id}).await?;
    match reply {
        host::Reply::Mailbox{invocation_id,component,position,pending,closed,..} if invocation_id==id && component=="run"=>
            Ok(json!({"invocation_id":id,"position":position,"closed":closed,
                "requested":pending.iter().filter_map(|m|m.command["type"].as_str())
                    .filter(|s|matches!(*s,"pause"|"resume")).last()})),
        _=>Err(inconsistent()),
    }
}

fn number(s:&str,n:usize)->Result<usize,Failure>{
    s.parse::<usize>().ok().filter(|x|*x>0 && *x<=n)
        .ok_or_else(||invalid(format!("Tool number {s} is outside 1..{n}")))
}
fn select(s:&str,n:usize,previous:usize)->Result<Vec<usize>,Failure>{
    let mut out=Vec::new();
    let mut seen=HashSet::new();
    let mut add=|i|{if seen.insert(i){out.push(i);}};
    for part in s.split(',').map(str::trim) {
        match part {
            "previous" if previous>0=>add(previous),
            "previous"=>return Err(invalid("No previous tool call")),
            "next" if previous<n=>add(previous+1),
            "next"=>return Err(invalid("No next tool call is known")),
            _ if part.starts_with('+') || part.starts_with('-')=>{
                let count=part[1..].parse::<usize>().ok().filter(|x|*x>0)
                    .ok_or_else(||invalid("Use a positive count"))?;
                let end=if part.starts_with('-'){previous}else{n};
                let count=count.min(end);
                let start=if part.starts_with('-'){end-count}else{0};
                for i in start+1..=start+count{add(i);}
            }
            _ if part.contains('-')=>{
                let (a,b)=part.split_once('-').unwrap();
                let (a,b)=(number(a,n)?,number(b,n)?);
                if a<=b{for i in a..=b{add(i);}}else{for i in (b..=a).rev(){add(i);}}
            }
            _=>add(number(part,n)?),
        }
    }
    Ok(out)
}

fn preview(value:&Value)->String{
    let raw=value.as_str().map(str::to_owned).unwrap_or_else(||value.to_string());
    let mut chars=raw.chars();
    let mut out:String=chars.by_ref().take(100).map(|c|if c.is_control(){' '}else{c}).collect();
    if chars.next().is_some(){out.push('…');}
    out
}

async fn checked(endpoint:&Commands,config:&Value,op:state::Operation)->Result<Value,Failure>{
    let value=crate::last::call_operation(endpoint,config,&op).await?;
    state::validate_bounded_read_result(&op,value.clone()).map_err(|_|inconsistent())?;
    Ok(value)
}
async fn field(endpoint:&Commands,config:&Value,record:&state::InteractionSummary,field:state::InteractionField)->Result<Value,Failure>{
    use base64::{Engine,engine::general_purpose::STANDARD};
    let mut bytes=Vec::new();
    loop {
        let v=checked(endpoint,config,state::Operation::InteractionRead{interaction_id:record.id.clone(),
            scope_id:record.scope_id.clone(),field,expected_version:record.version.clone(),offset:bytes.len() as u64,
            max_bytes:state::MAX_INTERACTION_CHUNK}).await?;
        let chunk:state::InteractionChunk=serde_json::from_value(v).map_err(|_|inconsistent())?;
        let data=STANDARD.decode(chunk.data_base64).map_err(|_|inconsistent())?;
        bytes.try_reserve(data.len()).map_err(|_|Failure::new("response_limit",false))?;
        bytes.extend(data);
        if chunk.eof{break;}
    }
    serde_json::from_slice(&bytes).map_err(|_|inconsistent())
}

// The same read as state_interaction_calls. The original detailed /inspect
// selectors retain access to dispatch evidence and the live cursor.
fn recorded(mode:&str,mut words:std::iter::Peekable<std::str::SplitWhitespace<'_>>)
    ->Result<state::CallQuery,Failure>{
    let mut q=state::CallQuery{view:match mode {
        "changes"=>state::CallView::Changes, "coverage"=>state::CallView::Coverage,
        "arguments"=>state::CallView::Arguments, "result"=>state::CallView::Result,
        _=>state::CallView::Summary
    },..Default::default()};
    let usage=||invalid("Use from N, through N, prefix N, tool NAME, then contains TEXT or path PATH");
    while let Some(key)=words.next(){
        match key {
            "from"=>q.from=Some(words.next().and_then(|v|v.parse().ok()).ok_or_else(usage)?),
            "through"=>q.through=Some(words.next().and_then(|v|v.parse().ok()).ok_or_else(usage)?),
            "prefix"=>q.through_items=Some(words.next().and_then(|v|v.parse().ok()).ok_or_else(usage)?),
            "tool"=>q.tool=Some(words.next().ok_or_else(usage)?.into()),
            "contains"|"path"=>{
                let text=words.collect::<Vec<_>>().join(" ");
                if key=="contains"{q.contains=Some(text);}else{q.path=Some(text);}
                break;
            }
            _=>return Err(usage()),
        }
    }
    q.validate().map_err(|_|usage())?;
    Ok(q)
}

pub async fn read(recording:Option<RecordingSelection>,scope:&str,active:Option<TraceId>,live:Value,query:&str)->Result<Value,Failure>{
    let mut words=query.split_whitespace().peekable();
    // An explicit ordinal selects a recorded interaction even with a newer Run active.
    let ordinal=if words.peek()==Some(&"run"){
        words.next();Some(words.next().and_then(|s|s.parse::<i64>().ok()).filter(|n|*n>0)
            .ok_or_else(||invalid("Use run N with a positive Goal history ordinal"))?)
    }else{None};
    let mode=words.next().unwrap_or("general");
    let general=mode=="general";
    let runs=mode=="runs";
    let selection=if matches!(mode,"calls"|"arguments"|"result"|"changes"|"coverage"){
        Some(recorded(mode,words.clone())?)
    }else{None};
    let mut result_mode=false;
    let selector=if mode=="tool"{
        if matches!(words.peek(),Some(&"call")|Some(&"result")){result_mode=words.next()==Some("result");}
        words.next().unwrap_or("-3")
    }else{mode};
    if selection.is_none() && words.next().is_some(){return Err(invalid("Unexpected /inspect arguments"));}
    let live=if ordinal.is_some(){Value::Null}else{live};
    let Some(source)=recording else{
        return Ok(json!({"notice":"Run recording is disabled for this runtime.","live":live}));
    };
    let endpoint=Commands::configured(source.state_endpoint,"mrc-state");
    let config=json!({"database_path":source.database_path,"busy_timeout_ms":source.busy_timeout_ms});
    let index:state::HistoryIndexResult=serde_json::from_value(state_call(&endpoint,&config,state::Operation::HistoryIndex{
        actor:None,scope_id:scope.into(),after_ordinal:0,through_ordinal:None,offset:None}).await?).map_err(|_|inconsistent())?;
    if index.scope_id!=scope{return Err(inconsistent());}
    if runs {
        let history=checked(&endpoint,&config,state::Operation::HistoryList{actor:None,scope_id:scope.into(),
            after_ordinal:(index.through_ordinal-100).max(0),through_ordinal:Some(index.through_ordinal),limit:100}).await?;
        let rows:state::HistoryListResult=serde_json::from_value(history).map_err(|_|inconsistent())?;
        return Ok(json!({"recorded_interactions":index.count,"recent":rows.entries.iter().map(|r|json!({
            "ordinal":r.ordinal,"trace_id":r.trace_id,"lifecycle":r.lifecycle,"outcome":r.outcome})).collect::<Vec<_>>()}));
    }
    let record=if let Some(trace)=active.filter(|_|ordinal.is_none()){
        let v=checked(&endpoint,&config,state::Operation::TraceList{trace_id:trace,after_id:None,limit:100}).await?;
        let page:state::Page<state::InteractionSummary>=serde_json::from_value(v).map_err(|_|inconsistent())?;
        let mut matches=page.entries.into_iter().filter(|r|r.scope_id.as_deref()==Some(scope));
        let found=matches.next();
        if matches.next().is_some() || page.next_after_id.is_some(){return Err(invalid("Multiple records for this trace. Select run N."));}
        found
    }else{
        let n=ordinal.unwrap_or(index.through_ordinal);
        if n<1 || n>index.through_ordinal {None}else{
            let v=checked(&endpoint,&config,state::Operation::HistoryList{actor:None,scope_id:scope.into(),after_ordinal:n-1,
                through_ordinal:Some(n),limit:1}).await?;
            serde_json::from_value::<state::HistoryListResult>(v).map_err(|_|inconsistent())?.entries.pop()
        }
    };
    let Some(record)=record else{return Ok(json!({"recorded_interactions":index.count,"notice":"No matching recorded run.","live":live}));};
    if let Some(mut query)=selection {
        query.interaction_id=Some(record.id.clone());
        query.scope_id=Some(scope.to_owned());
        let v=checked(&endpoint,&config,state::Operation::InteractionCalls{query}).await?;
        return Ok(json!({"call_page":v}));
    }
    if general {
        let settled=matches!(record.lifecycle,state::Lifecycle::Settled);
        let response=if settled{field(&endpoint,&config,&record,state::InteractionField::Response).await?}else{Value::Null};
        let summary=&response["summary"];
        return Ok(json!({"ordinal":record.ordinal,"trace_id":record.trace_id,"lifecycle":record.lifecycle,
            "recorded_interactions":index.count,"outcome":record.outcome,
            "turns":if settled{&summary["turns"]}else{&live["position"]["turn"]},
            "completed":summary["tool_calls_completed"],"dispatched":live["position"]["dispatched"],"live":live}));
    }
    // Prefer a single snapshot for ordinary interactions. Large runs use State's
    // version-guarded field reader, avoiding the full-product transfer limit.
    let (evidence,conversation)=if record.fields.iter().map(|f|f.total_bytes).sum::<u64>()<48*1024*1024 {
        let v=state_call(&endpoint,&config,state::Operation::InteractionGet{projection:state::HistoryProjection::Full,interaction_id:record.id.clone(),scope_id:Some(scope.into()),include_evidence:true}).await?;
        let r=state::interaction_result(v).map_err(|_|inconsistent())?.interaction;
        if r.id!=record.id || r.scope_id.as_deref()!=Some(scope){return Err(inconsistent());}
        (json!(r.evidence),r.conversation)
    }else{
        (field(&endpoint,&config,&record,state::InteractionField::Evidence).await?,
         field(&endpoint,&config,&record,state::InteractionField::Conversation).await?)
    };
    let mut calls=Vec::new();
    let mut receipts=HashMap::new();
    let mut turns=0;
    for e in evidence.as_array().into_iter().flatten(){
        let product=&e["data"]["product"]["result"];
        if e["source"]=="turn" {
            if let Some(batch)=product["turn"]["calls"].as_array(){turns+=1;calls.extend(batch.iter());}
        }else if e["source"]=="execute" {
            for r in product["batch"]["results"].as_array().into_iter().flatten(){
                if let Some(id)=r["id"].as_str(){receipts.insert(id,r);}
            }
        }
    }
    let mut results=HashMap::new();
    for entry in conversation.as_array().into_iter().flatten(){
        if entry["kind"]=="tool_result" && let Some(id)=entry["call_id"].as_str(){results.insert(id,&entry["result"]);}
    }
    let confirmed=calls.iter().rposition(|c|c["id"].as_str().is_some_and(|id|results.contains_key(id)||receipts.contains_key(id))).map_or(0,|i|i+1);
    let cursor=live["position"]["dispatched"].as_u64().unwrap_or(0) as usize;
    let previous=confirmed.max(cursor).min(calls.len());
    let mut view=json!({"ordinal":record.ordinal,"trace_id":record.trace_id,"lifecycle":record.lifecycle,
        "recorded_interactions":index.count,"turns":turns,"tool_calls":calls.len(),"tool_results":results.len(),"live":live});
    if selector.split(',').any(|s|s.trim()=="next") && matches!(record.lifecycle,state::Lifecycle::Settled){
        return Err(invalid("This run has ended. There is no next dispatch."));
    }
    if selector.split(',').any(|s|s.trim()=="next") && live["position"]["dispatched"].as_u64().is_none(){
        return Err(invalid("The live dispatch position is unavailable. Use an explicit tool number."));
    }
    let mut rows=Vec::new();
    for n in select(selector,calls.len(),previous)?{
        let call=calls[n-1];
        let id=call["id"].as_str().ok_or_else(inconsistent)?;
        let receipt=receipts.get(id);
        let value=results.get(id).copied().or_else(||receipt.map(|r|&r["delivery"]).filter(|v|!v.is_null()));
        let status=receipt.and_then(|r|r["status"].as_str()).unwrap_or(if value.is_some(){"completed"}
            else if n==cursor && live["position"]["phase"]=="executing"{"in progress"}
            else if matches!(record.lifecycle,state::Lifecycle::Settled) || live["position"].is_null(){"no recorded result"}else{"pending"});
        let mut row=json!({"number":n,"status":status});
        if result_mode {
            row["result"]=value.cloned().or_else(||receipt.map(|r|(*r).clone())).unwrap_or(Value::Null);
        }else{
            row["call"]=call.clone();
            row["result_preview"]=json!(value.map(preview));
        }
        rows.push(row);
    }
    view["tools"]=json!(rows);
    Ok(view)
}

pub fn render(view:&Value)->String{
    use std::fmt::Write;
    let mut text=String::new();
    if let Some(rows)=view["commands"].as_array(){
        if rows.is_empty(){text.push_str("No shell commands for this Goal.\n");}
        for c in rows {
            let _=writeln!(text,"{}  [{}]  {}\n  {}",c["name"].as_str().unwrap_or(""),
                c["key"].as_str().unwrap_or("unbound"),c["purpose"].as_str().unwrap_or(""),preview(&c["command"]));
        }
    }else if view.get("workdir").is_some(){
        let output=&view["result"]["output"];
        let _=writeln!(text,"{} · {} · exit {}",view["name"].as_str().unwrap_or(""),
            view["workdir"].as_str().unwrap_or(""),output["exit_code"]);
        for stream in ["stdout","stderr"]{
            let excerpt=&output[stream]["excerpt"];
            if let Some(data)=excerpt["data"].as_str().filter(|s|!s.is_empty()){
                let _=writeln!(text,"{stream} ({})\n{data}",excerpt["encoding"].as_str().unwrap_or("text"));
            }
            if excerpt["truncated"]==true{text.push_str("[excerpt truncated]\n");}
        }
        if !view["failure"].is_null() || output["exit_code"].is_null(){let _=writeln!(text,"{}",view);}
    }else if let Some(page)=view.get("call_page"){
        let _=writeln!(text,"Interaction {} · {} · {} proposals",page["ordinal"],page["view"].as_str().unwrap_or("calls"),page["proposals"]);
        if page["view"]=="changes"{text.push_str("Changes reported by tools. Other writers can be absent.\n");}
        if page["incomplete"]==true{text.push_str("Recording or selection incomplete.\n");}
        if let Some(rows)=page["entries"].as_array(){
            if rows.is_empty(){text.push_str("No matching receipts.\n");}
            for row in rows {
                let _=writeln!(text,"#{} · Turn {} · {} · {} · {}",row["number"],row["turn"],
                    row["name"].as_str().unwrap_or("?"),row["delivery"].as_str().unwrap_or("?"),row["detail"]);
            }
        }
        if let Some(ranges)=page["direct_reads_this_page"].as_array(){
            for span in ranges{let _=writeln!(text,"Read lines · {span}");}
        }
        if let Some(next)=page["next_from"].as_u64(){
            let _=writeln!(text,"More · repeat the selection with from {next} prefix {}",page["through_items"]);
        }
    }else if let Some(rows)=view["tools"].as_array(){
        if rows.is_empty(){text.push_str("No tool calls in this selection.\n");}
        for row in rows {
            let _=writeln!(text,"Tool {} · {}",row["number"],row["status"].as_str().unwrap_or("unknown"));
            if let Some(call)=row.get("call"){
                let _=writeln!(text,"{} {}",call["name"].as_str().unwrap_or(""),serde_json::to_string_pretty(&call["arguments"]).unwrap());
                let _=writeln!(text,"Tool result: {}",row["result_preview"].as_str().unwrap_or("No result recorded yet."));
            }else if row["result"].is_null(){text.push_str("No result recorded.\n");}
            else{let _=writeln!(text,"{}",serde_json::to_string_pretty(&row["result"]).unwrap());}
        }
    }else if view.get("ordinal").is_some(){
        let _=writeln!(text,"Run {} · {} · {} interactions recorded for this Goal",
            view["ordinal"],view["lifecycle"].as_str().unwrap_or("unknown"),view["recorded_interactions"]);
        if let Some(n)=view["turns"].as_u64(){let _=writeln!(text,"Model turns: {n}");}
        for (field,label) in [("completed","Tool calls completed"),("dispatched","Tool calls dispatched")]{
            if let Some(n)=view[field].as_u64(){let _=writeln!(text,"{label}: {n}");}
        }
        if !view["live"].is_null(){let _=writeln!(text,"Live {}",view["live"]);}
        if let Some(id)=view["trace_id"].as_str(){let _=writeln!(text,"Trace {id}");}
    }else{
        let _=writeln!(text,"{}",serde_json::to_string_pretty(view).unwrap());
    }
    crate::input::safe(&text)
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test] fn recorded_views_keep_positions_and_filter_literal_text(){
        let q=recorded("calls","from 87 through 95 prefix 140 tool exec contains cargo check".split_whitespace().peekable()).unwrap();
        assert_eq!((q.from,q.through,q.through_items),(Some(87),Some(95),Some(140)));
        assert_eq!(q.contains.as_deref(),Some("cargo check"));
        assert!(recorded("calls","from 10 through 4".split_whitespace().peekable()).is_err());
        assert!(recorded("calls","path /tmp".split_whitespace().peekable()).is_err());
        let shown=render(&json!({"call_page":{"ordinal":7,"view":"changes","proposals":27,
            "entries":[{"number":24,"name":"edit","turn":14,"delivery":"recorded","detail":{}}],
            "through_items":63,"next_from":25}}));
        assert!(shown.contains("#24 · Turn 14") && shown.contains("from 25 prefix 63"));
    }
    #[test] fn selectors_are_one_based_and_keep_explicit_order(){
        assert_eq!(select("11-14,12,2",14,3).unwrap(),[11,12,13,14,2]);
        assert_eq!(select("-3",5,4).unwrap(),[2,3,4]);
        assert_eq!(select("+3",2,0).unwrap(),[1,2]);
        assert_eq!(select("previous,next",4,2).unwrap(),[2,3]);
        assert!(select("next",3,3).is_err());
        assert!(select("0",3,0).is_err());
    }
}
