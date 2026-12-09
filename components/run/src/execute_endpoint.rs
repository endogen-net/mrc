//! Execute discovery/call adapter; Run coordinates local Artifact retention.
use ::mrc_wire_execute::execute as x;
use ::mrc_wire_artifact::artifact as a;
use ::mrc_wire_provider::turn as t;
use crate::{
    core_contract as c,
    protocol::{Endpoint, TurnArtifact},
    transport::{self},
};
use serde_json::{Value, json};
use std::{collections::HashSet, time::Duration};
use tokio_util::sync::CancellationToken;
fn validated_failure(value: &Value) -> Result<c::Failure, ()> {
    // Only Execute-owned operation settlement is interpreted here. Tool and
    // Artifact evidence is retained for diagnostics, not re-adjudicated by Run.
    let failures: Vec<x::Failure> = [value.get("failure"),value.get("batch").and_then(|b|b.get("failure")),value.get("discovery").and_then(|d|d.get("failure"))]
        .into_iter().flatten().filter(|v|!v.is_null()).map(|v|serde_json::from_value(v.clone())).collect::<Result<_,_>>().map_err(|_|())?;
    if failures.is_empty() || failures.iter().any(|f|f.code.parse::<protocol::message::ErrorCode>().is_err()) {return Err(());}
    Ok(c::Failure {code:match value["status"].as_str(){Some("cancelled")=>"cancelled",Some("limit")=>"execute_limit",_=>"execute_failed"},uncertain:failures.iter().any(|f|f.effects_uncertain),links:Default::default()})
}
fn failed_value(value: &Value) -> c::Failure {
    validated_failure(value).unwrap_or_else(|_| c::Failure::uncertain("execute_protocol_invalid"))
}

fn cancelled_product(product: &x::ResultProduct, operation: &x::Operation) -> bool {
    let x::ResultProduct::Evidence(data) = product else { return false; };
    let failures = data.failure.iter()
        .chain(data.discovery.iter().filter_map(|d| d.failure.as_ref()))
        .chain(data.batch.iter().filter_map(|b| b.failure.as_ref()));
    let mut failures = failures.peekable();
    if failures.peek().is_none() || !failures.all(|f| f.code == "cancelled") { return false; }
    match (&data.batch, operation) {
        (None, _) => true, // Cancellation before dispatch or in discovery.
        (Some(batch), x::Operation::Execute { calls, .. }) =>
            batch.results.len() <= calls.len() && batch.results.iter().zip(calls)
                .all(|(result, call)| result.id == call.id && result.name == call.name),
        (Some(_), x::Operation::Describe { .. }) => false,
    }
}

