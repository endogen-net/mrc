//! Structural contract for read-only access to one recorded conversation prefix.
use super::{identifier,Result};
use crate::validation::Invalid;
use schemars::JsonSchema;
use serde::{Deserialize,Serialize};
use serde_json::Value;

#[derive(Clone,Copy,Debug,Default,PartialEq,Eq,Serialize,Deserialize,JsonSchema)]
#[serde(rename_all="snake_case")]
pub enum CallView { #[default] Summary, Arguments, Result, Changes, Coverage }

#[derive(Default,Serialize,Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CallQuery {
    pub interaction_id:Option<String>,
    pub scope_id:Option<String>,
    #[serde(default)] pub view:CallView,
    #[schemars(range(min=1))] pub from:Option<usize>,
    #[schemars(range(min=1))] pub through:Option<usize>,
    pub call_id:Option<String>,
    pub tool:Option<String>,
    pub contains:Option<String>,
    pub path:Option<String>,
    pub through_items:Option<usize>,
    #[schemars(range(min=1,max=100))] pub limit:Option<usize>,
}
impl CallQuery {
    pub fn validate(&self)->Result<()> {
        for s in [&self.interaction_id,&self.scope_id,&self.tool].into_iter().flatten(){identifier(s)?;}
        if self.from==Some(0) || self.through.unwrap_or(usize::MAX)<self.from.unwrap_or(1)
            || !(1..=100).contains(&self.page_size())
            || self.path.is_some() && !matches!(self.view,CallView::Changes|CallView::Coverage)
            || [&self.path,&self.contains,&self.call_id].into_iter().flatten()
                .any(|v|v.is_empty() || v.len()>4096 || v.contains('\0')) {
            return Err(Invalid("invalid call range or filter"));
        }
        Ok(())
    }
    pub fn page_size(&self)->usize { self.limit.unwrap_or(24) }
}

#[derive(Serialize,Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecordedCall {
    pub number:usize, pub turn:Option<usize>, pub call_id:String, pub name:String,
    pub delivery:Delivery,
    #[serde(skip_serializing_if="Option::is_none")] pub recorded_at_ms:Option<u64>,
    #[serde(skip_serializing_if="Option::is_none")] pub detail:Option<Value>,
}
#[derive(Clone,Copy,PartialEq,Eq,Serialize,Deserialize,JsonSchema)]
#[serde(rename_all="snake_case")]
pub enum Delivery { Recorded, Missing, Ambiguous }
#[derive(Serialize,Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CallPage {
    pub interaction_id:String, pub scope_id:Option<String>, pub ordinal:Option<i64>,
    pub trace_id:Option<crate::TraceId>, pub through_items:usize, pub view:CallView,
    pub proposals:usize, pub incomplete:bool, pub entries:Vec<RecordedCall>,
    #[serde(default,skip_serializing_if="Vec::is_empty")] pub direct_reads_this_page:Vec<Value>,
    pub next_from:Option<usize>,
}
impl CallPage {
    pub fn matches(&self,q:&CallQuery)->Result<()> {
        identifier(&self.interaction_id)?;
        if let Some(scope)=&self.scope_id {identifier(scope)?;}
        let invalid=Invalid("unmatched State call page");
        if q.interaction_id.as_ref().is_some_and(|s|s!=&self.interaction_id)
            || q.scope_id.as_ref().is_some_and(|s|Some(s)!=self.scope_id.as_ref())
            || q.through_items.is_some_and(|n|n!=self.through_items) || q.view!=self.view
            || self.entries.len()>q.page_size() || (q.view!=CallView::Coverage && !self.direct_reads_this_page.is_empty()) {
            return Err(invalid);
        }
        let mut last=q.from.unwrap_or(1).saturating_sub(1);
        let end=q.through.unwrap_or(self.proposals).min(self.proposals);
        for row in &self.entries {
            if row.number<=last || row.number>end || row.turn==Some(0)
                || q.tool.as_ref().is_some_and(|n|n!=&row.name)
                || q.call_id.as_ref().is_some_and(|id|id!=&row.call_id)
                || (q.interaction_id.is_none() && row.delivery!=Delivery::Recorded) {return Err(invalid);}
            last=row.number;
        }
        if self.next_from.is_some_and(|n|n<=last || n>end || self.entries.is_empty()){return Err(invalid);}
        Ok(())
    }
}
