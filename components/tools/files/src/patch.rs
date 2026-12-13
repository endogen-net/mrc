//! Strict mrc-text-patch/1 parsing and planning; no fuzzy context matching.
use crate::{error::{check, Error, Result}, filesystem::{Action, Filesystem, path_text}};
use mrc_wire_files::tool_files::*;
use protocol::message::ErrorCode as Code;
use std::collections::{HashMap, HashSet};

fn invalid(reason: &'static str) -> Error {
    let mut error=Error::new(Code::InvalidPatch);
    error.facts.insert("patch_reason".into(),reason.into());error
}
fn located(mut error:Error,line:usize,path:Option<&str>,hunk:Option<usize>)->Error {
    error.facts.insert("patch_line".into(),line.into());
    if let Some(path)=path {error.facts.insert("path".into(),path.into());}
    if let Some(hunk)=hunk {error.facts.insert("hunk".into(),hunk.into());}
    error
}
#[derive(Debug)]
pub struct Hunk { anchor: Option<String>, eof: bool, entries: Vec<(char,String)>, patch_line:usize }
#[derive(Debug)]
pub enum Change {
    Add {path:FilePath, text:String},
    Delete {path:FilePath},
    Update {path:FilePath, destination:Option<FilePath>, hunks:Vec<Hunk>},
}
impl Change {
    fn path(&self) -> &FilePath {match self {Self::Add{path,..}|Self::Delete{path}|Self::Update{path,..}=>path}}
}
fn header(s: &str) -> bool {
    ["*** Add File: ","*** Delete File: ","*** Update File: "].iter().any(|p|s.starts_with(p))
}
fn path(s: &str,line:usize) -> Result<FilePath> {
    FilePath::try_from(s.to_owned()).map_err(|_|located(invalid("Invalid target path"),line,None,None))
}
pub fn parse(input: &str) -> Result<Vec<Change>> {
    if input.contains('\r') {return Err(invalid("Patch syntax requires LF line endings"));}
    if !input.starts_with("*** Begin Patch\n") {return Err(located(invalid("Expected *** Begin Patch on the first line"),1,None,None));}
    if !input.ends_with("\n*** End Patch") {return Err(invalid("Expected *** End Patch on the final line, with no trailing newline"));}
    let lines:Vec<_>=input.split('\n').collect();
    let lines=&lines[1..lines.len()-1];
    let mut i=0;
    let mut total_hunks=0;
    let mut changes=Vec::new();
    while i<lines.len() {
        if changes.len()==MAX_PATCH_FILES {return Err(Error::new(Code::Limit));}
        let marker_line=i+2;
        let marker=lines[i]; i+=1;
        if let Some(p)=marker.strip_prefix("*** Add File: ") {
            let target=path(p,marker_line)?;
            let mut text=String::new();
            while i<lines.len() && !header(lines[i]) {
                text.push_str(lines[i].strip_prefix('+').ok_or_else(||located(invalid("Added-file lines must start with +"),i+2,Some(p),None))?);
                text.push('\n');i+=1;
            }
            if text.is_empty() {return Err(located(invalid("Added file has no + lines"),marker_line,Some(p),None));}
            changes.push(Change::Add{path:target,text});
        } else if let Some(p)=marker.strip_prefix("*** Delete File: ") {
            changes.push(Change::Delete{path:path(p,marker_line)?});
        } else if let Some(p)=marker.strip_prefix("*** Update File: ") {
            let target=path(p,marker_line)?;
            let destination=if i<lines.len() && lines[i].starts_with("*** Move to: ") {
                let p=path(&lines[i][13..],i+2)?;i+=1;Some(p)
            } else {None};
            let mut hunks=Vec::new();
            while i<lines.len() && !header(lines[i]) {
                let patch_line=i+2;let hunk=hunks.len()+1;
                let anchor=if lines[i]=="@@" {None} else {
                    let s=lines[i].strip_prefix("@@ ").filter(|s|!s.is_empty()).ok_or_else(||located(invalid("Expected @@ or @@ followed by an exact anchor"),patch_line,Some(p),Some(hunk)))?;
                    Some(s.to_owned())
                };
                i+=1;
                let mut entries=Vec::new();let mut eof=false;
                while i<lines.len() && !header(lines[i]) && !lines[i].starts_with("@@") {
                    if lines[i]=="*** End of File" {eof=true;i+=1;break;}
                    let prefix=lines[i].chars().next().filter(|c|matches!(c,' '|'-'|'+'))
                        .ok_or_else(||located(invalid("Hunk lines must start with a space, - or +"),i+2,Some(p),Some(hunk)))?;
                    entries.push((prefix,lines[i][1..].to_owned()));i+=1;
                }
                if !entries.iter().any(|(p,_)|*p!=' ') {return Err(located(invalid("Hunk must add or remove at least one line"),patch_line,Some(p),Some(hunk)));}
                total_hunks+=1;
                if total_hunks>MAX_HUNKS {return Err(Error::new(Code::Limit));}
                hunks.push(Hunk{anchor,eof,entries,patch_line});
            }
            if hunks.is_empty() {return Err(located(invalid("Updated file has no hunks"),marker_line,Some(p),None));}
            changes.push(Change::Update{path:target,destination,hunks});
        } else {return Err(located(invalid("Expected an Add File, Update File or Delete File directive"),marker_line,None,None));}
    }
    if changes.is_empty() {return Err(invalid("Patch contains no file changes"));}
    Ok(changes)
}
fn unique(mut indices: impl Iterator<Item=usize>,anchor:bool) -> Result<usize> {
    let first=indices.next().ok_or_else(||invalid(if anchor {"Exact anchor was not found after the previous hunk"}else{"Exact hunk was not found after the previous hunk"}))?;
    if indices.next().is_some() {return Err(invalid(if anchor {"Exact anchor matches multiple locations"}else{"Exact hunk matches multiple locations"}));}
    Ok(first)
}
pub fn update(original: &str, hunks: &[Hunk], stop: &dyn Fn()->bool) -> Result<String> {
    let bom=original.starts_with('\u{feff}');
    let body=original.strip_prefix('\u{feff}').unwrap_or(original);
    let crlf=body.contains("\r\n");
    let bytes=body.as_bytes();
    if bytes.iter().enumerate().any(|(i,b)|(*b==b'\r' && bytes.get(i+1)!=Some(&b'\n'))
        || (*b==b'\n' && crlf && (i==0||bytes[i-1]!=b'\r'))) {return Err(invalid("Target has mixed or unsupported line endings"));}
    let eol=if crlf {"\r\n"} else {"\n"};
    let final_newline=body.ends_with(eol);
    let without_final=body.strip_suffix(eol).unwrap_or(body);
    // A single newline contains one empty line; an empty file contains no lines.
    let lines:Vec<&str>=if body.is_empty() {Vec::new()} else {without_final.split(eol).collect()};
    let mut cursor=0;
    let mut output:Vec<&str>=Vec::new();
    for (index,h) in hunks.iter().enumerate() {
        check(stop)?;
        let old:Vec<_>=h.entries.iter().filter(|(p,_)|*p!='+').map(|(_,s)|s.as_str()).collect();
        let locate=||->Result<usize>{
            let start=if old.is_empty() {
                if h.eof {lines.len()} else if let Some(anchor)=&h.anchor {
                    unique((cursor..lines.len()).filter(|i|lines[*i]==anchor),true)?+1
                } else {return Err(invalid("Insertion-only hunk requires an exact anchor or *** End of File"));}
            } else {
                let region=if let Some(anchor)=&h.anchor {unique((cursor..lines.len()).filter(|i|lines[*i]==anchor),true)?+1} else {cursor};
                if old.len()>lines.len() {return Err(invalid("Exact hunk was not found after the previous hunk"));}
                unique((region..=lines.len()-old.len()).filter(|i|lines[*i..*i+old.len()]==old),false)?
            };
            let end=start+old.len();
            if start<cursor {return Err(invalid("Hunk overlaps a previous hunk"));}
            if h.eof && end!=lines.len() {return Err(invalid("*** End of File hunk does not end at the target's end"));}
            Ok(start)
        };
        let start=locate().map_err(|e|located(e,h.patch_line,None,Some(index+1)))?;
        let end=start+old.len();
        output.extend_from_slice(&lines[cursor..start]);
        output.extend(h.entries.iter().filter(|(p,_)|*p!='-').map(|(_,s)|s.as_str()));
        cursor=end;
    }
    output.extend_from_slice(&lines[cursor..]);
    let size=output.iter().map(|s|s.len()).sum::<usize>()
        + output.len().saturating_sub(1)*eol.len() + if final_newline && !output.is_empty(){eol.len()}else{0} + if bom{3}else{0};
    if size>MAX_FILE {return Err(Error::new(Code::Limit));}
    let mut next=String::with_capacity(size);
    if bom {next.push('\u{feff}');}
    next.push_str(&output.join(eol));
    if final_newline && !output.is_empty() {next.push_str(eol);}
    Ok(next)
}
pub fn apply(fs: &Filesystem<'_>, input: PatchInput) -> Result<MutationResult> {
    let changes=parse(&input.input)?;
    let mut expected:HashMap<_,_>=input.expected.into_iter().map(|e|(e.path.0,e.sha256)).collect();
    let mut reserved=HashSet::new();
    let mut moves=Vec::new();
    let mut actions=Vec::new();
    let mut unchanged=Vec::new();
    let mut bytes=0;
    for change in changes {
        check(fs.stop)?;
        let p=fs.mutation_path(change.path())?;
        let target=change.path().0.clone();
        let reject=|reason|{let mut e=invalid(reason);e.facts.insert("path".into(),target.clone().into());e};
        if !reserved.insert(p.clone()) {return Err(reject("Target is used more than once in this patch"));}
        let expected=expected.remove(&change.path().0);
        match change {
            Change::Add{text,..}=>{
                if expected.is_some() {return Err(reject("Added file must not have an expected hash"));}
                fs.absent(&p)?;bytes+=text.len();
                actions.push(Action{path:p,before:None,next:Some(text)});
            },
            Change::Delete{..}=>{
                let expected=expected.ok_or_else(||reject("Deleting a file requires its expected SHA-256 hash"))?;
                let before=fs.capture(&p,true,MAX_FILE)?;
                fs.expected(&before,Some(&expected))?;bytes+=before.text.len();
                actions.push(Action{path:p,before:Some(before),next:None});
            },
            Change::Update{destination,hunks,path}=>{
                let before=fs.capture(&p,true,MAX_FILE)?;
                fs.expected(&before,expected.as_ref())?;
                let next=update(&before.text,&hunks,fs.stop).map_err(|mut e|{e.facts.insert("path".into(),path.0.into());e})?;
                bytes+=before.text.len()+next.len();
                if let Some(destination)=destination {
                    let dest=fs.mutation_path(&destination)?;
                    if !reserved.insert(dest.clone()) {let mut e=invalid("Move destination is used more than once in this patch");e.facts.insert("path".into(),destination.0.into());return Err(e);}
                    fs.absent(&dest)?;
                    moves.push(FileMove{from:path_text(&p)?,to:path_text(&dest)?});
                    actions.push(Action{path:dest,before:None,next:Some(next)});
                    actions.push(Action{path:p,before:Some(before),next:None});
                } else if before.text==next {unchanged.push(path_text(&p)?);}
                else {actions.push(Action{path:p,before:Some(before),next:Some(next)});}
            },
        }
        if bytes>MAX_COMBINED {return Err(Error::new(Code::Limit));}
    }
    if !expected.is_empty() {return Err(invalid("Expected hashes include paths not used by this patch"));}
    let mut result=fs.commit(actions);
    let receipt=match &mut result {Ok(r)=>r,Err(e)=>&mut e.effects};
    receipt.unchanged=unchanged;
    receipt.moves=moves.into_iter().filter(|m| {
        [&m.from,&m.to].iter().all(|p|receipt.applied.iter().any(|e|&e.path==*p))
    }).collect();
    result
}
