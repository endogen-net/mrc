//! Submit's pure composition rules, also used by Setup's explicit checks.
use super::ToolDefinition;
use crate::validation::Validate;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug)]
pub struct ToolCompositionFailure {
    pub code: &'static str,
    pub details: Option<serde_json::Value>,
}
#[derive(Default)]
pub struct ToolComposition {
    pub definition: ToolDefinition,
    executables: BTreeSet<String>,
    configuration_owners: BTreeMap<String, String>,
}
impl ToolComposition {
    /// Inputs are validated materialized profile definitions. A failed composition
    /// is discarded, never used to prepare a partial tool selection.
    pub fn add(&mut self, name:&str, definition:ToolDefinition)->Result<(),ToolCompositionFailure> {
        if let Some(reader)=definition.history_reader {
            if self.definition.history_reader.is_some(){
                return Err(ToolCompositionFailure {code:"input_invalid",details:Some(serde_json::json!({"reason":"history_reader_conflict","field":"history_reader"}))});
            }
            self.definition.history_reader=Some(reader);
        }
        for path in definition.tool_binaries {
            // Exact executor spelling; never canonicalize on the Setup host.
            let key=path.to_str().expect("validated executable").to_owned();
            if self.executables.insert(key){self.definition.tool_binaries.push(path);}
        }
        for (path,config) in definition.tool_config {
            if let Some(existing)=self.definition.tool_config.get(&path) {
                if existing!=&config {
                    return Err(ToolCompositionFailure {code:"conflict",details:Some(serde_json::json!({"reason":"tool_configuration_conflict","profiles":[self.configuration_owners[&path],name],"tool":path.chars().take(1024).collect::<String>(),"tool_truncated":path.chars().count()>1024}))});
                }
            }else{
                self.configuration_owners.insert(path.clone(),name.into());
                self.definition.tool_config.insert(path,config);
            }
        }
        self.definition.validate().map_err(|_|ToolCompositionFailure{code:"input_limit",details:None})
    }
}
