//! Owning discovery/routing and sequential invocation, independent of model/turn policy.
use crate::{contract::*, observation::Event, subprocess, capture};
use base64::{Engine, engine::general_purpose::STANDARD};
use protocol::tools::Request;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::{Path,PathBuf},
    time::Duration,
};
use tokio_util::sync::CancellationToken;
/// Core execution state. Request paths, timeouts and calls must have passed Input
/// normalization; dependency descriptions and retained IDs are checked here.
pub struct Host {
    trace_id: protocol::correlation::TraceId,
    registered: BTreeMap<String, (PathBuf, Description)>,
    location: Option<std::path::PathBuf>,
    call_ids: HashSet<String>,
    timeout: Duration,
    tool_config: BTreeMap<PathBuf, Value>,
    workdir: Option<String>,
    session_id: Option<String>,
    runtime: protocol::interfaces::runtime_gate::Routes,
    output_targets: Vec<protocol::output::Target>,
}
use crate::definitions::{
    TOOL_DISCOVERY_OUTPUT_BYTES, TOOL_OUTPUT_BYTES, TOOL_REQUEST_BYTES,
};
fn valid_description(d: &Description) -> bool {
    protocol::validation::Validate::validate(d).is_ok()
}
impl Host {
    pub async fn discover(
        trace_id: protocol::correlation::TraceId,
        paths: Vec<PathBuf>,
        timeout: Duration,
        capture: Option<&Path>,
        output_targets: Vec<protocol::output::Target>,
        cancel: &CancellationToken,
    ) -> Result<(Self, Discovery), Box<Discovery>> {
        let mut discovery = Discovery {

            descriptions: vec![],
            catalog: Catalog {registrations:vec![]},
            exchanges: vec![],
            failure: None,
        };
        if cancel.is_cancelled() {
            discovery.failure = Some(Failure::new("cancelled"));
            return Err(Box::new(discovery));
        }
        let location=capture.map(Path::to_path_buf);
        let mut registered = BTreeMap::new();
        for path in paths {
            // Resolve once on the execution host, never relative to the tool's command cwd.
            let path = if path.is_absolute() {
                path
            } else {
                match std::env::current_dir() {
                    Ok(cwd) => cwd.join(path),
                    Err(error) => {
                        discovery.failure = Some(capture::native_failure(&mrc_reporting::Reporter::new("mrc-execute",env!("CARGO_PKG_VERSION")).context(Some(trace_id),None,None),"input_invalid","resolve_executable_directory",Some(&path),&error,false));
                        return Err(Box::new(discovery));
                    }
                }
            };
            // Missing executables still get a captured discovery request and an
            // explicit unspawned process outcome; no path lookup through PATH.
            let path = path;
            let dir = match location
                .as_ref()
                .map(|l| capture::reserve(&l.join("discovery"),trace_id))
                .transpose()
            {
                Ok(dir) => dir,
                Err(f) => {
                    discovery.failure = Some(f);
                    return Err(Box::new(discovery));
                }
            };
            let request_id=mrc_reporting::fresh_id();
            let mut discovery_request=json!({"protocol":"mrc-component","version":1,"trace_id":trace_id,"request_id":request_id,"operation":"describe_tools","input":{},"config":{}});
            discovery_request["output_targets"]=json!(output_targets);
            let mut exchange = subprocess::invoke(
                &path,
                &["invoke"],
                serde_json::to_vec(&discovery_request).unwrap().into_iter().chain(*b"\n").collect(),
                dir.as_deref(),
                timeout,
                TOOL_DISCOVERY_OUTPUT_BYTES,
                cancel,
            )
            .await;
            let description = if exchange.failure.is_none() {
                if exchange.process.exit_code != Some(0) || !matches!(crate::reply::records(exchange.observed_reports.as_ref(),Some(&request_id), trace_id),Ok((None,false))) {
                    exchange.failure = Some(Failure::new("tool_discovery_failed"));
                    None
                } else {
                    let raw = STANDARD
                        .decode(&exchange.stdout_base64)
                        .expect("transport base64");
                    let parsed=(||->Result<Vec<Description>,protocol::codec::DecodeError>{
                        let response=crate::reply::decode(&raw)?;
                        if response.trace_id!=trace_id || response.request_id.as_deref()!=Some(&request_id) || response.result.get("result_complete").is_some(){return Err(protocol::codec::DecodeError::Validation(protocol::validation::Invalid("tool discovery correlation or result shape mismatch")));}
                        let tools=response.result.get("tools").ok_or(protocol::codec::DecodeError::Validation(protocol::validation::Invalid("tool discovery omits tools")))?;
                        let tools:Vec<Description>=serde_json::from_value(tools.clone()).map_err(protocol::codec::DecodeError::Shape)?;
                        if tools.is_empty() || !tools.iter().all(valid_description){return Err(protocol::codec::DecodeError::Validation(protocol::validation::Invalid("invalid or empty tool description")));}Ok(tools)
                    })();
                    match parsed {Ok(tools)=>Some(tools),Err(error)=>{exchange.failure=Some(rejected_product("tool_description_invalid",&exchange,&raw,&error,trace_id));None}}

                }
            } else { None };
            if let Some(tools)=description {
                for d in tools {
                    if registered.contains_key(&d.name) {exchange.failure=Some(Failure::new("duplicate_tool_name"));break;}
                    registered.insert(d.name.clone(),(path.clone(),d));
                }
                discovery.descriptions=registered.values().map(|(_,d)|d.clone()).collect();
            }
            subprocess::persist(&mut exchange);
            let failure = exchange.failure.clone();
            discovery.exchanges.push(exchange);
            if let Some(f) = failure {
                discovery.failure = Some(f);
                return Err(Box::new(discovery));
            }
        }
        discovery.descriptions = registered.values().map(|(_, d)| d.clone()).collect();
        discovery.catalog = Catalog {registrations: registered.values().map(|(path,description)|Registration {path:path.clone(),description:description.clone()}).collect()};
        Ok((
            Self {
                trace_id,
                registered,
                timeout,
                location,
                call_ids: HashSet::new(),
                tool_config:BTreeMap::new(),runtime:Default::default(),workdir:None,session_id:None,output_targets,
            },
            discovery,
        ))
    }
    /// Reuse an explicit discovery product without re-running tool discovery.
    pub async fn from_catalog(trace_id: protocol::correlation::TraceId, catalog: Catalog,
        timeout: Duration, capture: Option<&Path>,
        output_targets: Vec<protocol::output::Target>, _cancel: &CancellationToken,
    ) -> Result<(Self, Discovery), Box<Discovery>> {
        let d=Discovery {descriptions:catalog.registrations.iter().map(|r|r.description.clone()).collect(),catalog:catalog.clone(),exchanges:vec![],failure:None};
        let location=capture.map(Path::to_path_buf);
        let registered=catalog.registrations.into_iter().map(|r|(r.description.name.clone(),(r.path,r.description))).collect();
        Ok((Self {trace_id,registered,location,call_ids:HashSet::new(),timeout,tool_config:BTreeMap::new(),runtime:Default::default(),workdir:None,session_id:None,output_targets},d))
    }
    pub fn configure(&mut self, configs: BTreeMap<String,Value>, runtime: protocol::interfaces::runtime_gate::Routes, workdir: Option<String>, session_id: Option<String>) -> Result<(), Failure> {
        if let Some(path)=&workdir {protocol::interfaces::invocation::absolute(path).map_err(|_|Failure::new("input_invalid"))?;}
        if let Some(id)=&session_id {protocol::interfaces::state::identifier(id).map_err(|_|Failure::new("input_invalid"))?;}
        self.workdir=workdir;
        self.session_id=session_id;
        for (_,d) in self.registered.values() {
            if d.runtime_target.as_ref().is_some_and(|t| !runtime.gate_sockets.contains_key(t)) {return Err(Failure::new("runtime_route_missing"));}
        }
        self.runtime=runtime;
        for (path,value) in configs {
            let path=PathBuf::from(path); let path=if path.is_absolute(){path}else{std::env::current_dir().expect("discovery cwd").join(path)};
            self.tool_config.insert(path,value);
        }
        Ok(())
    }
    pub fn descriptions(&self) -> Vec<Description> {
        self.registered.values().map(|(_, d)| d.clone()).collect()
    }
    pub fn location(&self) -> Option<&PathBuf> {
        self.location.as_ref()
    }
    /// Validate the entire supplied batch, including retained call IDs, before any invocation.
    fn prepare(&self, calls: &[Call]) -> Result<Vec<Vec<u8>>, Failure> {
        let mut seen = self.call_ids.clone();
        calls
            .iter()
            .map(|call| {
                // Input established batch uniqueness. Here check newly observed
                // IDs from this Host and its retained workspace only.
                if call.id.is_empty() || !seen.insert(call.id.clone()) {
                    return Err(Failure::new("duplicate_or_empty_call_id"));
                }
                if !self.registered.contains_key(&call.name) {
                    return Err(Failure::new("unknown_tool"));
                }
                let raw = serde_json::to_vec(&Request { mailbox:None,
                    trace_id: self.trace_id,
                    protocol: protocol::component::ComponentProtocol::Component, version: 1,
                    operation: call.name.clone(), input: call.arguments.clone(),
                    request_id: Some(mrc_reporting::fresh_id()), output_targets:self.output_targets.clone(), result_delivery:Default::default(),
                    config: {
                        let (path,description)=&self.registered[&call.name];
                        let mut config=self.tool_config.get(path).cloned().unwrap_or_else(||json!({}));
                        if let (Some(path),Some(key))=(&self.workdir,&description.working_directory_config) {
                            bind_config(&mut config,key,json!(path))?;
                        }
                        if let (Some(id),Some(key))=(&self.session_id,&description.host_session_config) {
                            bind_config(&mut config,key,json!(id))?;
                        }
                        if let Some(target)=&description.runtime_target {
                            let socket_path=self.runtime.gate_sockets.get(target).ok_or_else(||Failure::new("runtime_route_missing"))?;
                            let adapter=std::env::current_exe().map_err(|_|Failure::new("runtime_route_missing"))?.with_file_name("mrc-runtime-invoke");
                            config["runtime_gate"]=json!(protocol::interfaces::runtime_gate::Binding{adapter_binary:adapter,socket_path:socket_path.clone()});
                        }
                        if description.capture_directory && let Some(l)=&self.location {
                            config["capture_directory"]=json!(l.join("tool-calls").join(capture::MAX_SLOT.to_string()).join("output"));
                        }
                        config
                    },
                })
                .map_err(|_| Failure::new("tool_request_invalid"))?;
                if raw.len() > TOOL_REQUEST_BYTES {
                    return Err(Failure::new("tool_request_limit"));
                }
                Ok(raw)
            })
            .collect()
    }
    /// Stops on first failure. Completed results retain input order and IDs; never retries.
    pub async fn execute(
        &mut self,
        calls: &[Call],
        cancel: &CancellationToken,
        mut observer: Option<&mut dyn FnMut(Event)>,
    ) -> Batch {
        let mut call_events = None;
        let prepared = self.prepare(calls);
        let mut results = vec![];
        let mut failure = if cancel.is_cancelled() {
            Some(Failure::new("cancelled"))
        } else {
            None
        };
        match prepared {
            Err(f) => failure = Some(f),
            Ok(inputs) if failure.is_none() => {
                for (offset, (call, input)) in calls.iter().zip(inputs).enumerate() {
                    if cancel.is_cancelled() {
                        failure = Some(Failure::new("cancelled"));
                        break;
                    }
                    let dir = match self
                        .location
                        .as_ref()
                        .map(|l| capture::reserve(&l.join("tool-calls"),self.trace_id))
                        .transpose()
                    {
                        Ok(dir) => dir,
                        Err(f) => {
                            failure = Some(f);
                            break;
                        }
                    };
                    let mut input = if let Some(dir) = &dir {
                        let output_dir = dir.join("output");
                        if fs::create_dir(&output_dir).is_err() {
                            failure = Some(Failure::new("evidence_capture_failed"));
                            break;
                        }
                        let mut request: Request =
                            serde_json::from_slice(&input).expect("preflight request");
                        if self.registered[&call.name].1.capture_directory { request.config["capture_directory"] = json!(output_dir); }
                        let raw = serde_json::to_vec(&request).expect("request serialization");
                        assert!(
                            raw.len() <= TOOL_DISCOVERY_OUTPUT_BYTES,
                            "reserved capture path exceeded the preflight upper bound"
                        );
                        raw
                    } else {
                        input
                    };
                    let invocation:Request=serde_json::from_slice(&input).expect("preflight request");
                    let request_id=invocation.request_id.expect("fresh preflight request identity");
                    input.push(b'\n');
                    let (path, _) = self
                        .registered
                        .get(&call.name)
                        .expect("preflight registration");
                    self.call_ids.insert(call.id.clone());
                    if let Some(publish) = observer.as_mut() {
                        publish(Event::ToolStarted {
                            call_index: offset + 1,
                        });
                    }
                    if call_events.is_none() {
                        call_events = crate::tool_events::connect(&self.output_targets, self.trace_id);
                    }
                    if let Some(events) = &call_events {
                        events.emit_surface(protocol::output::Kind::Data, "tool.call", &json!({
                            "event":"dispatched", "request_id":call.id, "name":call.name,
                            "arguments":call.arguments
                        }));
                    }
                    let mut exchange = subprocess::invoke(
                        path,
                        &["invoke"],
                        input,
                        dir.as_deref(),
                        self.timeout,
                        TOOL_OUTPUT_BYTES,
                        cancel,
                    )
                    .await;
                    // Keep a valid protocol response even on transport interruption/persistence failure.
                    let raw = STANDARD
                        .decode(&exchange.stdout_base64)
                        .expect("transport base64");
                    let parsed=crate::reply::decode(&raw).and_then(|response|{
                        if response.trace_id==self.trace_id && response.request_id.as_deref()==Some(&request_id){Ok(response)}else{Err(protocol::codec::DecodeError::Validation(protocol::validation::Invalid("tool product correlation mismatch")))}
                    });
                    let response=match parsed {Ok(response)=>Some(response),Err(error)=>{
                        if !raw.is_empty(){let failure=rejected_product("tool_response_invalid",&exchange,&raw,&error,self.trace_id);if exchange.failure.is_none(){exchange.failure=Some(failure);}}
                        None
                    }};
                    let mut status = "failed".to_string();
                    if exchange.failure.is_none() {
                                exchange.failure=match crate::reply::records(exchange.observed_reports.as_ref(),Some(&request_id), self.trace_id) {
                            Err(())=>Some(Failure::uncertain("tool_diagnostics_unstructured")),
                            Ok((terminal,_uncertain))=> {
                                if (!raw.is_empty() && response.is_none()) || !protocol::message::outcome_matches_exit(exchange.process.exit_code, terminal) {
                                    Some(Failure::uncertain("tool_response_invalid"))
                                } else if response.is_some() {
                                    // A delivered tool product is opaque operation data.
                                    // Tool outcomes (including limits/cancellation and partial
                                    // results) do not fail Execute or stop the batch.
                                    status = "completed".into();
                                    None
                                } else {
                                    Some(Failure::uncertain("tool_response_invalid"))
                                }
                            }
                        };
                    }
                    subprocess::persist(&mut exchange);
                    if let Some(f) = &exchange.failure {
                        status = f.status().into();
                    }
                    let f = exchange.failure.clone();
                    if let Some(events) = &call_events {
                        events.emit_surface(protocol::output::Kind::Data, "tool.call", &json!({
                            "event":"completed", "request_id":call.id, "name":call.name,
                            "status":status, "process_settled":exchange.process.settled,
                            "effects_uncertain":f.as_ref().is_some_and(|f| f.effects_uncertain)
                        }));
                    }
                    if let Some(publish) = observer.as_mut() {
                        publish(Event::ToolFinished {
                            call_index: offset + 1,
                            status: f.as_ref().map_or("completed", Failure::status),
                            settled: exchange.process.settled,
                            effects_uncertain: f.as_ref().is_some_and(|f| f.effects_uncertain),
                        });
                    }
                    results.push(CallResult {
                        id: call.id.clone(),
                        name: call.name.clone(),
                        status,
                        delivery: None,
                        response: response.and_then(|r| serde_json::to_value(r).ok()),
                        exchange,
                        failure: f.clone(),
                    });
                    if f.is_some() {
                        failure = f;
                        break;
                    }
                }
            }
            Ok(_) => {}
        }
        for result in &mut results {
            if result.status == "completed" && result.failure.is_none() {
                result.delivery=Some(serde_json::json!({"output":result.response.as_ref().expect("completed response")["result"],"reference":null}));
            }
        }
        let status = match &failure {
            None => "completed",
            Some(f) => f.status(),
        }
        .into();
        Batch {
            status,
            results,
            failure,
        }
    }
}

