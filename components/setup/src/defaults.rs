//! User-selected defaults remain owned by Goal. Setup only calls their protocols.
use std::path::Path;
use protocol::component::{ComponentProtocol, Product, Request};
use mrc_wire_session::goal;
use crate::process::{self, Launch};

pub(crate) async fn call_owner(command: &Path, owner: &str, database: &Path, operation: &str, input: serde_json::Value) -> Result<serde_json::Value, String> {
    let trace_id = uuid::Uuid::new_v4().to_string().parse::<protocol::TraceId>().expect("UUID");
    let request_id=mrc_reporting::fresh_id();
    let request = Request { mailbox:None, protocol: ComponentProtocol::Component, version: 1, trace_id, request_id: Some(request_id.clone()), operation: operation.into(), input, config: serde_json::json!({"database_path":database.to_str().ok_or("Database path is not UTF-8")?}), output_targets: vec![], result_delivery: Default::default() };
    let mut bytes = protocol::codec::encode(&request, goal::MAX_REQUEST).map_err(|e| e.to_string())?; bytes.push(b'\n');
    let args = vec!["invoke".into()];
    let mut product = None;
    let cancel = tokio_util::sync::CancellationToken::new();
    let result = {
    let operation = process::invoke(Launch {ssh:None,  command, args: &args, cwd: None, input: &bytes, frame_limit: goal::MAX_RESPONSE, output_limit: goal::MAX_RESPONSE + 1 }, &cancel, |frame,reference| {
        if product.is_some() { return Err("multiple default products"); }
        let parsed: Product<serde_json::Value> = protocol::codec::decode_detailed(frame, goal::MAX_RESPONSE).map_err(|error|{let context=mrc_reporting::Reporter::new("mrc-setup",env!("CARGO_PKG_VERSION")).context(Some(trace_id),None,None);let _=context.rejected_product(reference.clone(),&error,Some((frame,protocol::report::EndedBy::Eof)));"invalid dependency product"})?;
        if parsed.trace_id != trace_id || parsed.request_id.as_deref()!=Some(request_id.as_str()) { return Err("default product correlation mismatch"); }
        product = Some(parsed.result); Ok(())
    });
    tokio::pin!(operation);
    tokio::select! {
        result = &mut operation => result,
        _ = crate::setup::interrupted() => { cancel.cancel(); operation.await },
        _ = tokio::time::sleep(std::time::Duration::from_secs(60)) => { cancel.cancel(); operation.await },
    }.map_err(|e| format!("{}; uncertain: {}", e.message, e.uncertain))?
    };
    if let Some(error) = result.error { return Err(error.into()); }
    let terminal=result.observed_reports.terminal_for(owner,trace_id,Some(&request_id),result.exit.code()).map_err(|e|e.to_string())?;
    if let Some(t)=terminal{return Err(format!("{}; report {}; settlement: {:?}",t.code,t.report_id,t.settlement));}
    if result.cancellation_requested || !result.exit.success() { return Err("Database operation did not complete; settlement unknown".into()); }
    product.ok_or_else(|| "Missing database product".into())
}
/// Goal names are resolved to stable IDs by Goal, not by Setup.
pub async fn goal(command: &Path, selection: Option<Option<String>>) -> Result<serde_json::Value, String> {
    goal_selected(command,selection,None).await
}
pub async fn goal_selected(command:&Path,selection:Option<Option<String>>,direct:Option<&Path>)->Result<serde_json::Value,String>{
    let (_,entry)=mrc_entry_config::selected(None,direct).map_err(|e|e.to_string())?;
    let database=entry.installed_goal().map_err(|e|e.to_string())?;
    let operation = match selection { None => goal::Operation::DefaultGet {}, Some(name) => goal::Operation::DefaultSet { goal: name.map(|name| goal::Selector::Name { name }) } };
    goal_operation(command,&database,operation).await
}

pub(crate) async fn goal_operation(command:&Path,database:&Path,operation:goal::Operation)->Result<serde_json::Value,String>{
    operation.validate().map_err(|e| e.to_string())?;
    let mut input = serde_json::to_value(&operation).map_err(|e| e.to_string())?;
    let name = input.as_object_mut().expect("operation object").remove("op").expect("operation tag");
    let result = call_owner(command, "mrc-goal", database, name.as_str().expect("operation name"), input).await?;
    goal::validate_result(&operation, &result).map_err(|e| e.to_string())?; Ok(result)
}
