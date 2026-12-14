#[cfg(not(target_os = "linux"))]
compile_error!("mrc-tool-exec first slice supports Linux only");
use mrc_tool_exec::{records, outcome, contract, observation, operation, shell_events, output};
use crate::outcome::{Error, Response, Settlement, Status};
use serde_json::json;
use tokio::io::AsyncBufReadExt;

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args == ["describe", "--json"] {
        let mut bytes=serde_json::to_vec(&contract::discovery()).expect("discovery"); bytes.push(b'\n');
        if records::deliver(1,&bytes).is_err() { let _=records::Records::new().error("output_delivery_failed","delivery_failed",false,None); std::process::exit(3); }
        return;
    }
    if args == ["--help"] || args == ["-h"] {
        deliver_static(b"mrc-tool-exec invoke | describe --json | --help | --version\nInvoke reads one bounded newline-terminated component request.\n");
        return;
    }
    if args == ["--version"] || args == ["-V"] {
        deliver_static(format!("mrc-tool-exec {}\n", env!("CARGO_PKG_VERSION")).as_bytes());
        return;
    }
    if args != ["invoke"] {
        usage_error();
    }
    let runtime=match tokio::runtime::Builder::new_multi_thread().enable_all().build(){Ok(runtime)=>runtime,Err(error)=>{
        let context=mrc_reporting::Reporter::new("mrc-tool-exec",env!("CARGO_PKG_VERSION")).context(None,None,None);
        let _=context.error("runtime_start_failed","Required asynchronous runtime could not start",mrc_reporting::io_facts(&error),Some(mrc_discovery_protocol::message::ErrorOutcome::Failed),false);
        std::process::exit(if mrc_reporting::delivery_failed(){3}else{1});
    }};
    runtime.block_on(run_protocol());
}
fn deliver_static(bytes: &[u8]) {
    if records::deliver(1,bytes).is_err() {
        let _=records::Records::new().error("output_delivery_failed","delivery_failed",false,None);
        std::process::exit(3);
    }
}
fn usage_error() -> ! {
    let mut records=records::Records::new();
    let exit=if records.error("invalid_cli","rejected",false,None).is_ok() { 2 } else { 3 };
    std::process::exit(if mrc_reporting::delivery_failed(){3}else{exit});
}
async fn run_protocol() {
    let mut records=records::Records::new();
    let mut term=tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).unwrap_or_else(|error|signal_failure(error));
    let mut int=tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt()).unwrap_or_else(|error|signal_failure(error));
    let mut stdin=tokio::io::BufReader::new(tokio::io::stdin());
    let input=tokio::select! { r=read_frame(&mut stdin)=>r, _=term.recv()=>Err("cancelled"), _=int.recv()=>Err("cancelled") };
    let input=match input { Ok(v)=>v, Err(code)=>{
        let cancelled=code=="cancelled";
        let read_failed=code=="input_read_failed";
        let exit=if records.error(code,if cancelled{"cancelled"}else if read_failed{"failed"}else{"rejected"},false,None).is_ok(){if cancelled||read_failed{1}else{2}}else{3}; std::process::exit(exit);
    }};
    let mut observer=None;
    let mut rejected=false;
    let mut response=match contract::decode_detailed(&input) {
        Ok(r)=> {
            records.request_id=correlation(r.call_id.clone()); records.trace_id=Some(r.trace_id);
                        observer=observation::connect(&r.output_targets,r.trace_id).await;
            if let Some(publisher)=&mut observer { records.instance_id=publisher.instance_id().into(); publisher.emit(json!({"event":"operation_started"})); }
    records.select(&r.output_targets,r.result_delivery);
            match r.operation {
                contract::Operation::DescribeTools=>Response::completed(records.request_id.clone(),json!({"tools":[contract::tool_description()]})),
                contract::Operation::Exec { arguments,capture_directory }=> {
                    let shell_events = shell_events::Publisher::new(&r.output_targets,r.trace_id,&records.instance_id,r.call_id.clone());
                    let live = mrc_tool_exec::live_output::Publisher::selected_with_mode(&r.output_targets,r.trace_id,&records.instance_id,&r.call_id,r.shell_output);
                    let outcome=operation::run(arguments,live,capture_directory,async { tokio::select!{ _=term.recv()=>{}, _=int.recv()=>{} } }, |event| shell_events.emit(event),mrc_reporting::Reporter::new("mrc-tool-exec",env!("CARGO_PKG_VERSION")).context(records.trace_id,records.request_id.clone(),Some("exec".into()))).await;
                    shell_events.completed(&outcome);
                    Response { trace_id: None, protocol:"mrc-component".into(), version:1, request_id:records.request_id.clone(), status:outcome.status,
                        result:Some(outcome.output), error:outcome.error.map(error), settlement:outcome.uncertain.then_some(Settlement::Uncertain), warnings:vec![] }
                }
            }
        }
        Err((_id,code,_trace,detail))=> {
            rejected = true;
            // Do not trust IDs extracted from a malformed envelope. A valid
            // common envelope, however, owns a normal pre-dispatch rejection.
            if let Ok(envelope) = mrc_discovery_protocol::codec::decode::<mrc_discovery_protocol::tools::Request>(&input, contract::INPUT_LIMIT) {
                records.trace_id = Some(envelope.trace_id);
                records.request_id = envelope.request_id.clone();
                records.select(&envelope.output_targets, envelope.result_delivery);
            }
            let mut reply = failed(records.request_id.clone().unwrap_or_default(), Status::Failed, code);
            if let (Some(error), Some(message)) = (&mut reply.error, detail) { error.message = message; }
            reply
        }
    };
    response.trace_id = records.trace_id;
    let mut exit=if rejected {2} else if response.status==Status::Completed {0} else {1};
    if records.trace_id.is_some() {
        match output::encode(&mut response) {
            Ok(bytes)=>if records.deliver_product(&bytes).is_err() { exit=3; },
            Err(_)=>{ exit=1; response.error=Some(Error{code:"output_encode_failed".into(),message:"Product encoding failed".into()}); }
        }
        if !rejected && response.status!=Status::Completed && exit!=3 { exit=1; }
    }
    if let Some(publisher)=&mut observer { publisher.emit(observation::outcome(&response)); }
    let code=if exit==3 {Some("output_delivery_failed")}else if exit!=0{response.error.as_ref().map(|e|e.code.as_str())}else{None};
    if let Some(code)=code {
        let outcome=if exit==3 {"delivery_failed"}else if rejected {"rejected"}else{match response.status {Status::Cancelled=>"cancelled",Status::Limit=>"limit",_=>"failed"}};
        let stopped = exit == 1 && response.status == Status::Cancelled && code == "cancelled"
            && response.result.as_ref().is_some_and(|r| r["process_settled"] == true);
        let facts = stopped.then(|| json!({(mrc_discovery_protocol::report::CANCEL_WORK_STOPPED): true}));
        if records.error(code,outcome,response.settlement.is_some(),facts).is_err(){exit=3;}
    }
    std::process::exit(if mrc_reporting::delivery_failed(){3}else{exit});
}