struct Reply {
    links:crate::dependency_records::Links,
    cancel_work_stopped: bool,
    value: Value,
    interruption: Option<c::Failure>,
}
async fn execute_request(
    trace_id: protocol::correlation::TraceId,
    endpoint: &Endpoint,
    operation: x::Operation,
    output_targets: &[protocol::output::Target],
    tool_config:&std::collections::BTreeMap<String,Value>,
    runtime:&protocol::interfaces::runtime_gate::Routes,
    workdir:Option<&str>,
    session_id:Option<&str>,
    timeout: Duration,
    cancel: &CancellationToken,
    responses: &mut Vec<Value>,
    retention: Option<&a::ArtifactOptions>,
) -> Result<Reply, c::Failure> {
    let request_id=mrc_reporting::fresh_id();
    let request = x::Request {
        trace_id,
        operation,
        request_id: Some(request_id.clone()),
        tool_config: tool_config.clone(),
        runtime: runtime.clone(),
        workdir: workdir.map(str::to_owned),
        session_id: session_id.map(str::to_owned),
        output_targets:output_targets.to_vec(), result_delivery:Default::default(),
    };
    request.validate_shape().map_err(|failure| c::Failure::new(
        if failure.code == "artifact_options_invalid" { "artifact_options_invalid" }
        else { "tool_request_invalid" }
    ))?;
    let mut frame=protocol::codec::encode(&request, x::MAX_INPUT_BYTES as usize)
        .map_err(|_|c::Failure::new("request_encode_failed"))?;
    frame.push(b'\n');
    let mut evidence=crate::retention::Receiver::new(trace_id,request_id.clone(),retention,output_targets,cancel).await?;
    let captured=transport::invoke_consumer(endpoint,frame,timeout,cancel,&mut evidence).await?;
    let mut captured=captured;
    captured.bytes.extend_from_slice(&evidence.product);

    let links=crate::dependency_records::Links::observed(&captured.observed_reports);
    let result:Result<_,c::Failure>=async {
    let invalid = || {
        captured
            .interruption
            .clone()
            .unwrap_or_else(|| c::Failure::uncertain("execute_protocol_invalid"))
    };
    let facts=crate::dependency_records::read(&captured.observed_reports,"mrc-execute",&request_id,trace_id);
    responses.push(crate::dependency_records::evidence(&captured,&request_id,facts.as_ref().ok()));
    if captured.bytes.is_empty() {
        let facts = facts.map_err(|_| invalid())?;
        if facts.unstructured || !facts.matches_exit(captured.exit) { return Err(invalid()); }
        if let Some(failure) = &captured.interruption { return Err(failure.clone()); }
        // A failed required delivery can leave a prefix of the product on stdout.
        // A partial stream on another exit still violates the product contract.
        let delivery_failed = facts.outcome == Some(protocol::message::ErrorOutcome::DeliveryFailed);
        if facts.outcome.is_none() || (captured.stdout_bytes != 0 && !delivery_failed) {
            return Err(invalid());
        }
        return Err(c::Failure {code:"execute_failed", uncertain:facts.uncertain || delivery_failed, links:Default::default()});
    }
    evidence.finish().map_err(|failure| captured.interruption.clone().unwrap_or(failure))?;
    const RESPONSE_BYTES:usize=16*1024*1024;
    if captured.bytes.len()>RESPONSE_BYTES+1||captured.bytes.last()!=Some(&b'\n')||captured.bytes[..captured.bytes.len()-1].contains(&b'\n'){return Err(invalid());}
    let typed:x::Product=protocol::codec::decode_detailed(&captured.bytes,RESPONSE_BYTES+1).map_err(|error|invalid().caused(mrc_reporting::Reporter::new("mrc-run",env!("CARGO_PKG_VERSION")).context(Some(trace_id),None,None).rejected_product(captured.observed_reports.observation_ref.clone(),&error,Some((&captured.bytes,if captured.interruption.is_none() {protocol::report::EndedBy::Eof}else{protocol::report::EndedBy::Unavailable}))).ok()))?;
    let value=serde_json::to_value(&typed).expect("validated product");
    if typed.trace_id!=trace_id || typed.request_id.as_deref()!=Some(&request_id) {return Err(invalid());}
    responses.last_mut().unwrap()["product_valid"]=json!(true);
    responses.last_mut().unwrap()["product"]=value.clone();
    let facts=facts.map_err(|_|invalid())?;
    let result=value["result"].clone();
    let status=result["status"].as_str().ok_or_else(invalid)?;
    // A complete validated product survives a lost endpoint during bounded cleanup;
    // the interruption still fails the Run after delivering the completed call.
    let delivered_before_interruption = captured.interruption.is_some() && matches!(captured.exit,None|Some(0))
        && facts.outcome.is_none() && status=="completed"
        && matches!(captured.observed_reports.reporting_state,protocol::observation::ReportingState::Valid|protocol::observation::ReportingState::Incomplete);
    if captured.exit==Some(0) || delivered_before_interruption {
        if facts.outcome.is_some()||status!="completed"||result["result_complete"]!=true{return Err(invalid());}
    } else {
        if !matches!(captured.exit,Some(1..=3))||facts.outcome.is_none()||result["result_complete"]!=false{return Err(invalid());}
        let failure=validated_failure(&result).map_err(|_|invalid())?;
        if failure.uncertain!=facts.uncertain{return Err(invalid());}
        // The partial product and authoritative stderr must establish the same
        // settlement. Exit 1 alone cannot distinguish failure from cancellation.
        let outcome = match status {
            "cancelled" => protocol::message::ErrorOutcome::Cancelled,
            "limit" => protocol::message::ErrorOutcome::Limit,
            "failed" => protocol::message::ErrorOutcome::Failed,
            _ => return Err(invalid()),
        };
        if captured.exit != Some(3) && facts.outcome != Some(outcome) {return Err(invalid());}
    }
    if !delivered_before_interruption && (facts.unstructured||!facts.matches_exit(captured.exit)) {return Err(invalid());}
    // Trust the correlated Execute owner, not a reconstruction of raw tool
    // effects. Missing products, forced cleanup, or broken streams stay guarded.
    let cancel_work_stopped = cancel.is_cancelled() && captured.streams_finished
        && captured.exit == Some(1)
        && captured.interruption.as_ref().is_none_or(|f| f.code == "cancelled")
        && cancelled_product(&typed.result, &request.operation)
        && captured.terminal_cancel_stopped
        && captured.observed_reports.terminal_for("mrc-execute",trace_id,Some(&request_id),captured.exit)
            .is_ok_and(|report| report.is_some_and(|r| r.code == "cancelled" && r.trace_id == Some(trace_id)
                && r.request_id.as_deref() == Some(request_id.as_str())));
    let mut value=result;
    evidence.decorate(&mut value,retention,output_targets,cancel).await;

    let mut interruption = captured.interruption;
    if interruption.is_none() {
        if cancel_work_stopped {
            interruption = Some(c::Failure {code:"cancelled", uncertain:facts.uncertain, links:Default::default()});
        } else if captured.exit == Some(3) {
            interruption = Some(c::Failure::uncertain("execute_failed"));
        }
    }
    if let Some(failure) = &mut interruption { failure.links.merge(links.clone()); }
    Ok(Reply {links:links.clone(), cancel_work_stopped, value, interruption})
    }.await;
    result.map_err(|mut failure|{failure.links.merge(links);failure})
}
fn tool_target_failure(trace_id:protocol::TraceId,mismatch:mrc_wire_session::run::ToolTargetMismatch)->c::Failure {
    let context=mrc_reporting::Reporter::new("mrc-run",env!("CARGO_PKG_VERSION"))
        .context(Some(trace_id),None,Some("workspace".into()));
    let mut failure=c::Failure::new(mismatch.code);
    if let Ok(report)=context.header(protocol::report::Level::Error,protocol::report::Disposition::Observation,
        mismatch.code,mismatch.message(),mismatch.facts().as_object().expect("target facts").clone()) {
        let id=report.report_id.clone();let _=context.emit(report);failure=failure.caused(Some(id));
    }
    failure
}
/// A read-only binding captured from this Run's resolved executor catalogue.
pub(crate) struct ScratchReader {
    trace: protocol::TraceId, endpoint: Endpoint, name: &'static str, catalog: x::Catalog,
    config: std::collections::BTreeMap<String,Value>,
    runtime: protocol::interfaces::runtime_gate::Routes,
    workdir: Option<String>, session_id: Option<String>, seconds: u64, budget: Duration,
}
pub(crate) type LiveScratch = std::sync::Arc<std::sync::OnceLock<Option<ScratchReader>>>;

