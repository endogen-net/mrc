//! References used by human clients of an installation.
use super::invocation::{Endpoint,endpoint};
use crate::validation::{Invalid,Validate};
use serde::{Deserialize,Serialize};
use std::{collections::BTreeMap};

#[derive(Clone,Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub component:String,
    pub endpoint:Endpoint,
    pub config:serde_json::Value,
}
#[derive(Clone,Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Installation {
    pub version:u8,
    #[serde(default)] pub bindings:BTreeMap<String,Binding>,
}
impl Validate for Installation {
    fn validate(&self)->Result<(),Invalid>{
        if self.version!=2{return Err(Invalid("legacy installation binding; explicitly migrate owner resources to environment configuration (version 2)"));}
        for (owner,binding) in &self.bindings {
            if !crate::commands::identifier(owner) || binding.component.is_empty() || !binding.config.is_object(){
                return Err(Invalid("invalid component binding"));
            }
            if matches!(owner.as_str(),"goal"|"host"|"broker"|"submit"|"state"|"queue"|"cli"|"auth"|"setup"){
                return Err(Invalid("owner already bound by managed client"));
            }
            endpoint(&binding.endpoint)?;
        }
        Ok(())
    }
}
