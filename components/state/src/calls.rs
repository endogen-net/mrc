//! A read-only view over a single interaction. Never load the execution evidence
//! blob on this path. Call positions are assigned before any filtering.
use crate::error::{Error,Result};
use mrc_wire_session::state::{self,CallPage,CallQuery,CallView,Delivery,RecordedCall};
use mrc_discovery_protocol::TraceId;
use mrc_reporting::sqlite::{Connection,OptionalExtension};
use rusqlite::params;
use serde_json::{Value,json};
use std::collections::{HashMap,HashSet};

pub fn select(db:&Connection,trace:TraceId,q:CallQuery)->Result<Value>{
    // The Gate preserves the Run's trace. No "latest" lookup, even for an empty Goal.
    let id=if let Some(id)=&q.interaction_id {id.clone()} else {
        let mut stmt=db.prepare("SELECT id FROM scoped_interactions WHERE trace_id=?1
            AND (?2 IS NULL OR scope_id=?2) LIMIT 2")?;
        let ids=stmt.query_map(params![trace.to_string(),q.scope_id],|r|r.get::<_,String>(0))?
            .collect::<mrc_reporting::sqlite::Result<Vec<_>>>()?;
        match ids.as_slice(){
            [one]=>one.clone(),
            []=>return Err(Error::new("not_found","no recording for this trace")),
            _=>return Err(Error::new("conflict","multiple recordings for trace, select an interaction_id")),
        }
    };
    let (scope_id,ordinal,trace_id,raw):(Option<String>,Option<i64>,Option<String>,Option<String>)=
        db.query_row("SELECT scope_id,ordinal,trace_id,conversation_json FROM scoped_interactions
            WHERE id=?1 AND (?2 IS NULL OR scope_id=?2)",params![id,q.scope_id],
            |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))
        .optional()?.ok_or_else(||Error::new("not_found","no matching interaction"))?;
    let items:Option<Vec<Value>>=serde_json::from_str(raw.as_deref().unwrap_or("null"))
        .map_err(|_|Error::new("database_error","invalid recorded conversation"))?;
    let trace_id=trace_id.map(|t|serde_json::from_value(json!(t))).transpose()
        .map_err(|_|Error::new("database_error","invalid admission trace"))?;
    let mut page=CallPage{interaction_id:id,scope_id,ordinal,trace_id,through_items:0,view:q.view,
        proposals:0,incomplete:items.is_none(),entries:vec![],direct_reads_this_page:vec![],next_from:None};
    project(&items.unwrap_or_default(),&q,&mut page)?;
    page.matches(&q).map_err(|_|Error::new("database_error","invalid recorded call projection"))?;
    Ok(json!(page))
}

struct Proposal<'a>{
    turn:Option<usize>, id:&'a str, name:&'a str, arguments:&'a Value, native:bool,
}

fn contains(value:&Value,needle:&str)->bool {
    match value {
        Value::String(s)=>s.contains(needle),
        Value::Object(o)=>o.iter().any(|(k,v)|k.contains(needle)||contains(v,needle)),
        Value::Array(a)=>a.iter().any(|v|contains(v,needle)),
        _=>value.to_string().contains(needle),
    }
}

fn summary(name:&str,args:&Value,output:&Value)->Value {
    let mut view=json!({});
    // The requested operation remains useful even when its delivery is missing.
    if name=="git_apply" && let Some(mode @ ("check" | "apply"))=args["mode"].as_str(){
        view["mode"]=json!(mode);
    }
    for key in ["path","command","cwd","patch_path"]{
        if let Some(text)=args.get(key).and_then(Value::as_str){
            view[key]=json!(text.chars().take(180).collect::<String>());
            if text.chars().nth(180).is_some(){view["preview_truncated"]=json!(true);}
        }
    }
    for key in ["exit_code","signal","is_error","effects_uncertain","command_success","process_settled"] {
        if let Some(v)=output.get(key).filter(|v|v.is_boolean()||v.is_number()){view[key]=v.clone();}
    }
    if let Some(code)=output.pointer("/error/code").and_then(Value::as_str){view["error_code"]=json!(code);}
    view
}

fn result(delivery:&Value)->Value {
    let Some(reference)=delivery.get("reference").and_then(Value::as_object) else{return delivery.clone()};
    // Expose usable Artifact operands only. Local capture paths and index hints
    // are not retrieval instructions on a remote executor.
    let mut out=delivery.clone();
    let mut refs=json!({});
    for key in ["retrieve_response","retrieve_patch","retrieve_stdout","retrieve_stderr"] {
        if let Some(r)=reference.get(key).filter(|r|!r.is_null()){refs[key]=r.clone();}
    }
    for name in ["stdout","stderr"]{
        if let Some(r)=reference.get("streams").and_then(|v|v.get(name)).filter(|r|!r.is_null()){
            refs[format!("retrieve_{name}")]=r.clone();
        }
    }
    out["reference"]=refs;
    out
}