impl ScratchReader {
    async fn invoke(&self, cancel: &CancellationToken) -> Result<(Reply,String), c::Failure> {
        let id=mrc_reporting::fresh_id();
        let mut config=self.config.clone();
        for binding in config.values_mut() { binding["scratch"]["call_id"]=json!(id); }
        let operation=x::Operation::Execute { capture:false, paths:vec![], catalog:Some(self.catalog.clone()),
            calls:vec![x::Call {id:id.clone(),name:self.name.into(),arguments:json!({})}],timeout_seconds:self.seconds };
        let reply=execute_request(self.trace,&self.endpoint,operation,&[],&config,&self.runtime,
            self.workdir.as_deref(),self.session_id.as_deref(),self.budget,cancel,&mut Vec::new(),None).await?;
        Ok((reply,id))
    }
    pub(crate) async fn inspect(&self, cancel: &CancellationToken) -> Result<Value,c::Failure> {
        let (reply,id)=self.invoke(cancel).await?;
        let mut data=scratch_output(reply,&id,self.name)?;
        if !data["entries"].is_array(){return Err(c::Failure::new("execute_protocol_invalid"));}
        data["status"]=json!("ready");
        Ok(mrc_wire_scratch::scratch::fit_run_view(data))
    }
}
fn scratch_output(reply: Reply,id:&str,name:&str) -> Result<Value,c::Failure> {
    if let Some(failure) = reply.interruption { return Err(failure); }
    if reply.value["status"] != "completed" {
        let mut failure = failed_value(&reply.value);
        failure.links.merge(reply.links);
        return Err(failure);
    }
    let batch = &reply.value["batch"];
    let invalid = || c::Failure::new("execute_protocol_invalid");
    let results = batch["results"].as_array().ok_or_else(invalid)?;
    let [result] = results.as_slice() else { return Err(invalid()); };
    if batch["status"] != "completed" || !batch["failure"].is_null() ||
        result["id"] != id || result["name"] != name || result["status"] != "completed" || !result["failure"].is_null() {
        return Err(invalid());
    }
    // Execute can deliver a valid failed tool product in a completed batch.
    if result.pointer("/response/result/result_complete")==Some(&Value::Bool(false)) {
        let mut failure=c::Failure::new("execute_failed");
        failure.links.merge(reply.links);
        if let Some(value)=result.pointer("/exchange/observed_reports") {
            if let Ok(reports)=serde_json::from_value::<protocol::observation::ObservedReports>(value.clone()) {
                failure.links.merge(crate::dependency_records::Links::observed(&reports));
                if let Some(terminal)=reports.terminal_summary {
                    failure.uncertain=terminal.settlement.is_some();
                    if terminal.code=="cancelled" {failure.code="cancelled";}
                }
            }
        }
        return Err(failure);
    }
    Ok(result["delivery"]["output"].clone())
}

mod terminals;
pub struct ExecuteEndpoint {
    terminal_used: bool,
    trace_id: protocol::correlation::TraceId,
    endpoint: Endpoint,
    output_targets: Vec<protocol::output::Target>,
    paths: Vec<std::path::PathBuf>,
    artifact: Option<a::ArtifactOptions>,
    seconds: u64,
    run_id: String,
    records: Vec<TurnArtifact>,
    tools: Vec<t::ToolDefinition>,
    catalog: Option<x::Catalog>,
    turn: usize,
    pending: Option<c::Failure>,
    pub(crate) cancelled_execution_stopped: bool,
    responses:Vec<Value>,
    workdir:Option<String>,
    session_id:Option<String>,
    pub(crate) tool_targets:std::collections::BTreeMap<String,mrc_wire_session::run::ToolAccess>,
    pub(crate) history_reader:Option<(std::path::PathBuf,String,bool)>,
    pub(crate) live_scratch: LiveScratch,
    scratch_view: crate::scratch::Projection,
    goal_index_loaded: bool,
    goal_index_unavailable: bool,
    run_pad_dirty: bool,
    dynamic_reasoning: bool,
    tool_config:std::collections::BTreeMap<String,Value>,
    runtime:protocol::interfaces::runtime_gate::Routes,
}
impl ExecuteEndpoint {
    pub fn new(
        trace_id: protocol::correlation::TraceId,
        endpoint: Endpoint,
        output_targets: Vec<protocol::output::Target>,
        paths: Vec<std::path::PathBuf>,
        artifact: Option<a::ArtifactOptions>,
        seconds: u64,
        run_id: String,
    ) -> Self {
        Self {
            trace_id,
            endpoint,
            output_targets,
            paths,
            artifact,
            seconds,
            run_id,
            terminal_used:false,
            live_scratch: Default::default(),
            scratch_view: Default::default(),
            goal_index_loaded: false,
            goal_index_unavailable: false,
            run_pad_dirty: false,
            records: vec![],
            tools: vec![],
            tool_targets:Default::default(),history_reader:None,
            catalog: None, turn: 0,
            pending: None,
            cancelled_execution_stopped: false,
            responses:vec![],
            tool_config:std::collections::BTreeMap::new(),runtime:Default::default(),workdir:None,session_id:None,
            dynamic_reasoning: mrc_wire_session::run::DEFAULT_DYNAMIC_REASONING,
        }
    }
    pub fn configure(&mut self,config:std::collections::BTreeMap<String,Value>,runtime:protocol::interfaces::runtime_gate::Routes,workdir:Option<String>,session_id:Option<String>,dynamic_reasoning:bool){self.tool_config=config;self.runtime=runtime;self.workdir=workdir;self.session_id=session_id;self.dynamic_reasoning=dynamic_reasoning;}
    pub fn into_parts(self) -> (Vec<TurnArtifact>,Vec<Value>) { (self.records,self.responses) }

