//! Run owns family admission; Setup uses this same rule before live execution.
use super::ToolAccess;
use crate::tools::Description;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug)]
pub struct ToolTargetMismatch {
    pub code: &'static str,
    pub target: String,
    pub access: ToolAccess,
    pub advertised_targets: BTreeSet<String>,
}
impl ToolTargetMismatch {
    pub fn message(&self) -> String {
        match self.access {
            ToolAccess::Required => format!("Required tool family {:?} is not advertised by the selected catalogue; check the route and tool-profile selection", self.target),
            ToolAccess::ToolLess => format!("Tool-less target {:?} is advertised by the selected catalogue; check the explicit access declaration", self.target),
        }
    }
    pub fn facts(&self) -> serde_json::Value {
        serde_json::json!({"target":self.target,"access":self.access,"advertised_targets":self.advertised_targets})
    }
}

/// Direct tools have no family. Never infer one from a binary or tool name.
pub fn check_tool_targets<'a>(
    targets: &BTreeMap<String, ToolAccess>,
    descriptions: impl IntoIterator<Item = &'a Description>,
) -> Result<(), ToolTargetMismatch> {
    let advertised_targets: BTreeSet<String> = descriptions.into_iter()
        .filter_map(|description| description.runtime_target.clone()).collect();
    for (target, access) in targets {
        let code = match (access, advertised_targets.contains(target)) {
            (ToolAccess::Required, false) => "tool_family_missing",
            (ToolAccess::ToolLess, true) => "tool_access_conflict",
            _ => continue,
        };
        return Err(ToolTargetMismatch { code, target:target.clone(), access:*access, advertised_targets });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn description(name:&str,target:Option<&str>)->Description {
        serde_json::from_value(serde_json::json!({"version":1,"name":name,"description":"Fixture tool",
            "parameters":{"type":"object"},"runtime_target":target})).unwrap()
    }
    #[test]
    fn direct_tools_do_not_advertise_filename_families() {
        let direct=description("exec",None);
        let targets=BTreeMap::from([("exec".into(),ToolAccess::Required)]);
        let mismatch=check_tool_targets(&targets,[&direct]).unwrap_err();
        assert_eq!(mismatch.code,"tool_family_missing");
        assert_eq!(mismatch.facts()["target"],"exec");
        assert!(mismatch.message().contains("exec"));
        assert!(check_tool_targets(&BTreeMap::new(),[&direct]).is_ok());
    }
    #[test]
    fn required_and_deliberately_toolless_routes_keep_their_guards() {
        let routed=description("goal_get",Some("goal"));
        assert!(check_tool_targets(&BTreeMap::from([("goal".into(),ToolAccess::Required)]),[&routed]).is_ok());
        let mismatch=check_tool_targets(&BTreeMap::from([("goal".into(),ToolAccess::ToolLess)]),[&routed]).unwrap_err();
        assert_eq!(mismatch.code,"tool_access_conflict");
        assert_eq!(mismatch.target,"goal");
        assert!(check_tool_targets(&BTreeMap::from([("state".into(),ToolAccess::ToolLess)]),[&routed]).is_ok());
        let mismatch=check_tool_targets(&BTreeMap::from([("state".into(),ToolAccess::Required)]),std::iter::empty()).unwrap_err();
        assert_eq!(mismatch.target,"state");
    }
}
