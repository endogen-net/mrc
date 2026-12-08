//! Revisioned replacement views of one Mailbox-owned discovery set.
use super::*;
use crate::{TraceId,validation::{Invalid,Validate}};
use serde::{Serialize,Deserialize};

#[derive(Debug,Clone,PartialEq,Eq,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DiscoveryCursor {pub set_id:Reference,pub revision:u64}

#[derive(Debug,Clone,PartialEq,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DiscoveryMember {
 pub mailbox_id:Reference,pub instance_id:TraceId,pub component:String,pub closed:bool,pub description:Option<LiveDescription>,
}

#[derive(Debug,Clone,PartialEq,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DiscoverySnapshot {
 pub cursor:DiscoveryCursor,pub closed:bool,pub members:Vec<DiscoveryMember>,
}
impl DiscoverySnapshot {
 pub fn active(&self)->impl Iterator<Item=&DiscoveryMember>{
  self.members.iter().filter(|m|!self.closed&&!m.closed&&m.description.is_some())
 }
}
impl Validate for DiscoverySnapshot {
 fn validate(&self)->Result<(),Invalid>{
  if self.members.len()>MAX_DISCOVERY_MEMBERS{return Err(Invalid("discovery member bound"));}
  let mut ids=std::collections::BTreeSet::new();
  for member in &self.members {
   if member.mailbox_id.service_id!=self.cursor.set_id.service_id||member.mailbox_id==self.cursor.set_id||!ids.insert(member.mailbox_id)||!crate::commands::identifier(&member.component){return Err(Invalid("invalid discovery member"));}
   if let Some(d)=&member.description{d.validate()?;if d.component!=member.component{return Err(Invalid("discovery owner mismatch"));}}
  }
  if serde_json::to_vec(self).map_err(|_|Invalid("invalid discovery snapshot"))?.len()>MAX_DISCOVERY_BYTES{return Err(Invalid("discovery byte bound"));}
  Ok(())
 }
}
pub fn validate_discovery_query(set:Reference,after:Option<&DiscoveryCursor>,wait:u16)->Result<(),Invalid>{
 if wait>MAX_DISCOVERY_WAIT_MS||after.is_some_and(|c|c.set_id!=set){return Err(Invalid("invalid discovery observation"));}
 Ok(())
}