    fn scratch_path(&self, name: &str) -> Option<&str> {
        let registration = self.catalog.as_ref()?.registrations.iter().find(|r| r.description.name == name)?;
        let path = registration.path.to_str()?;
        let kind = self.tool_config.get(path)?.get("scratch")?.get("kind")?.as_str()?;
        match kind {
            "run" if name.starts_with("run_scratch_") || name=="run_progress_update" => Some(path),
            "goal" if name.starts_with("goal_scratch_") => Some(path),
            "compare" if name == "compare" => Some(path),
            _ => None,
        }
    }

    fn call_config(&self, name: &str, id: &str, index: bool) -> Option<std::collections::BTreeMap<String,Value>> {
        let path = self.scratch_path(name)?;
        let mut configs = self.tool_config.clone();
        let config = configs.get_mut(path).expect("selected binding");
        config["scratch"]["run_id"] = json!(self.run_id);
        config["scratch"]["turn"] = json!(self.turn);
        config["scratch"]["call_id"] = json!(id);
        config["scratch"]["index"] = json!(index);
        if config["scratch"]["kind"]!="run" {
            // Protected caller bindings are selected before invoking the tool.
            // Goal storage is never inferred from an executor-local pathname.
            if let Some(binding)=config["scratch"].as_object_mut(){binding.remove("owner");}
            if let Some(socket)=self.runtime.gate_sockets.get("goal_scratch") {
                config["goal_scratch_gate"]=json!({"socket_path":socket,
                    "adapter_binary":std::path::Path::new(path).with_file_name("mrc-runtime-invoke")});
            }
        }
        if name == "compare" && config.get("artifact_gate").is_none() {
            if let Some(socket) = self.runtime.gate_sockets.get("artifact") {
                config["artifact_gate"] = json!({"socket_path":socket,
                    "adapter_binary":std::path::Path::new(path).with_file_name("mrc-runtime-invoke")});
            }
        }
        Some(configs)
    }

    fn scratch_reader(&self, goal: bool) -> Option<ScratchReader> {
        let name = if goal { "goal_scratch_list" } else { "run_scratch_read" };
        let path = self.scratch_path(name)?;
        let registration = self.catalog.as_ref()?.registrations.iter().find(|r| r.description.name == name)?;
        let config = self.call_config(name, "", goal)?.remove(path)?;
        Some(ScratchReader {
            trace: self.trace_id, endpoint: self.endpoint.clone(), name,
            catalog: x::Catalog { registrations: vec![registration.clone()] },
            config: [(path.to_owned(),config)].into(), runtime: self.runtime.clone(),
            workdir: self.workdir.clone(), session_id: self.session_id.clone(),
            seconds: self.seconds, budget: self.budget(),
        })
    }

    async fn read_scratch(&mut self, goal: bool, cancel: &CancellationToken) -> Result<(), c::Failure> {
        let reader = self.scratch_reader(goal).ok_or_else(|| c::Failure::new("tool_request_invalid"))?;
        let (reply,id) = reader.invoke(cancel).await?;
        self.cancelled_execution_stopped = reply.cancel_work_stopped;
        self.scratch_view.update(goal, &scratch_output(reply, &id, reader.name)?)
    }

