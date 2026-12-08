//! Descriptive locations shared by organizers and context composition.
//! No filesystem lookup, execution routing, or organizational identity.
use serde::{Deserialize,Serialize};
use crate::validation::Invalid;
#[derive(Debug,Clone,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Location {
    pub path:String,
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub description:Option<String>,
    pub working_directory:bool,
}
impl Location {
    pub fn validate(&self)->Result<(),Invalid>{
        if self.path.len()>4096 || self.path.chars().any(char::is_control){return Err(Invalid("invalid location"));}
        if self.working_directory { crate::interfaces::invocation::absolute(&self.path)?; }
        if !self.path.starts_with('/') {
            let host=if let Some(uri)=self.path.strip_prefix("ssh://") {
                uri.split_once('/').ok_or(Invalid("SSH location requires a host and absolute path"))?.0
            }else{
                if self.path.contains("://"){return Err(Invalid("unsupported location scheme"));}
                self.path.split_once(":/").ok_or(Invalid("expected absolute local path or SSH location"))?.0
            };
            if host.is_empty() || host.starts_with('-') || host.chars().any(|c|c.is_whitespace()||matches!(c,'/'|'?'|'#')){return Err(Invalid("invalid SSH location"));}
        }
        if self.description.as_ref().is_some_and(|d|d.len()>4096){return Err(Invalid("location description exceeds bounds"));}
        Ok(())
    }
}
pub const MAX_LOCATIONS:usize=256;
pub fn validate_locations(entries:&[Location])->Result<(),Invalid>{
    if entries.len()>MAX_LOCATIONS || entries.iter().filter(|p|p.working_directory).count()>1{return Err(Invalid("invalid locations"));}
    let mut paths=std::collections::HashSet::new();
    for entry in entries{entry.validate()?;if !paths.insert(&entry.path){return Err(Invalid("duplicate location"));}}
    Ok(())
}