fn project(items:&[Value],q:&CallQuery,page:&mut CallPage)->Result<()> {
    page.through_items=q.through_items.unwrap_or(items.len());
    let prefix=items.get(..page.through_items).ok_or_else(||Error::new("conflict","requested prefix is unavailable"))?;
    let mut calls=Vec::new();
    let mut seen=HashSet::new();
    let mut duplicates=HashSet::new();
    let mut results=HashMap::new();
    let mut turn=0;
    for item in prefix {
        match item["kind"].as_str(){
            Some("continuation")=>{
                turn+=1;
                let Some(native)=state::recorded_call_items(&item["data"]) else {page.incomplete=true;continue};
                for x in native{
                    calls.push(Proposal{turn:Some(turn),id:x["call_id"].as_str().unwrap_or(""),
                        name:x["name"].as_str().unwrap_or(""),arguments:&x["arguments"],native:true});
                }
            }
            Some("tool_call")=>calls.push(Proposal{turn:None,id:item["call_id"].as_str().unwrap_or(""),
                name:item["name"].as_str().unwrap_or(""),arguments:&item["arguments"],native:false}),
            Some("tool_result")=>{
                let Some(id)=item["call_id"].as_str() else {page.incomplete=true;continue;};
                if results.insert(id,item).is_some(){duplicates.insert(id);}
            }
            Some("message"|"reasoning")=>(),
            _=>page.incomplete=true,
        }
    }
    for c in &calls {
        if c.id.is_empty() || c.name.is_empty() || !seen.insert(c.id){duplicates.insert(c.id);}
    }
    page.proposals=calls.len();
    page.incomplete|= !duplicates.is_empty() || results.keys().any(|id|!seen.contains(id));
    let mut files=mrc_file_review::Review::default();
    let mut bytes=0;
    for (i,c) in calls.into_iter().enumerate(){
        let n=i+1;
        if n>q.through.unwrap_or(usize::MAX){break;}
        let (delivery,row)=if duplicates.contains(c.id){(Delivery::Ambiguous,None)}
            else if let Some(row)=results.get(c.id){(Delivery::Recorded,Some(*row))}
            else{(Delivery::Missing,None)};
        // A live tool lookup must not include itself or remaining unexecuted proposals.
        if q.interaction_id.is_none() && row.is_none(){continue;}
        let received=row.map(|r|&r["result"]).unwrap_or(&Value::Null);
        let output=&received["output"];
        let change=if q.view==CallView::Changes && row.is_some() {
            files.changes(n,c.name,output,q.path.as_deref())
        }else{None};
        if n<q.from.unwrap_or(1) || q.tool.as_deref().is_some_and(|s|s!=c.name)
            || q.call_id.as_deref().is_some_and(|s|s!=c.id){continue;}
        let decoded=if c.native {c.arguments.as_str().and_then(|s|serde_json::from_str::<Value>(s).ok())}else{None};
        let args=decoded.as_ref().unwrap_or(c.arguments);
        if q.contains.as_deref().is_some_and(|s|!contains(args,s)){continue;}
        if matches!(q.view,CallView::Changes|CallView::Coverage) && row.is_none(){page.incomplete=true;continue;}
        let detail=match q.view {
            CallView::Summary=>Some(summary(c.name,args,output)),
            CallView::Arguments=>Some(args.clone()),
            CallView::Result=>row.map(|_|result(received)),
            CallView::Changes=>match change{Some(x)=>Some(x),None=>continue},
            CallView::Coverage=>match files.coverage(c.name,output,q.path.as_deref()){Some(x)=>Some(x),None=>continue},
        };
        let mut entry=RecordedCall{number:n,turn:c.turn,call_id:c.id.into(),name:c.name.into(),delivery,
            recorded_at_ms:row.and_then(|r|r["recorded_at_ms"].as_u64()),detail};
        // Bound transfer, not the underlying history. Existing versioned field
        // reads can still open a single oversized entry without truncating JSON.
        const PAGE_BYTES:usize=5*1024*1024;
        let size=serde_json::to_vec(&entry).expect("recorded call").len();
        if page.entries.len()>=q.page_size() || (bytes+size>PAGE_BYTES && !page.entries.is_empty()){
            page.next_from=Some(n);break;
        }
        if size>PAGE_BYTES{
            entry.detail=Some(json!({"detail_omitted":true,"bytes":size,"field":"conversation"}));
            page.incomplete=true;
        }
        bytes+=size;
        page.entries.push(entry);
    }
    if q.view==CallView::Coverage {
        page.direct_reads_this_page=mrc_file_review::spans(page.entries.iter()
            .filter(|e|e.name=="read").filter_map(|e|e.detail.as_ref()));
    }
    Ok(())
}