    fn budget(&self) -> Duration {
        Duration::from_secs(if self.seconds == 0 { 0 } else { self.seconds.saturating_mul(self.paths.len() as u64 + 1) + 30 })
    }
}
impl c::ToolHost for ExecuteEndpoint {
    fn received(&self) -> &[Value] { &self.responses }
    fn artifacts(&self) -> &[TurnArtifact] { &self.records }
    fn definitions(&self) -> Vec<t::ToolDefinition> {
        self.tools.clone()
    }
    async fn begin_turn(&mut self,turn:usize,_cancel:&CancellationToken)->Result<Vec<t::Message>,c::Failure> {
        self.turn=turn;
        Ok(vec![])
    }
    async fn discover(&mut self,cancel:&CancellationToken)->Result<Vec<t::Message>,c::Failure> {
        self.cancelled_execution_stopped = false;
        if self.paths.is_empty() {
            mrc_wire_session::run::check_tool_targets(&self.tool_targets,std::iter::empty())
                .map_err(|mismatch|tool_target_failure(self.trace_id,mismatch))?;
        }
        if self.paths.is_empty() && self.history_reader.is_some(){return Err(c::Failure::new("history_reader_missing"));}
        if self.paths.is_empty() {let _=self.live_scratch.set(None);return Ok(vec![]);}
        if self.catalog.is_some() {return Ok(vec![]);}
        let reply=execute_request(self.trace_id,&self.endpoint,x::Operation::Describe {catalog_only:false,
            capture:self.artifact.is_some(),paths:self.paths.clone(),timeout_seconds:self.seconds,
        },&self.output_targets,&self.tool_config,&self.runtime,self.workdir.as_deref(),self.session_id.as_deref(),self.budget(),cancel,&mut self.responses,self.artifact.as_ref()).await?;
        self.cancelled_execution_stopped = reply.cancel_work_stopped;
        if let Some(f)=reply.interruption {return Err(f);}
        if reply.value["status"]!="completed" {return Err({let mut f=failed_value(&reply.value);f.links.merge(reply.links.clone());f});}
        let d:x::Discovery=serde_json::from_value(reply.value["discovery"].clone()).map_err(|_|c::Failure::uncertain("execute_protocol_invalid"))?;
        mrc_wire_session::run::check_tool_targets(&self.tool_targets,d.catalog.registrations.iter().map(|r|&r.description))
            .map_err(|mismatch|tool_target_failure(self.trace_id,mismatch))?;
        if let Some((path,name,scope_bound))=&self.history_reader {
            let accepts_reference=|desc:&protocol::tools::Description|{
                let properties=&desc.parameters["properties"];
                &desc.name==name && properties["interaction_id"]["type"]=="string"
                    && (*scope_bound || properties.get("scope_id").is_some())
            };
            if !d.catalog.registrations.iter().any(|r|&r.path==path && accepts_reference(&r.description))
                || !d.descriptions.iter().any(accepts_reference){
                return Err(c::Failure::new("history_reader_missing"));
            }
        }
        // A custom profile may spell a tool path relatively. Discovery resolves
        // it in executor order and returns the actual path in each exchange.
        for (requested,exchange) in self.paths.iter().zip(&d.exchanges) {
            if requested.is_absolute() {continue;}
            let key=requested.to_str().ok_or_else(||c::Failure::new("tool_request_invalid"))?;
            if self.tool_config.get(key).is_some_and(|cfg|cfg["scratch"].is_object() || cfg["tmux"].is_object()) {
                let actual=exchange.executable.to_str().ok_or_else(||c::Failure::new("execute_protocol_invalid"))?;
                let config=self.tool_config.remove(key).expect("selected relative binding");
                if self.tool_config.insert(actual.into(),config).is_some(){return Err(c::Failure::new("tool_request_invalid"));}
            }
        }
        self.tools=d.descriptions.into_iter()
            .filter(|d| self.dynamic_reasoning || d.name != "set_reasoning_effort")
            .map(|d|t::ToolDefinition {name:d.name,description:d.description,parameters:d.parameters}).collect();
        self.bind_terminals(&d.catalog)?;
        self.catalog=Some(d.catalog);
        let _=self.live_scratch.set(self.scratch_reader(false));
        Ok(vec![])
    }
    async fn scratch(&mut self,cancel:&CancellationToken) -> Result<crate::scratch::Projection,c::Failure> {
        self.scratch_view.run_enabled=self.scratch_path("run_scratch_read").is_some();
        if !self.goal_index_loaded && !self.goal_index_unavailable && self.scratch_path("goal_scratch_list").is_some() {
            // The automatic index is optional context, not a tool-call result.
            // Never retain an old projection after an unsuccessful refresh.
            self.scratch_view.goal=None;
            self.scratch_view.goal_enabled=false;
            match self.read_scratch(true,cancel).await {
                Ok(())=>self.goal_index_loaded=true,
                Err(failure) if failure.code=="cancelled" || cancel.is_cancelled()=>return Err(failure),
                Err(failure)=>{
                    self.goal_index_unavailable=true;
                    let context=mrc_reporting::Reporter::new("mrc-run",env!("CARGO_PKG_VERSION"))
                        .context(Some(self.trace_id),None,Some("goal_scratch_index".into()));
                    let mut header=context.header(protocol::report::Level::Warning,protocol::report::Disposition::Observation,
                        "dependency_error","Goal Scratch index unavailable; omitted from context for this Run",
                        json!({"phase":"goal_scratch_index","dependency_code":failure.code,"effects_uncertain":failure.uncertain}).as_object().unwrap().clone())
                        .map_err(|_|c::Failure::new("output_delivery_failed"))?;
                    header.causes=Some(failure.links.causes);
                    header.dependencies=Some(failure.links.dependencies);
                    // This observation declares no caller-written attachments.
                    let _report=context.emit(header).map_err(|_|c::Failure::new("output_delivery_failed"))?;
                }
            }
        }
        if self.run_pad_dirty {
            self.read_scratch(false,cancel).await?;
            self.run_pad_dirty=false;
        }
        Ok(self.scratch_view.clone())
    }
    async fn prepare_calls(
        &mut self,
        calls: &[t::Call],
        _: &CancellationToken,
    ) -> Result<(), c::Failure> {
        let names: HashSet<_> = self.tools.iter().map(|t| t.name.as_str()).collect();
        for c in calls {
            if !names.contains(c.name.as_str()) {
                return Err(c::Failure::new("unknown_tool"));
            }
        }
        Ok(())
    }
    fn after_call(&mut self) -> Result<(), c::Failure> {
        match self.pending.take() {
            Some(f) => Err(f),
            None => Ok(()),
        }
    }
    async fn execute(
        &mut self,
        call: &t::Call,
        cancel: &CancellationToken,
    ) -> Result<Value, c::Failure> {
        self.cancelled_execution_stopped = false;
        // Arm before dispatch. A lost open reply can still leave a window.
        let opening=call.name=="terminal_open" && self.terminal_binding().is_some();
        let was_used=self.terminal_used;
        self.terminal_used |= opening;
        let overrides = self.call_config(&call.name,&call.id,false);
        let reply = execute_request(
            self.trace_id,
            &self.endpoint,
            x::Operation::Execute {
                capture:self.artifact.is_some(),
                paths: vec![],
                catalog: self.catalog.clone(),
                calls: vec![x::Call {
                    id: call.id.clone(),
                    name: call.name.clone(),
                    arguments: call.arguments.clone(),
                }],
                timeout_seconds: self.seconds,
            },
            &self.output_targets,
            overrides.as_ref().unwrap_or(&self.tool_config),
            &self.runtime,
            self.workdir.as_deref(),
            self.session_id.as_deref(),
            self.budget(),
            cancel,
            &mut self.responses,
            self.artifact.as_ref(),
        )
        .await?;
        self.cancelled_execution_stopped = reply.cancel_work_stopped;
        let invalid = || {
            reply
                .interruption
                .clone()
                .unwrap_or_else(|| c::Failure::uncertain("execute_protocol_invalid"))
        };
        let v = reply.value;

        let batch: x::Batch = match serde_json::from_value(v["batch"].clone()) {
            Ok(b) => b,
            Err(_) if v["status"] != "completed" => {
                return Err(reply.interruption.unwrap_or_else(|| {let mut f=failed_value(&v);f.links.merge(reply.links.clone());f}));
            }
            Err(_) => return Err(invalid()),
        };
        if batch.status != v["status"] {return Err(invalid());}
        if let Some(location)=v.get("location").filter(|v|!v.is_null()) {
            let location:a::Location=serde_json::from_value(location.clone()).map_err(|_|invalid())?;
            self.records.push(TurnArtifact {turn:self.turn,turn_id:format!("{}-t{:04}",self.run_id,self.turn),location,hints:Value::Null,calls:vec![]});
        }
        // Execute can reject its request before any tool exchange. This is a
        // reported endpoint failure, not a missing correlated success/uncertain effect.
        if batch.results.is_empty() && batch.failure.is_some() && v["status"] != "completed" {
            return Err(reply.interruption.unwrap_or_else(|| {let mut f=failed_value(&v);f.links.merge(reply.links.clone());f}));
        }
        if batch.results.len() != 1 {
            return Err(invalid());
        }
        let result = &batch.results[0];
        if result.id != call.id || result.name != call.name {
            return Err(invalid());
        }
        if let Some(record)=self.records.last_mut().filter(|r|r.turn==self.turn) {
            record.calls.push(json!({"id":result.id,"name":result.name,"status":result.status,"delivery":result.delivery}));
        }
        if result.status != "completed" || result.failure.is_some() {
            return Err(reply.interruption.unwrap_or_else(|| {let mut f=failed_value(&v);f.links.merge(reply.links.clone());f}));
        }
        let delivery=result.delivery.clone().ok_or_else(invalid)?;
        if let Some(f) = reply.interruption {
            self.pending = Some(f);
        } else if v["status"] != "completed" {
            self.pending = Some({let mut f=failed_value(&v);f.links.merge(reply.links.clone());f});
        } else if batch.failure.is_some() {
            self.pending = Some(c::Failure::uncertain("execute_protocol_invalid"));
        }
        if opening && delivery["output"]["unavailable"]==true { self.terminal_used=was_used; }
        if overrides.is_some() && self.pending.is_none() && delivery["output"]["id"].is_u64() {
            match call.name.as_str() {
                "run_scratch_write"|"run_scratch_revise"|"run_scratch_retire"|"run_progress_update" => self.run_pad_dirty=true,
                "goal_scratch_write"|"goal_scratch_revise"|"goal_scratch_retire" => self.goal_index_loaded=false,
                _ => {}
            }
        }
        Ok(delivery)
    }
}

