//! Side-effect-free profile checks. Execute owns the selected tool catalogue.
use super::*;
use mrc_wire_execute::execute;
use mrc_wire_session::submit::RuntimeDefinition;
use protocol::interfaces::invocation::Endpoint;
const LIMIT: usize = 16 * 1024 * 1024;

async fn exchange(endpoint: &Endpoint, args: &[String], input: &[u8], trace: Option<TraceId>) -> Result<(Vec<u8>,protocol::observation::ObservedReports), Failure> {
    let cancel = CancellationToken::new();
    let mut output = None;
    let observed = {
    let operation = process::invoke(Launch {ssh:endpoint.ssh.as_ref(),  command:&endpoint.command, args, cwd: None, input,
        frame_limit: LIMIT, output_limit: LIMIT + 1 }, &cancel, |frame,_reference| {
        if output.is_some() { return Err("multiple discovery products"); }
        output = Some(frame.to_vec()); Ok(())
    });
    tokio::pin!(operation);
    tokio::select! {
        r = &mut operation => r,
        _ = interrupted() => { cancel.cancel(); operation.await },
        _ = tokio::time::sleep(std::time::Duration::from_secs(60)) => { cancel.cancel(); operation.await },
    }.map_err(Failure::process)?
    };
    if observed.error.is_some() || observed.cancellation_requested { return Err(Failure::new("dependency_error", true).observed(&observed.observed_reports)); }
    if observed.observed_reports.reporting_state!=protocol::observation::ReportingState::Valid{return Err(Failure::new("dependency_error",true).observed(&observed.observed_reports));}
    if let Some(trace)=trace {
        let request:Value=serde_json::from_slice(input).map_err(|error|Failure::new("input_invalid",false).native(&error).context("source",concat!(file!(),":",line!())))?;
        let terminal=observed.observed_reports.terminal_for("mrc-execute",trace,request["request_id"].as_str(),observed.exit.code()).map_err(|error|Failure::new("dependency_error",true).native(&error).context("source",concat!(file!(),":",line!())))?;
        if let Some(t)=terminal{return Err(Failure::new("dependency_error",t.settlement.is_some()).observed(&observed.observed_reports));}
    }else if !observed.exit.success()||observed.observed_reports.terminal_summary.is_some(){return Err(Failure::new("dependency_error",false));}
    let bytes=output.ok_or_else(||Failure::new("dependency_error",true).observed(&observed.observed_reports))?;
    Ok((bytes,observed.observed_reports))
}

fn rejected(observed:&protocol::observation::ObservedReports,bytes:&[u8],error:&protocol::codec::DecodeError)->Failure {
    let context=mrc_reporting::Reporter::new("mrc-setup",env!("CARGO_PKG_VERSION")).context(None,None,None);
    let mut failure=Failure::new("dependency_error",true).observed(observed);
    if let Ok(id)=context.rejected_product(observed.observation_ref.clone(),error,Some((bytes,protocol::report::EndedBy::Eof))){failure.causes.push(id);}failure
}

fn declares_operation(schema: &Value, operation: &str) -> bool {
    schema["properties"]["operation"]["const"] == operation
        || schema["properties"]["operation"]["enum"].as_array()
            .is_some_and(|operations| operations.iter().any(|value| value.as_str() == Some(operation)))
        || schema.get("oneOf").and_then(Value::as_array)
            .is_some_and(|variants| variants.iter().any(|variant| declares_operation(variant, operation)))
}