// Bounded one-shot framing. An over-bound frame ends the session without effects;
// a complete bounded line, even malformed JSON, is handled by Input.
async fn read_frame(reader: &mut (impl AsyncBufReadExt + Unpin)) -> Result<Vec<u8>, &'static str> {
    let mut bytes = Vec::new();
    loop {
        let buffer = reader.fill_buf().await.map_err(|error|{let c=mrc_reporting::Reporter::new("mrc-tool-exec",env!("CARGO_PKG_VERSION")).context(None,None,None);let _=c.error("input_read_failed","Required input could not be read",mrc_reporting::io_facts(&error),None,false);"input_read_failed"})?;
        if buffer.is_empty() { return Err("input_framing_failed"); }
        let end = buffer.iter().position(|b| *b == b'\n');
        let length = end.unwrap_or(buffer.len());
        if bytes.len() + length > contract::INPUT_LIMIT { return Err("input_framing_failed"); }
        bytes.extend_from_slice(&buffer[..length]);
        reader.consume(length + usize::from(end.is_some()));
        if end.is_some() { return Ok(bytes); }
    }
}

fn correlation(id: String) -> Option<String> { (!id.is_empty()).then_some(id) }
fn error(code: &'static str) -> Error {
    let message = match code {
        "invalid_request" => "Invalid component request",
        "invalid_arguments" => "Invalid shell arguments",
        "invalid_error_socket" => "Invalid error socket configuration",
        "invalid_observation" => "Invalid observation configuration",
        "output_capture_setup_failed" => "Could not create required recording files",
        "spawn_failed" => "Could not start the shell",
        "operation_io_failed" => "Could not read required command output",
        "cancelled" => "Shell execution cancelled after cleanup",
        "timeout" => "Shell execution time limit reached",
        "output_capture_failed" => "Required output recording failed",
        "output_drain_uncertain" => "Output drainage could not be settled",
        "process_ownership_uncertain" => "Process ownership could not be established",
        "process_cleanup_uncertain" => "Process cleanup could not be confirmed",
        "process_settlement_uncertain" => "Process reaping could not be confirmed",
        _ => unreachable!("undocumented shell operation error"),
    };
    Error { code: code.into(), message: message.into() }
}
fn failed(id: String, status: Status, code: &'static str) -> Response {
    Response { trace_id: None, protocol: "mrc-component".into(), version: 1,
        request_id: correlation(id), status, result: None, error: Some(error(code)), settlement: None, warnings: vec![] }
}


fn signal_failure(error:std::io::Error)->!{let c=mrc_reporting::Reporter::new("mrc-tool-exec",env!("CARGO_PKG_VERSION")).context(None,None,None);let _=c.error("signal_setup_failed","Signal registration failed",mrc_reporting::io_facts(&error),Some(mrc_discovery_protocol::message::ErrorOutcome::Failed),false);std::process::exit(if mrc_reporting::delivery_failed(){3}else{1});}