#[cfg(test)]
#[path="../../../tests/support/error_isolation.rs"]
mod error_isolation;

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn empty_selection_keeps_named_family_failure_linked_to_reporting() {
        use crate::core_contract::ToolHost;
        if super::error_isolation::without_inherited_retention("execute_endpoint::tests::empty_selection_keeps_named_family_failure_linked_to_reporting"){return;}
        let mut host=ExecuteEndpoint::new("12345678-1234-4234-8234-123456789abc".parse().unwrap(),
            Endpoint{client:None,ssh:None,command:"/must-not-run".into(),args:vec![],discovery:None},vec![],vec![],None,5,"test".into());
        host.tool_targets.insert("exec".into(),mrc_wire_session::run::ToolAccess::Required);
        let failure=host.discover(&CancellationToken::new()).await.unwrap_err();
        assert_eq!(failure.code,"tool_family_missing");assert!(!failure.uncertain);
        assert!(!failure.links.causes.is_empty(),"missing-family detail must be linked, not discarded");
    }
    #[tokio::test]
    async fn dynamic_reasoning_controls_catalog_and_call_admission() {
        use crate::core_contract::ToolHost;
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("execute.py");
        std::fs::write(&script, r#"import json, sys
r = json.load(sys.stdin)
descriptions = [dict(version=1, name=name, description='Test tool', parameters={'type':'object'})
                for name in ['set_reasoning_effort', 'activity_inspect']]
catalog = dict(registrations=[dict(path='/test/tool', description=d) for d in descriptions])
print(json.dumps(dict(protocol='mrc-component', version=1, trace_id=r['trace_id'], request_id=r['request_id'],
 result=dict(result_complete=True, status='completed', discovery=dict(location=None, descriptions=descriptions,
 catalog=catalog, exchanges=[], failure=None)))))
"#).unwrap();
        for enabled in [true, false] {
            let mut host = ExecuteEndpoint::new(
                "12345678-1234-4234-8234-123456789abc".parse().unwrap(),
                Endpoint { client:None,ssh:None, command: "/usr/bin/python3".into(), args: vec![script.to_str().unwrap().into()], discovery: None },
                vec![], vec!["/test/tool".into()], None, 5, "test".into(),
            );
            host.configure(Default::default(), Default::default(), None, None, enabled);
            let cancel = CancellationToken::new();
            host.discover(&cancel).await.unwrap();
            assert_eq!(host.definitions().iter().any(|d| d.name == "set_reasoning_effort"), enabled);
            assert!(host.definitions().iter().any(|d| d.name == "activity_inspect"));
            let calls = [t::Call { id: "reason".into(), name: "set_reasoning_effort".into(), arguments: json!({"effort":"high"}) }];
            let admitted = host.prepare_calls(&calls, &cancel).await;
            if enabled { assert!(admitted.is_ok()); }
            else { assert_eq!(admitted.unwrap_err().code, "unknown_tool"); }
        }
    }
    #[test]
    fn artifact_index_uncertainty_survives_allocate_failure_conversion() {
        let failure = failed_value(&json!({"version":1,"status":"failed","index":{
            "status":"error", "failure":{"code":"index_failed","effects_uncertain":true},
            "exchange":null,"result":null,"error":null
        }}));
        assert_eq!(failure.code, "execute_protocol_invalid");
        assert!(failure.uncertain);
    }
    #[test]
    fn malformed_failures_preserve_uncertainty() {
        for payload in [
            json!({}),
            json!({"failure":{"code":"bad"}}),
            json!({"failure":{"code":"bad","effects_uncertain":"false"}}),
            json!({"failure":{"code":"","effects_uncertain":false}}),
            json!({"batch":{"failure":{"code":"bad","effects_uncertain":false}}}),
            json!({"index":{"failure":{"code":"bad","effects_uncertain":false}}}),
            json!({"discovery":{"failure":{"code":"bad","effects_uncertain":false}}}),
        ] {
            for status in ["failed", "cancelled"] {
                let mut value = payload.clone();
                value["version"] = json!(1);
                value["status"] = json!(status);
                let failure = failed_value(&value);
                assert_eq!(failure.code, "execute_protocol_invalid", "{value}");
                assert!(failure.uncertain);
            }
        }
    }
    #[tokio::test]
    async fn execution_workdir_and_optional_session_reach_describe_and_execute_unchanged() {
        let script=r#"import json,sys
r=json.load(sys.stdin)
assert r['config']['workdir']=='/remote-only/project'
if len(sys.argv)>1:
 assert r['config']['session_id']==sys.argv[1]
else:
 assert 'session_id' not in r['config']
p=dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r['request_id'],result=dict(status='failed',result_complete=False,failure=dict(code='tool_failed',effects_uncertain=False)))
e=dict(protocol='mrc-message',version=2,record='report',report_id=str(__import__('uuid').uuid4()),instance_id=str(__import__('uuid').uuid4()),component_version='test',facts_version=1,facts=dict(),disposition='terminal',trace_id=r['trace_id'],request_id=r['request_id'],timestamp_ms=1,component='mrc-execute',level='error',outcome='failed',code='tool_failed',message='Fixture failure')
print(json.dumps(p));print(json.dumps(e),file=sys.stderr);sys.exit(1)
"#;
        for session_id in [None,Some("execution-session-not-a-goal")] {
            let mut args=vec!["-c".into(),script.into()];
            if let Some(id)=session_id {args.push(id.into());}
            let endpoint=Endpoint{client:None,ssh:None, discovery:None,command:"/usr/bin/python3".into(),args};
            for operation in [
                x::Operation::Describe{catalog_only:false,capture:false,paths:vec![],timeout_seconds:1},
                x::Operation::Execute{capture:false,paths:vec![],catalog:None,calls:vec![],timeout_seconds:1},
            ] {
                let mut evidence=vec![];
                let reply=execute_request("12345678-1234-4234-8234-123456789abc".parse().unwrap(),&endpoint,operation,
                    &[],&Default::default(),&Default::default(),Some("/remote-only/project"),session_id,Duration::from_secs(2),
                    &CancellationToken::new(),&mut evidence,None).await.unwrap_or_else(|_|panic!("execution context was not forwarded"));
                assert_eq!(reply.value["status"],"failed");
            }
        }
    }
    #[tokio::test]
    async fn missing_product_preserves_valid_execute_failure() {
        if error_isolation::without_inherited_retention("execute_endpoint::tests::missing_product_preserves_valid_execute_failure") { return; }
        for (stdout, outcome, exit, expected, uncertain) in [
            ("", "delivery_failed", "3", "execute_failed", true),
            ("{", "delivery_failed", "3", "execute_failed", true),
            ("", "failed", "3", "execute_protocol_invalid", true),
            ("", "rejected", "2", "execute_failed", false),
            ("{", "failed", "1", "execute_protocol_invalid", true),
            ("", "failed", "0", "execute_protocol_invalid", true),
        ] {
            let script = r#"import json, sys, uuid
r = json.load(sys.stdin)
sys.stdout.write(sys.argv[1])
print(json.dumps(dict(protocol='mrc-message', version=2, record='report',
 report_id=sys.argv[4], instance_id=str(uuid.uuid4()),
 component='mrc-execute', component_version='test', trace_id=r['trace_id'],
 request_id=r['request_id'], timestamp_ms=1, level='error', disposition='terminal',
 code='output_delivery_failed', message='Delivery failed', facts_version=1,
 facts={}, outcome=sys.argv[2])), file=sys.stderr)
sys.exit(int(sys.argv[3]))"#;
            let report_id = mrc_reporting::fresh_id();
            let endpoint = Endpoint { client:None, ssh:None, discovery:None,
                command:"/usr/bin/python3".into(), args:vec!["-c".into(), script.into(), stdout.into(), outcome.into(), exit.into(), report_id.clone()] };
            let mut evidence = vec![];
            let failure = execute_request("12345678-1234-4234-8234-123456789abc".parse().unwrap(),
                &endpoint, x::Operation::Describe {catalog_only:false,capture:false, paths:vec![], timeout_seconds:1},
                &[], &Default::default(), &Default::default(), None, None, Duration::from_secs(2),
                &CancellationToken::new(), &mut evidence, None).await.err().unwrap();
            assert_eq!(failure.code, expected);
            assert_eq!(failure.uncertain, uncertain);
            assert!(failure.links.causes.contains(&report_id));
        }
    }
    #[test]
    fn valid_endpoint_failure_preserves_reported_certainty() {
        for uncertain in [false, true] {
            let failure = failed_value(&json!({"version":1,"status":"failed",
                "failure":{"code":"input_invalid","effects_uncertain":uncertain}}));
            assert_eq!(failure.code, "execute_failed");
            assert_eq!(failure.uncertain, uncertain);
        }
    }
    #[tokio::test]
    async fn contradictory_product_and_error_cannot_confirm_cancellation() {
        for (status,outcome,exit,valid) in [
            ("cancelled","failed",1,false), ("failed","cancelled",1,false),
            ("limit","failed",1,false), ("cancelled","cancelled",2,false),
            ("cancelled","cancelled",1,true), ("limit","limit",1,true),
            ("cancelled","delivery_failed",3,true),
        ] {
            let script=format!(r#"import json,sys
r=json.load(sys.stdin)
p={{'trace_id':r['trace_id'],'protocol':'mrc-component','version':1,'request_id':r['request_id'],'result':{{'status':'{status}','result_complete':False,'failure':{{'code':'tool_failed','effects_uncertain':False}}}}}}
e={{'trace_id':r['trace_id'],'timestamp_ms':1,'protocol':'mrc-message','version':2,'record':'report','report_id':str(__import__('uuid').uuid4()),'instance_id':str(__import__('uuid').uuid4()),'component_version':'test','facts_version':1,'facts':dict(),'disposition':'terminal','component':'mrc-execute','request_id':r['request_id'],'level':'error','outcome':'{outcome}','code':'tool_failed','message':'Original failure'}}
print(json.dumps(p));print(json.dumps(e),file=sys.stderr);sys.exit({exit})"#);
            let endpoint=Endpoint {client:None,ssh:None, discovery:None,command:"/usr/bin/python3".into(),args:vec!["-c".into(),script]};
            let mut evidence=vec![];
            let reply=execute_request("12345678-1234-4234-8234-123456789abc".parse().unwrap(),&endpoint,
                x::Operation::Describe {catalog_only:false,capture:false,paths:vec![],timeout_seconds:1},
                &[],&std::collections::BTreeMap::new(),&Default::default(),None,None,Duration::from_secs(2),
                &CancellationToken::new(),&mut evidence,None).await;
            if valid {
                let reply=reply.unwrap_or_else(|_|panic!("valid {status}/{outcome}/{exit} rejected"));
                if exit==3 {assert!(reply.interruption.unwrap().uncertain);}
                else {assert!(reply.interruption.is_none());assert_eq!(reply.value["status"],status);}
            } else {
                let failure=reply.err().expect("contradictory settlement accepted");
                assert_eq!(failure.code,"execute_protocol_invalid");assert!(failure.uncertain);
            }
            assert_eq!(evidence[0]["observation"]["terminal_summary"]["code"],"tool_failed");
            assert!(!evidence[0].to_string().contains("Original failure"));
            assert!(evidence[0].get("records").is_none());
        }
    }
    #[tokio::test]
    async fn common_response_delivery_exit_and_settlement_are_validated() {
        for (exit,uncertain,wrong_trace,expected) in [(1,false,false,"execute_failed"),(1,true,false,"execute_failed"),(0,false,false,"execute_protocol_invalid"),(1,false,true,"execute_protocol_invalid")] {
            let script=format!(r#"import json,sys
r=json.load(sys.stdin)
f={{'code':'tool_failed','effects_uncertain':{}}}
p={{'trace_id':r['trace_id'],'protocol':'mrc-component','version':1,'request_id':r['request_id'],'result':{{'status':'failed','result_complete':False,'failure':f}}}}
e={{'trace_id':r['trace_id'],'timestamp_ms':1,'protocol':'mrc-message','version':2,'record':'report','report_id':str(__import__('uuid').uuid4()),'instance_id':str(__import__('uuid').uuid4()),'component_version':'test','facts_version':1,'facts':dict(),'disposition':'terminal','component':'mrc-execute','request_id':r['request_id'],'level':'error','outcome':'failed','code':'tool_failed','message':'Failed'}}
if f['effects_uncertain']:e['settlement']='uncertain'
if {wrong_trace}:p['trace_id']='aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa'
print(json.dumps(p));print(json.dumps(e),file=sys.stderr);sys.exit({exit})"#,if uncertain {"True"}else{"False"},wrong_trace=if wrong_trace {"True"}else{"False"});
            let endpoint=Endpoint {client:None,ssh:None, discovery:None,command:"/usr/bin/python3".into(),args:vec!["-c".into(),script]};
            let mut evidence=vec![];
            let reply=execute_request("12345678-1234-4234-8234-123456789abc".parse().unwrap(),&endpoint,x::Operation::Describe {catalog_only:false,capture:false,paths:vec![],timeout_seconds:1},&[],&std::collections::BTreeMap::new(),&Default::default(),None,None,Duration::from_secs(2),&CancellationToken::new(),&mut evidence,None).await;
            let f=match reply {Ok(r)=>failed_value(&r.value),Err(f)=>f};
            assert_eq!(f.code,expected);assert_eq!(f.uncertain,uncertain||exit==0||wrong_trace);
            assert_eq!(evidence.len(),1);
        }
    }
}
