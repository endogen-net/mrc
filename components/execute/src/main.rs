//! One bounded newline-framed invocation; stdout is JSON only, stderr is diagnostics.
use protocol::message::{ErrorCode, ErrorOutcome};
use mrc_execute::{
    Host, records,
    contract::*,
    definitions,
    observation::{self, Connection, Event},
    capture,
    output::Response,
};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    signal::unix::{SignalKind, signal},
};
use tokio_util::sync::CancellationToken;
async fn perform(
    request: Request, cancel: &CancellationToken, observer: &mut Option<Connection>,
) -> Result<Value, Failure> {
    if cancel.is_cancelled() { return Err(Failure::new("cancelled")); }
    let (enabled,paths,catalog,calls,timeout_seconds,catalog_only) = match request.operation {
        Operation::Describe {capture,paths,timeout_seconds,catalog_only} => (capture,paths,None,None,timeout_seconds,catalog_only),
        Operation::Execute {capture,paths,catalog,calls,timeout_seconds} => (capture,paths,catalog,Some(calls),timeout_seconds,false),
    };
    let scratch=enabled.then(||capture::Scratch::new(mrc_reporting::Reporter::new("mrc-execute",env!("CARGO_PKG_VERSION")).context(Some(request.trace_id),request.request_id.clone(),None))).transpose()?;
    let directory=scratch.as_ref().map(|s|s.path());
    let result = async {
        let timeout = Duration::from_secs(timeout_seconds);
        let prepared = match catalog {
            Some(catalog) => Ok((Host::from_catalog(
                request.trace_id, catalog, timeout, directory, request.output_targets,
            ), None)),
            None => Host::discover(request.trace_id, paths, timeout, directory, request.output_targets, cancel)
                .await.map(|(host, discovery)| (host, Some(discovery))),
        };
        let mut result = match prepared {
            Ok((mut host, discovery)) => {
                if !catalog_only {
                    host.configure(request.tool_config, request.runtime, request.workdir, request.session_id)?;
                }
                let mut result = json!({});
                if let Some(discovery) = discovery {
                    result["discovery"] = json!(discovery);
                }
                if let Some(calls) = calls {
                    let mut publish = |event| { if let Some(c) = observer.as_mut() { c.publish(&event); } };
                    result["batch"] = json!(host.execute(&calls, cancel, Some(&mut publish)).await);
                }
                result
            }
            Err(discovery) => json!({"discovery":discovery}),
        };
        if let Some(scratch) = &scratch {
            // Transfer only owned exchange files, never arbitrary tool-created trees.
            capture::transfer(scratch.path(), &result, request.trace_id, request.request_id.clone()).await?;
            capture::relative_evidence(&mut result, scratch.path());
        }
        Ok(result)
    }.await;
    match scratch { Some(scratch)=>scratch.finish(result), None=>result }
}
enum Invocation { Operational, Help, Version, Discovery }
fn invocation() -> Result<Invocation, Failure> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match args.iter().map(|s| s.to_str()).collect::<Vec<_>>().as_slice() {
        [Some("invoke")] => Ok(Invocation::Operational),
        [Some("describe"), Some("--json")] => Ok(Invocation::Discovery),
        [Some("--help" | "-h")] => Ok(Invocation::Help),
        [Some("--version" | "-V")] => Ok(Invocation::Version),
        _ => Err(Failure::new("invalid_cli")),
    }
}
async fn read_frame(cancel: &CancellationToken) -> Result<Vec<u8>, Failure> {
    let mut raw = vec![];
    let mut stdin = BufReader::new(tokio::io::stdin());
    loop {
        let available = tokio::select! {
            r = stdin.fill_buf() => r.map_err(|error| {let mut f=Failure::new("input_read_failed");f.details=Some(Value::Object(mrc_reporting::io_facts(&error)));f})?,
            _ = cancel.cancelled() => return Err(Failure::new("cancelled")),
        };
        if available.is_empty() { return Err(Failure::new("input_incomplete")); }
        let newline = available.iter().position(|b| *b == b'\n');
        let count = newline.unwrap_or(available.len());
        if raw.len() as u64 + count as u64 > definitions::MAX_INPUT_BYTES {
            return Err(Failure::new("input_limit"));
        }
        raw.extend_from_slice(&available[..count]);
        stdin.consume(count + usize::from(newline.is_some()));
        if newline.is_some() { return Ok(raw); }
    }
}
fn deliver_static(bytes: &[u8]) -> std::process::ExitCode {
    match records::deliver(1,bytes) {Ok(())=>std::process::ExitCode::SUCCESS,Err(error)=>{let _=records::Records::new().error(ErrorCode::OutputDeliveryFailed,mrc_execute::output::failure_message("output_delivery_failed"),ErrorOutcome::DeliveryFailed,false,Some(Value::Object(mrc_reporting::io_facts(&error))));std::process::ExitCode::from(3)}}
}
fn main() -> std::process::ExitCode {
 if let Err(code)=mrc_invocation::observation::initialize("mrc-execute",env!("CARGO_PKG_VERSION")){std::process::exit(code);}

 let code=entry();if mrc_reporting::delivery_failed(){std::process::ExitCode::from(3)}else{code}
}
fn entry() -> std::process::ExitCode {
    let cli = match invocation() {
        Ok(Invocation::Discovery) => {
            let mut bytes=serde_json::to_vec(&definitions::discovery()).expect("static discovery");
            bytes.push(b'\n');
            return deliver_static(&bytes);
        }
        Err(f) => {
            // Invalid invocation syntax is non-operational as well.
            return std::process::ExitCode::from(if records::Records::new().error(f.code.parse().expect("defined wire error code"),mrc_execute::output::failure_message(&f.code),ErrorOutcome::Rejected,false,None).is_ok() {2}else{3});
        }
        Ok(Invocation::Help) => {
            return deliver_static(b"usage: mrc-execute invoke | describe --json | --help | --version\nOne bounded newline-terminated JSON request; product on stdout, structured records on stderr.\n");
        }
        Ok(Invocation::Version) => {
            return deliver_static(format!("mrc-execute {}\n",env!("CARGO_PKG_VERSION")).as_bytes());
        }
        other => other,
    };
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap_or_else(|error|startup_failure("runtime",error))
        .block_on(operational(cli))
}
fn startup_failure(phase:&str,error:std::io::Error)->!{
 let context=mrc_reporting::Reporter::new("mrc-execute",env!("CARGO_PKG_VERSION")).context(None,None,None);
 let mut facts=mrc_reporting::io_facts(&error);facts.insert("phase".into(),phase.into());
 let report=context.error("startup_failed","Execute startup failed",facts,Some(ErrorOutcome::Failed),false);std::process::exit(if report.is_ok()&&!mrc_reporting::delivery_failed(){1}else{3});
}
async fn operational(cli: Result<Invocation, Failure>) -> std::process::ExitCode {
    let cancel = CancellationToken::new();
    let mut term = signal(SignalKind::terminate()).unwrap_or_else(|error|startup_failure("SIGTERM_listener",error));
    let mut int = signal(SignalKind::interrupt()).unwrap_or_else(|error|startup_failure("SIGINT_listener",error));
    let c = cancel.clone();
    tokio::spawn(async move {
        tokio::select! { _=term.recv()=>{}, _=int.recv()=>{} };
        c.cancel();
    });
    // Descriptor remains owned here through stdout publication and all exits.
    let mut observer = None;
    let mut records=records::Records::new();
    let mut rejected=false;
    let mut request_id = None;
    let mut storage_selected = false;
    let result = match cli {
        Err(f) => Err(f),
        Ok(Invocation::Operational) => {
            let raw = match read_frame(&cancel).await {
                Ok(raw) => raw,
                Err(f) => {
                    let outcome=if f.code=="cancelled" {ErrorOutcome::Cancelled}else if f.code=="input_read_failed" {ErrorOutcome::Failed}else{ErrorOutcome::Rejected};
                    return std::process::ExitCode::from(if records.error(f.code.parse().expect("defined wire error code"),mrc_execute::output::failure_message(&f.code),outcome,false,f.details).is_ok() {if outcome==ErrorOutcome::Rejected {2}else{1}}else{3});
                }
            };
            let (parsed, correlation) = Request::parse_invocation(&raw);
            request_id = correlation;
            records.request_id=request_id.clone();
            match parsed {
                Ok(request) => {
                    records.trace_id=Some(request.trace_id);
                    storage_selected = match &request.operation { Operation::Describe {capture,..} | Operation::Execute {capture,..} => *capture };
                    let config = request.output_targets.clone();
                    if !matches!(request.operation, Operation::Describe { .. })
                        && !cancel.is_cancelled()
                        && !config.is_empty()
                    {
                        observer = observation::connect(&config, request.trace_id).await;
                    }
                    if let Some(connection) = observer.as_mut() {
                        let operation = match &request.operation {
                            Operation::Describe { .. } => "describe",
                            Operation::Execute { .. } => "execute",
                        };
                        records.instance_id=connection.instance_id().into();
                        connection.publish(&Event::OperationStarted { operation });
                    }
                    records.select(&request.output_targets,request.result_delivery);
                    perform(request, &cancel, &mut observer).await
                }
                Err(f) => { rejected=true;records.trace_id=None;records.request_id=None; Err(f) },
            }
        }
        Ok(Invocation::Help | Invocation::Version | Invocation::Discovery) => {
            unreachable!("handled above")
        }
    };
    if rejected {
        let failure=result.expect_err("rejected admission");
        return std::process::ExitCode::from(if records.error(failure.code.parse().expect("defined wire code"),mrc_execute::output::failure_message(&failure.code),ErrorOutcome::Rejected,false,None).is_ok(){2}else{3});
    }
    let mut output = Response::from_operation(result, request_id, records.trace_id.expect("admitted trace"));
    records.references(&output.result);
    let completed_calls = output.result["batch"]["results"].as_array().map_or(0, |results| {
        results.iter().filter(|r| r["status"] == "completed").count()
    });
    let encoded = match mrc_execute::output::encode(&mut output, storage_selected) {
        Ok(encoded) => encoded,
        Err(failure) => {
            return std::process::ExitCode::from(if records.error(failure.code.parse().expect("defined wire error code"),mrc_execute::output::failure_message(&failure.code),ErrorOutcome::Failed,output.settlement.is_some(),None).is_ok(){1}else{3});
        }
    };
    let product=protocol::codec::decode::<mrc_wire_execute::execute::Product>(&encoded,mrc_execute::output::MAX_RESPONSE_BYTES+1);
    if product.is_err() {
        return std::process::ExitCode::from(if records.error(ErrorCode::OutputEncodeFailed,mrc_execute::output::failure_message("output_encode_failed"),ErrorOutcome::Failed,output.settlement.is_some(),None).is_ok(){1}else{3});
    }
    let success = output.status == "completed";
    if let Some(connection) = observer.as_mut() {
        let effects_uncertain = output.settlement.is_some();
        if !success {
            connection.publish(&Event::Failure {
                code: if output.status == "cancelled" { "cancelled" } else { "operation_failed" },
                effects_uncertain,
            });
        }
        connection.publish(&Event::Outcome {
            status: output.status,
            completed_calls,
            effects_uncertain,
        });
    }
    let mut exit=if rejected {2} else if success {0} else {1};
    if let Some(error)=&output.error {
        let outcome=if rejected {ErrorOutcome::Rejected}else if output.status=="cancelled" {ErrorOutcome::Cancelled}else if output.status=="limit" {ErrorOutcome::Limit}else{ErrorOutcome::Failed};
        let mut facts=serde_json::Map::new();
        if cancel.is_cancelled() && error.code == "cancelled" && product.as_ref().is_ok_and(|p| mrc_execute::output::cancel_work_stopped(&p.result)) {
            facts.insert(mrc_wire_execute::execute::CANCEL_WORK_STOPPED.into(),json!(true));
        }
        if records.error(error.code.parse().expect("defined wire error code"),error.message,outcome,output.settlement.is_some(),Some(Value::Object(facts))).is_err(){exit=3;}
    }
    if !rejected && let Err(error)=records.deliver_product(&encoded) {
        let mut facts=mrc_reporting::io_facts(&error);facts.insert("production_completed".into(),json!(success));facts.insert("completed_calls".into(),json!(completed_calls));
        let _=records.error(ErrorCode::OutputDeliveryFailed,mrc_execute::output::failure_message("output_delivery_failed"),ErrorOutcome::DeliveryFailed,output.settlement.is_some(),Some(Value::Object(facts)));
        return std::process::ExitCode::from(3);
    }
    drop(observer);
    std::process::ExitCode::from(exit)
}
