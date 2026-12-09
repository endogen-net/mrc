//! Resolve an opted-in tool's return address on the host that executes it.
use mrc_wire_session::{cli::{TerminalAttachment, TerminalEndpoint}, run::SubmissionPath, submit::ToolDefinition};
use protocol::interfaces::ssh::Connection;
use serde_json::{Value,json};

fn reachable<'a>(
    attachment: &'a TerminalAttachment,
    run: Option<&Connection>,
    execute: Option<&Connection>,
) -> Option<(&'a TerminalEndpoint, &'static str)> {
    match (run, execute) {
        (None, None) => Some((&attachment.local, "local")),
        (Some(hop), None) | (None, Some(hop)) => {
            let (route, endpoint) = attachment.remote.as_ref()?;
            (route == hop).then_some((endpoint, "remote_executor"))
        }
        // Two SSH invocations resolve their aliases on different machines.
        (Some(_), Some(_)) => None,
    }
}

pub fn bind(
    tools: &mut ToolDefinition,
    attachment: Option<&TerminalAttachment>,
    origin: &SubmissionPath,
    run: Option<&Connection>,
    execute: Option<&Connection>,
) {
    for value in tools.tool_config.values_mut() {
        let Some(fields) = value.as_object_mut() else { continue };
        if fields.get("operator_terminal") != Some(&Value::Bool(true)) { continue; }
        for key in ["terminal_endpoint", "terminal_default_target", "terminal_route_unavailable"] {
            fields.remove(key);
        }
        let Some(attachment) = attachment else { continue };
        if !matches!(origin, SubmissionPath::Direct) { continue; }
        match reachable(attachment, run, execute) {
            Some((endpoint, target)) => {
                fields.insert("terminal_endpoint".into(), json!(endpoint));
                fields.insert("terminal_default_target".into(), json!(target));
            }
            None => { fields.insert("terminal_route_unavailable".into(), Value::Bool(true)); }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reaches_only_the_originating_client_on_the_selected_execution_host() {
        let hop=Connection{ssh_binary:"/bin/ssh".into(),config_file:"/config".into(),destination:"build".into()};
        let id="00000000-0000-4000-8000-000000000001";
        let endpoint:TerminalEndpoint=serde_json::from_value(json!({"instance_id":id,
            "mailbox_id":{"service_id":id,"allocation":1},"socket_path":"/local"})).unwrap();
        let remote=TerminalEndpoint{socket_path:"/remote".into(),..endpoint.clone()};
        let a=TerminalAttachment{local:endpoint,remote:Some((hop.clone(),remote))};
        for (run,execute) in [(Some(&hop),None),(None,Some(&hop))] {
            assert_eq!(reachable(&a,run,execute).unwrap().0.socket_path.to_str(),Some("/remote"));
        }
        let other=Connection{destination:"different".into(),..hop.clone()};
        assert!(reachable(&a,Some(&other),None).is_none());
        assert!(reachable(&a,Some(&hop),Some(&hop)).is_none());
        let mut tools=ToolDefinition::default();
        tools.tool_config.insert("tool".into(),json!({"operator_terminal":true,"terminal_endpoint":"stale"}));
        bind(&mut tools,Some(&a),&SubmissionPath::Direct,None,None);
        assert_eq!(tools.tool_config["tool"]["terminal_endpoint"]["socket_path"],"/local");
        bind(&mut tools,Some(&a),&SubmissionPath::Queue,None,None);
        assert_eq!(tools.tool_config["tool"],json!({"operator_terminal":true}));
        bind(&mut tools,None,&SubmissionPath::Direct,Some(&hop),None);
        assert_eq!(tools.tool_config["tool"],json!({"operator_terminal":true}));
        bind(&mut tools,Some(&a),&SubmissionPath::Direct,Some(&other),None);
        assert_eq!(tools.tool_config["tool"]["terminal_route_unavailable"],true);
    }
}
