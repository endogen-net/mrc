//! Advanced checks use the same saved runtime interpretation as profile_get.
use crate::{process::{self, Launch}, state::Failure};
use protocol::TraceId;
use serde_json::{Value, json};
use std::path::Path;
use tokio_util::sync::CancellationToken;

pub(crate) async fn interrupted() {
    let context=mrc_reporting::Reporter::new("mrc-setup",env!("CARGO_PKG_VERSION")).context(None,None,None);
    let mut term=match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
        Ok(term)=>term,Err(error)=>{let _=context.error("signal_setup_failed","Termination handler could not be registered",mrc_reporting::io_facts(&error),None,false);return;}
    };
    tokio::select! {
        result=tokio::signal::ctrl_c()=>if let Err(error)=result{let _=context.error("signal_setup_failed","Interrupt handler could not be registered",mrc_reporting::io_facts(&error),None,false);},
        _=term.recv()=>{}
    }
}

mod health;
/// Check the exact in-memory selection before creating any ordinary files.
pub(crate) async fn check_default(runtime:&mrc_wire_session::submit::RuntimeDefinition,tools:&mrc_wire_session::submit::ToolDefinition)->Result<usize,Failure>{
    let report=health::check_report(runtime).await;
    if !report.passed{return Err(Failure::new("dependency_error",false).context("discovery",report.text));}
    Ok(health::runtime_tools(runtime,tools).await?.len())
}
fn safe(text:&str)->String{text.chars().flat_map(|c|if c.is_control(){c.escape_default().collect::<Vec<_>>()}else{vec![c]}).collect()}


pub async fn check_runtime_file(path: &Path, account: Option<&str>) -> Result<String, Failure> {
    check_runtime_file_configured(path,account,&Default::default()).await
}
pub async fn check_runtime_file_configured(path:&Path,account:Option<&str>,bound:&mrc_wire_session::setup::Config)->Result<String,Failure>{
    Ok(check_runtime_report(path,account,bound).await?.text)
}
/// Outcome is separate from diagnostic text; successful discovery is not proof of live execution.
pub struct CheckReport { pub text: String, pub passed: bool }
pub async fn check_runtime_report(path:&Path,account:Option<&str>,bound:&mrc_wire_session::setup::Config)->Result<CheckReport,Failure>{
    let invalid = || Failure::new("input_invalid", false).context("path", path);
    let name = path.file_stem().and_then(|name| name.to_str()).ok_or_else(invalid)?;
    mrc_wire_session::submit::runtime_reference(name).map_err(|_| invalid())?;
    if path.extension().and_then(|s| s.to_str()) != Some("json") { return Err(invalid()); }
    let bytes = crate::profiles::bytes(path)?;
    let document = protocol::codec::decode_value(&bytes, mrc_wire_session::setup::MAX_REQUEST)
        .map_err(|error| invalid().native(&error))?;
    let runtime = crate::runtime::from_document_configured(document, name, account,None,bound)?;
    let checked=health::check_report(&runtime).await;
    let mut report=checked.text;
    if !checked.passed {return Ok(CheckReport {text:report,passed:false});}
    let mut composition=mrc_wire_session::submit::ToolComposition::default();
    for reference in &runtime.tool_profiles {
        let directory=if runtime.tool_directory.as_os_str().is_empty(){bound.tool_directory.clone().ok_or_else(||invalid().context("missing","config.tool_directory"))?}else{runtime.tool_directory.clone()};
        let profile=match crate::tool_profiles::operate_environment("tool_profile_get",mrc_wire_session::setup::Input::Resolve(mrc_wire_session::setup::ResolveInput{directory,name:reference.name.clone(),account:None}),bound)? {
         mrc_wire_session::setup::ResultData::ToolProfile(profile)=>profile,_=>return Err(invalid()),
        };
        if reference.expected_revision.as_ref().is_some_and(|r|r!=&profile.revision){
            return Err(Failure::new("conflict",false).context("tool_profile",&reference.name));
        }
        composition.add(&reference.name,profile.definition).map_err(|error|Failure::new(error.code,false).context("details",error.details))?;
        report.push_str(&format!("\n[OK] Tool profile {} resolved",reference.name));
    }
    let names=health::runtime_tools(&runtime,&composition.definition).await?;
    report.push_str(&format!("\n[OK] Composed tool catalogue · {} discovered tools; Gate tool-family declarations verified",names.len()));
    if runtime.execution.gate.is_some(){report.push_str("\nGate connectivity is not checked; Submit provisions it for the managed run.");}
    report.push_str("\nRuntime-profile selection only; Goal/request-inline additions and live execution are not verified.");
    Ok(CheckReport {text:report,passed:true})
}

/// Explicit tool discovery against a runtime; no saved selections are inferred.
pub async fn check_tools(runtime:&mrc_wire_session::submit::RuntimeDefinition,tools:&mrc_wire_session::submit::ToolDefinition)->Result<Vec<String>,Failure>{
 protocol::validation::Validate::validate(tools).map_err(|error|Failure::new("input_invalid",false).native(&error).context("source",concat!(file!(),":",line!())))?;
 health::tools(runtime,tools).await
}