/// Apply a validated metadata path without discarding sibling configuration or
/// coercing a caller's scalar/array into an object. Missing objects are created.
fn bind_config(config: &mut Value, path: &str, value: Value) -> Result<(), Failure> {
    let mut object = config.as_object_mut().ok_or_else(||Failure::new("tool_request_invalid"))?;
    let mut keys = path.split('.').peekable();
    while let Some(key) = keys.next() {
        if keys.peek().is_none() {
            object.insert(key.into(), value);
            return Ok(());
        }
        object = object.entry(key).or_insert_with(||json!({})).as_object_mut()
            .ok_or_else(||Failure::new("tool_request_invalid"))?;
    }
    unreachable!("validated config binding path")
}

fn rejected_product(code:&str,exchange:&Exchange,bytes:&[u8],error:&protocol::codec::DecodeError,trace:protocol::TraceId)->Failure {
 let context=mrc_reporting::Reporter::new("mrc-execute",env!("CARGO_PKG_VERSION")).context(Some(trace),None,None);
 let mut failure=Failure::uncertain(code);
 if let Some(summary)=&exchange.observed_reports {
  let ended_by=if exchange.stdout_truncated {protocol::report::EndedBy::SourceLimit}else if exchange.process.stdout_eof {protocol::report::EndedBy::Eof}else{protocol::report::EndedBy::Unavailable};
  let report=context.rejected_product(summary.observation_ref.clone(),error,Some((bytes,ended_by)));
  failure.details=Some(json!({"causes":report.ok().into_iter().collect::<Vec<_>>(),"dependencies":[summary.observation_ref]}));
 }
 failure
}