pub(super) async fn discover(endpoint: &Endpoint) -> Result<protocol::Discovery, Failure> {
    let endpoint = endpoint.client_endpoint();
    let args = endpoint.discovery_args();
    let (bytes,observed) = exchange(&endpoint, &args, &[], None).await?;
    protocol::codec::decode_detailed(&bytes, LIMIT).map_err(|error|rejected(&observed,&bytes,&error))
}
async fn contract(label: &str, endpoint: &Endpoint) -> Result<(), Failure> {
    let discovery = discover(endpoint).await?;
    let endpoint = endpoint.client_endpoint();
    let required: &[&str] = match label {
        "mrc-auth" => &["credentials"], "mrc-run" => &["run"], "mrc-turn" => &["turn"],
        "mrc-execute" => &["describe", "execute"], "mrc-context" => &["build"], "mrc-state" => &["interaction_record", "interaction_append"], _ => &[],
    };
    let selected = |c: &protocol::Contract| c.version == 1 && c.invocation == endpoint.discovery.as_ref().map_or(&endpoint.args,|d|&d.invocation).as_slice() && c.execution.is_some();
    let role = match label {
        "mrc-auth" => protocol::ComponentRole::Auth, "mrc-run" => protocol::ComponentRole::Run,
        "mrc-turn" => protocol::ComponentRole::Turn, "mrc-execute" => protocol::ComponentRole::Execute,
        "mrc-context" => protocol::ComponentRole::Context, "mrc-state" => protocol::ComponentRole::State,
        "mrc-policy" => protocol::ComponentRole::Policy, "mrc-understanding" => protocol::ComponentRole::Understanding,
        "mrc-artifact" => protocol::ComponentRole::Artifact, _ => return Err(Failure::new("dependency_error", false)),
    };
    if discovery.component.role != Some(role) || !discovery.contracts.iter().any(selected)
        || !required.iter().all(|operation| discovery.contracts.iter().any(|c| selected(c) && declares_operation(&c.request, operation))) {
        return Err(Failure::new("dependency_error", false));
    }
    Ok(())
}

pub async fn tools(runtime: &RuntimeDefinition,tools: &mrc_wire_session::submit::ToolDefinition) -> Result<Vec<String>, Failure> {
    Ok(discover_tools(runtime,tools,false).await?.descriptions.into_iter().map(|d|d.name).collect())
}

/// A full selected catalogue is needed: per-profile family checks reject valid
/// multi-profile selections or overlook routes that no selected profile supplies.
pub(super) async fn runtime_tools(runtime:&RuntimeDefinition,tools:&mrc_wire_session::submit::ToolDefinition)->Result<Vec<String>,Failure> {
    if runtime.execution.gate.is_some()&&!runtime.execution.runtime.gate_sockets.is_empty(){
        return Err(Failure::new("input_invalid",false).context("reason","explicit_and_provisioned_gate_routes"));
    }
    let targets=runtime.execution.tool_targets().map_err(|error|Failure::new("input_invalid",false).native(&error))?;
    let discovery=discover_tools(runtime,tools,true).await?;
    mrc_wire_session::run::check_tool_targets(&targets,discovery.catalog.registrations.iter().map(|r|&r.description)).map_err(|mismatch|
        Failure::new(mismatch.code,false).context("message",mismatch.message()).context("details",mismatch.facts()))?;
    for target in discovery.catalog.registrations.iter().filter_map(|r|r.description.runtime_target.as_ref()) {
        if !targets.contains_key(target){return Err(Failure::new("runtime_route_missing",false).context("target",target)
            .context("message","Selected tool family needs an explicit or provisioned Gate route"));}
    }
    Ok(discovery.descriptions.into_iter().map(|d|d.name).collect())
}

async fn discover_tools(runtime:&RuntimeDefinition,tools:&mrc_wire_session::submit::ToolDefinition,catalog_only:bool)->Result<execute::Discovery,Failure> {
    let trace: TraceId = uuid::Uuid::new_v4().to_string().parse().expect("UUID");
    let request_id=mrc_reporting::fresh_id();
    let mut request = json!({"protocol":"mrc-component","version":1,"trace_id":trace,"request_id":request_id,"operation":"describe","input":{},
        "config":{"runtime":runtime.execution.runtime,"workdir":runtime.execution.workdir,"tool_config":tools.tool_config,"paths":tools.tool_binaries,"timeout_seconds":runtime.execution.tool_timeout_seconds.min(execute::MAX_TIMEOUT_SECONDS)}});
    if catalog_only {request["config"]["catalog_only"]=json!(true);}
    execute::Request::from_value(request.clone()).map_err(|_| Failure::new("input_invalid", false))?;
    let mut input = serde_json::to_vec(&request).expect("Execute request"); input.push(b'\n');
    let endpoint = &runtime.execution.execute_endpoint;
    let (bytes,observed) = exchange(endpoint, &endpoint.args, &input, Some(trace)).await?;
    let product: execute::Product = protocol::codec::decode_detailed(&bytes, LIMIT).map_err(|error|rejected(&observed,&bytes,&error))?;
    if product.trace_id != trace || product.request_id.as_deref()!=Some(request_id.as_str()) { return Err(Failure::new("dependency_error", true).observed(&observed)); }
    let execute::ResultProduct::Evidence(result) = product.result else { return Err(Failure::new("dependency_error", false).observed(&observed)); };
    if result.status != "completed" || !result.result_complete || result.failure.is_some() { return Err(Failure::new("dependency_error", false).observed(&observed)); }
    let discovery = result.discovery.ok_or_else(|| Failure::new("dependency_error", true).observed(&observed))?;
    if discovery.failure.is_some() { return Err(Failure::new("dependency_error", false).observed(&observed)); }
    Ok(discovery)
}

