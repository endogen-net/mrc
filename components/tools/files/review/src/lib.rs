//! Pure views of recorded file products. No filesystem, Git process or storage access.
use mrc_wire_files::{tool_code::CodeResult, tool_files::{MutationResult, ReadResult, TailResult}};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

fn mutation(name:&str, output:&Value)->Option<MutationResult> {
    if !matches!(name, "write"|"edit"|"apply_patch") {return None;}
    serde_json::from_value(output.get("effects").unwrap_or(output).clone()).ok()
}

/// Native file publications only. Git statistics have different semantics.
pub fn collect_paths(name:&str, output:&Value, paths:&mut BTreeSet<String>) {
    if let Some(result)=mutation(name,output) {
        paths.extend(result.applied.into_iter().map(|e|e.path));
    }
}

#[derive(Default)]
pub struct Review {
    // All keys are relative to one recording / executor. Never join Runs by pathname.
    last:BTreeMap<String,(usize,Option<String>,bool)>,
}
impl Review {
    /// Filtering selects calls. Keep an entire multi-file receipt together.
    pub fn changes(&mut self, number:usize, name:&str, output:&Value, path:Option<&str>)->Option<Value> {
        if name=="git_apply" {
            if output["mode"]!="apply" {return None;}
            let mut fact=json!({"git_reported":output["paths"],"root":output["root"],
                "exit_code":output["exit_code"],"patch_sha256":output["patch_sha256"],
                "effects_uncertain":output["effects_uncertain"]});
            if let Some(error)=output.get("error"){fact["error"]=error.clone();}
            let matched=path.is_none_or(|p| output["paths"].as_array().into_iter().flatten().any(|e|{
                e["path"]==p || e["path"].as_str().zip(output["root"].as_str()).is_some_and(|(file,root)|
                    std::path::Path::new(root).join(file)==std::path::Path::new(p))
            }));
            return matched.then_some(fact);
        }
        if !matches!(name,"apply_patch"|"edit"|"write"){return None;}
        let Some(m)=mutation(name,output) else {
            return path.is_none().then(||json!({"receipt_unavailable":true}));
        };
        let mut links=Vec::new();
        for e in &m.applied {
            use mrc_wire_files::tool_files::EffectKind;
            let deleted=matches!(e.operation,EffectKind::Deleted);
            if let Some((n,hash,was_deleted))=self.last.insert(e.path.clone(),(number,e.sha256.clone(),deleted)) {
                let relation=match (hash.as_ref(),e.previous_sha256.as_ref()) {
                    (Some(a),Some(b)) if a==b=>"matching_versions",
                    (Some(_),Some(_))=>"version_gap",
                    (None,None) if was_deleted && matches!(e.operation,EffectKind::Created)=>"created_after_delete",
                    _ if was_deleted || matches!(e.operation,EffectKind::Created)=>"version_gap",
                    _=>"unknown",
                };
                links.push(json!({"path":e.path,"previous_call":n,"relation":relation}));
            }
        }
        if path.is_some_and(|p|!m.applied.iter().chain(&m.unapplied).any(|e|e.path==p)
            && !m.unchanged.iter().any(|x|x==p)){return None;}
        let mut out=json!(m);
        if !links.is_empty(){out["links"]=json!(links);}
        if output["is_error"]==true {out["error_code"]=output["error"]["code"].clone();}
        Some(out)
    }

    pub fn coverage(&mut self, name:&str, out:&Value, path:Option<&str>)->Option<Value>{
        match name {
            "read"=>{
                let Ok(r)=serde_json::from_value::<ReadResult>(out.clone()) else {
                    return path.is_none().then(||json!({"range_unavailable":true}));
                };
                if path.is_some_and(|p|p!=r.path){return None;}
                Some(json!({"path":r.path,"sha256":r.sha256,"offset":r.offset,
                    "lines_returned":r.lines_returned,"total_lines":r.total_lines}))
            }
            "read_tail"=>{
                let t=serde_json::from_value::<TailResult>(out.clone()).ok()?;
                path.is_none_or(|p|p==t.path).then(||json!({"path":t.path,
                    "unversioned_bytes":[t.start_byte,t.end_byte],"leading_line_partial":t.leading_line_partial}))
            }
            "code_outline"|"code_find_declarations"|"code_read_item"=>{
                let result=serde_json::from_value::<CodeResult>(out.clone()).ok()?;
                let list:Vec<_>=result.files.iter().filter(|f|path.is_none_or(|p|p==f.path)).map(|f|{
                    let mut row=json!({"path":f.path,"sha256":f.sha256,"selection":f.selection,
                        "declarations":f.declarations.len(),"extraction_complete":f.extraction_complete,
                        "parse_has_error":f.parse_has_error});
                    if path.is_some() && !f.declarations.is_empty(){
                        row["declared_items"]=json!(f.declarations.iter().map(|d|json!({
                            "kind":d.kind,"name":d.name,"scope":d.scope,"range":d.range
                        })).collect::<Vec<_>>());
                    }
                    if f.source.is_some(){row["returned_source_range"]=json!(f.source_range);}
                    row
                }).collect();
                if path.is_some() && list.is_empty(){return None;}
                Some(json!({"files":list,"omissions":result.omissions,"result_complete":result.result_complete}))
            }
            "search_text" if out["scan"].is_object()=>{
                if path.is_some_and(|p|!out["roots"].as_array().into_iter().flatten().any(|v|v==p)
                    && !out["files"].as_array().into_iter().flatten().any(|v|v==p)
                    && !out["matches"].as_array().into_iter().flatten().any(|v|v["path"]==p)){return None;}
                Some(json!({"roots":out["roots"],"files_searched":out["files_searched"],"scan":out["scan"],
                    "matched_lines":out["matches"].as_array().map(Vec::len),"matched_files":out["files"].as_array().map(Vec::len)}))
            }
            _=>None,
        }
    }

}

/// Inclusive direct-read intervals for this page only. Signatures, search
/// matches and byte excerpts never silently complete a line.
pub fn spans<'a>(reads:impl Iterator<Item=&'a Value>)->Vec<Value>{
    let mut versions:BTreeMap<(&str,&str),Vec<(u64,u64)>>=BTreeMap::new();
    for r in reads {
        if let (Some(p),Some(hash),Some(first),Some(count),Some(total))=(r["path"].as_str(),r["sha256"].as_str(),
            r["offset"].as_u64(),r["lines_returned"].as_u64(),r["total_lines"].as_u64())
            && !hash.is_empty() && count>0 && first>0
            && let Some(last)=first.checked_add(count-1) && last<=total {
            versions.entry((p,hash)).or_default().push((first,last));
        }
    }
    versions.into_iter().map(|((path,sha256),mut spans)|{
        spans.sort_unstable();
        let mut merged:Vec<(u64,u64)>=Vec::new();
        for (start,end) in spans {
            if let Some(last)=merged.last_mut() && start<=last.1.saturating_add(1) {last.1=last.1.max(end);}
            else {merged.push((start,end));}
        }
        json!({"path":path,"sha256":sha256,"lines":merged})
    }).collect()
}