pub(super) struct HealthReport { pub text: String, pub passed: bool }
#[cfg(test)]
async fn check(runtime: &RuntimeDefinition) -> String { check_report(runtime).await.text }
pub(super) async fn check_report(runtime: &RuntimeDefinition) -> HealthReport {
    let mut lines = vec!["[OK] Configuration".to_string()];
    let mut passed = true;
    if runtime.validate().is_err() { return HealthReport { text: "[FAIL] Configuration (input_invalid)".into(), passed: false }; }
    let mut endpoints = vec![("mrc-auth", runtime.auth_endpoint.clone()), ("mrc-run", runtime.run_endpoint.clone()),
        ("mrc-turn", runtime.execution.turn_endpoint.clone()), ("mrc-execute", runtime.execution.execute_endpoint.clone())];
    if let Some(artifact) = &runtime.execution.artifact { endpoints.push(("mrc-artifact", Endpoint { client:None,ssh:artifact.ssh.clone(), discovery:None, command: artifact.binary.clone(), args: vec!["invoke".into()] })); }
    if let Some(context) = &runtime.context {
        endpoints.push(("mrc-context", context.endpoint.clone()));
        for (label, source) in [("mrc-state", Some(&context.config.state)), ("mrc-policy", context.config.policy.as_ref()), ("mrc-understanding", context.config.understanding.as_ref())].into_iter().filter_map(|(label, source)| source.map(|source| (label, source))) {
            endpoints.push((label, source.endpoint.clone()));
        }
    }
    if let Some(recording) = &runtime.recording {
        if !endpoints.iter().any(|(label, endpoint)| *label == "mrc-state" && endpoint.command == recording.state_endpoint.command && endpoint.args == recording.state_endpoint.args && endpoint.ssh == recording.state_endpoint.ssh) { endpoints.push(("mrc-state", recording.state_endpoint.clone())); }
    }
    for (label, endpoint) in endpoints {
        let result = contract(label, &endpoint).await;
        let stop = result.as_ref().err().is_some_and(|f| f.uncertain);
        if let Err(failure)=&result{passed=false;let context=mrc_reporting::Reporter::new("mrc-setup",env!("CARGO_PKG_VERSION")).context(None,None,Some("health_check".into()));let _=failure.emit(&context,None);}
        lines.push(match result { Ok(()) => format!("[OK] {label} — {}", safe(&endpoint.command.display().to_string())), Err(ref f) => format!("[FAIL] {label} ({}) — {}", f.code.as_str(), safe(&endpoint.command.display().to_string())) });
        if stop { lines.push("Remaining checks not run; dependency outcome uncertain.".into()); return HealthReport { text: lines.join("\n"), passed: false }; }
    }
    lines.push(String::new());
    lines.push("Discovery checks only; operational settings and live execution are not verified.".into());
    HealthReport { text: lines.join("\n"), passed }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn test_binary(root:&Path,relative:&str)->std::path::PathBuf {
        std::env::var_os("CARGO_TARGET_DIR").map(|d|std::path::PathBuf::from(d).join("debug").join(Path::new(relative).file_name().unwrap())).unwrap_or_else(||root.join(relative))
    }
    fn runtime() -> RuntimeDefinition {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let mut value: Value = serde_json::from_str(include_str!("../../../../tests/components/setup/fixtures/runtime.json")).unwrap();
        value["context"] = Value::Null;
        for (key, component) in [("auth_endpoint", "auth"), ("run_endpoint", "run")] {
            value[key] = json!({"command":test_binary(root, &format!("{component}/target/debug/mrc-{component}")),"args":["invoke"]});
        }
        for component in ["turn", "execute"] {
            value["execution"][format!("{component}_endpoint")] = json!({"command":test_binary(root, &format!("{component}/target/debug/mrc-{component}")),"args":["invoke"]});
        }
        serde_json::from_value(value).unwrap()
    }
    fn test_tools()->mrc_wire_session::submit::ToolDefinition {
     let root=Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
     let exec=test_binary(root,"tools/exec/target/debug/mrc-tool-exec");let files=test_binary(root,"tools/files/target/debug/mrc-tool-files");
     serde_json::from_value(json!({"tool_binaries":[exec,files],"tool_config":{exec.display().to_string():{"default_cwd":"/tmp"},files.display().to_string():{"cwd":"/tmp"}}})).unwrap()
    }
    #[test]
    fn operation_checks_follow_request_variants_not_unrelated_fields() {
        let schema = json!({"oneOf":[{"properties":{"operation":{"const":"interaction_record"}}},
            {"properties":{"operation":{"const":"interaction_append"}}}]});
        assert!(declares_operation(&schema, "interaction_record"));
        assert!(declares_operation(&schema, "interaction_append"));
        assert!(!declares_operation(&schema, "database_status"));
        assert!(!declares_operation(&json!({"description":"interaction_record"}), "interaction_record"));
    }
    #[test]
    fn operation_checks_support_enums_without_matching_unrelated_fields() {
        let schema = json!({"properties":{"operation":{"enum":["build","consolidate"]}}});
        assert!(declares_operation(&schema, "build"));
        assert!(declares_operation(&schema, "consolidate"));
        assert!(!declares_operation(&schema, "run"));
        assert!(!declares_operation(&json!({"properties":{"other":{"enum":["build"]}}}), "build"));
        let variant = json!({"oneOf":[schema]});
        assert!(declares_operation(&variant, "build"));
        assert!(!declares_operation(&variant, "run"));
    }
    #[tokio::test]
    async fn context_public_discovery_supports_build_health_check() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let endpoint = Endpoint { client:None,ssh:None, discovery:None, command: test_binary(root, "context/target/debug/mrc-context"), args: vec!["invoke".into()] };
        contract("mrc-context", &endpoint).await.unwrap();
        assert!(contract("mrc-run", &endpoint).await.is_err());
    }
    #[tokio::test]
    async fn client_discovery_route_is_independent_of_the_execution_address() {
        let root=Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let mut endpoint=Endpoint::new(protocol::interfaces::invocation::Address {
            ssh:None,command:"/remote-local/unavailable-state".into(),args:vec!["invoke".into()],discovery:None });
        endpoint.client=Some(protocol::interfaces::invocation::Address {
            ssh:None,command:test_binary(root,"state/target/debug/mrc-state"),args:vec!["invoke".into()],discovery:None });
        contract("mrc-state",&endpoint).await.unwrap();
        assert_eq!(endpoint.command.to_str().unwrap(),"/remote-local/unavailable-state");
        // A failed explicit client route does not fall back to the usable State binary.
        let mut unavailable=endpoint.client.take().unwrap();
        std::mem::swap(&mut unavailable.command,&mut endpoint.command);
        endpoint.client=Some(unavailable);
        assert!(discover(&endpoint).await.is_err());
    }
    #[tokio::test]
    async fn state_public_discovery_supports_recording_health_check() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let endpoint = Endpoint { client:None,ssh:None, discovery:None, command: test_binary(root, "state/target/debug/mrc-state"), args: vec!["invoke".into()] };
        contract("mrc-state", &endpoint).await.unwrap();
        assert!(contract("mrc-run", &endpoint).await.is_err());
    }
    #[tokio::test]
    async fn configured_catalogue_through_execute_without_auth_or_state() {
        let r = runtime();let mut selection=test_tools();
        let names = tools(&r,&selection).await.unwrap();
        assert_eq!(names.len(), 10);
        assert!(names.contains(&"exec".into()) && names.contains(&"read".into()));
        selection.tool_binaries.push(selection.tool_binaries[0].clone());
        assert!(tools(&r,&selection).await.is_err(), "duplicate names must fail in Execute");
        selection.tool_binaries = vec!["/nonexistent/mrc-tool-missing".into()];
        assert!(tools(&r,&selection).await.is_err(), "missing selected tool must fail");
    }
    #[tokio::test]
    async fn runtime_check_rejects_filename_routes_and_names_the_missing_family() {
        let mut r=runtime();r.execution.gate=None;r.execution.runtime.gate_sockets.clear();
        let tools=test_tools();
        assert!(runtime_tools(&r,&tools).await.unwrap().contains(&"exec".into()));
        r.execution.runtime.gate_sockets.insert("exec".into(),"/not-connected/direct.sock".into());
        let failure=runtime_tools(&r,&tools).await.unwrap_err();
        assert_eq!(failure.code,"tool_family_missing");
        assert_eq!(failure.facts["details"]["target"],"exec");
        assert!(failure.facts["message"].as_str().unwrap().contains("exec"));
        r.execution.runtime.gate_sockets.clear();
        r.execution.gate=Some(protocol::interfaces::runtime_gate::Access {control_socket_path:"/not-connected/control.sock".into(),targets:vec!["exec".into()]});
        let failure=runtime_tools(&r,&tools).await.unwrap_err();
        assert_eq!(failure.code,"tool_family_missing","provisionable Gate must not skip the family check");
        assert_eq!(failure.facts["details"]["target"],"exec");
        r.execution.tool_less_targets=vec!["absent".into()];
        assert_eq!(runtime_tools(&r,&tools).await.unwrap_err().code,"input_invalid");
    }
    #[tokio::test]
    async fn runtime_check_uses_composed_catalogue_and_does_not_connect_gate() {
        use mrc_wire_session::submit;
        use protocol::interfaces::runtime_gate;
        let root=Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let mut r=runtime();r.execution.gate=None;r.execution.runtime.gate_sockets.clear();
        let mut composition=submit::ToolComposition::default();
        composition.add("direct",test_tools()).unwrap();
        for component in ["goal","state"] {
            let path=test_binary(root,&format!("tools/{component}/target/debug/mrc-tool-{component}"));
            composition.add(component,submit::ToolDefinition{tool_binaries:vec![path],..Default::default()}).unwrap();
            r.execution.runtime.gate_sockets.insert(component.into(),format!("/not-connected/{component}.sock").into());
        }
        let names=runtime_tools(&r,&composition.definition).await.unwrap();
        assert!(names.contains(&"exec".into())&&names.contains(&"goal_get".into()));
        r.execution.gate=Some(runtime_gate::Access{control_socket_path:"/not-connected/control.sock".into(),targets:vec!["goal".into(),"state".into()]});
        r.execution.runtime.gate_sockets.clear();
        assert_eq!(runtime_tools(&r,&composition.definition).await.unwrap(),names);
        r.execution.tool_less_targets=vec!["goal".into()];
        assert_eq!(runtime_tools(&r,&composition.definition).await.unwrap_err().code,"tool_access_conflict");
        r.execution.tool_less_targets.clear();
        r.execution.gate.as_mut().unwrap().targets.retain(|name|name!="goal");
        let failure=runtime_tools(&r,&composition.definition).await.unwrap_err();
        assert_eq!(failure.code,"runtime_route_missing");assert_eq!(failure.facts["target"],"goal");
    }
    #[tokio::test]
    async fn health_reports_target_paths_and_does_not_require_credentials() {
        let mut r = runtime();
        let report = check(&r).await;
        for label in ["mrc-auth", "mrc-run", "mrc-turn", "mrc-execute"] { assert!(report.contains(&format!("[OK] {label} —")), "{report}"); }
        assert!(!report.contains("Tool discovery"), "{report}");
        r.run_endpoint.command = "/nonexistent/mrc-run".into();
        let checked = check_report(&r).await;
        assert!(!checked.passed);
        let report=checked.text;
        assert!(report.contains("[FAIL] mrc-run (dependency_error) — /nonexistent/mrc-run"), "{report}");
        assert!(!report.contains("Tool discovery"));
    }
    #[tokio::test]
    async fn contradictory_exit_and_trace_mismatch_are_rejected() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let script = d.path().join("execute");
        for (trace, exit) in [("r['trace_id']", 2), ("'12345678-1234-4234-8234-123456789abc'", 0)] {
            std::fs::write(&script, format!("#!/usr/bin/python3\nimport json,sys\nr=json.load(sys.stdin)\nprint(json.dumps(dict(protocol='mrc-component',version=1,trace_id={trace},result=dict(status='completed',result_complete=True,discovery=dict(location=None,descriptions=[],exchanges=[],failure=None)))))\nsys.exit({exit})\n")).unwrap();
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
            let mut r = runtime();let selection=test_tools(); r.execution.execute_endpoint.command = script.clone();
            assert!(tools(&r,&selection).await.is_err());
        }
    }
    #[tokio::test]
    async fn explicit_launcher_discovery_preserves_arguments_and_runtime_routes() {
        let d=tempfile::tempdir().unwrap();let script=d.path().join("launcher.py");
        let root=Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let execute=test_binary(root,"execute/target/debug/mrc-execute");
        std::fs::write(&script,format!("import os,sys\nassert sys.argv[1]=='fixed-launcher'\nos.execv({0},[{0}]+sys.argv[2:])\n",serde_json::to_string(&execute).unwrap())).unwrap();
        let mut r=runtime();let mut selection=test_tools();let prefix=vec![script.display().to_string(),"fixed-launcher".into()];
        let mut args=prefix.clone();args.push("invoke".into());let mut discovery=prefix;discovery.extend(["describe".into(),"--json".into()]);
        r.execution.execute_endpoint=Endpoint{client:None,ssh:None, command:"/usr/bin/python3".into(),args,discovery:Some(protocol::interfaces::invocation::Discovery{args:discovery,invocation:vec!["invoke".into()]})};
        contract("mrc-execute",&r.execution.execute_endpoint).await.unwrap();
        let tool=test_binary(root,"tools/queue/target/debug/mrc-tool-queue").display().to_string();
        selection.tool_binaries=vec![tool.clone().into()];selection.tool_config=std::collections::BTreeMap::from([(tool,json!({"database_path":"/component-host/absent.db","goal":"bound","input_origin":"system","execution":{}}))]);
        r.execution.runtime.gate_sockets.insert("runtime".into(),"/unavailable-gate.sock".into());
        // A launcher must preserve the complete selected catalogue as Queue evolves.
        let launched=tools(&r,&selection).await.unwrap();
        let mut direct=runtime();
        direct.execution.runtime.gate_sockets=r.execution.runtime.gate_sockets.clone();
        let expected=tools(&direct,&selection).await.unwrap();
        assert!(expected.iter().any(|name|name=="queue_add"));
        assert_eq!(launched,expected);
        r.execution.runtime.gate_sockets.clear();assert!(tools(&r,&selection).await.is_err());
    }

    #[tokio::test]
    async fn structured_ssh_discovery_does_not_probe_remote_executable_locally() {
        use std::os::unix::fs::PermissionsExt;
        let dir=tempfile::tempdir().unwrap();
        let root=Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let execute=test_binary(root,"execute/target/debug/mrc-execute");
        let launcher=dir.path().join("ssh");
        // A stand-in for SSH supplying the remote target's static description.
        std::fs::write(&launcher,format!("#!/bin/sh\nexec '{}' describe --json\n",execute.display())).unwrap();
        std::fs::set_permissions(&launcher,std::fs::Permissions::from_mode(0o700)).unwrap();
        let endpoint=Endpoint {
            client:None,ssh:Some(protocol::interfaces::ssh::Connection {ssh_binary:launcher,destination:"fixture".into(),config_file:"/dev/null".into()}),
            command:"/remote-only/mrc-execute".into(),args:vec!["invoke".into()],discovery:None,
        };
        contract("mrc-execute",&endpoint).await.unwrap();
    }

}
