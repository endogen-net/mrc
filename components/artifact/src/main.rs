use mrc_discovery_protocol::message::{ErrorOutcome, Settlement};
use mrc_artifact::{contracts::{self, MAX_REQUEST_BYTES}, error::Error, protocol::{self, InvocationOperation, Status}};
use serde_json::{Value, json};
use std::{io, sync::atomic::{AtomicBool, Ordering}};
mod observation;
mod tool;
static STOP: AtomicBool = AtomicBool::new(false);
extern "C" fn signal(_: libc::c_int) { STOP.store(true, Ordering::Relaxed); }
fn cancelled() -> bool { STOP.load(Ordering::Relaxed) }
fn write_fd(fd: i32, bytes: &[u8]) -> io::Result<()> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 { return Err(io::Error::last_os_error()); }
    let result = (|| {
        let mut offset = 0;
        while offset < bytes.len() {
            if std::time::Instant::now() >= deadline { return Err(io::Error::other("delivery timeout")); }
            let n = unsafe { libc::write(fd, bytes[offset..].as_ptr().cast(), bytes.len()-offset) };
            if n > 0 { offset += n as usize; continue; }
            if n == 0 { return Err(io::Error::other("zero write")); }
            let error = io::Error::last_os_error();
            if !matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) { return Err(error); }
            let mut poll = libc::pollfd { fd, events: libc::POLLOUT, revents: 0 };
            unsafe { libc::poll(&mut poll, 1, 50); }
        }
        Ok(())
    })();
    if unsafe { libc::fcntl(fd, libc::F_SETFL, flags) } < 0 { return Err(io::Error::last_os_error()); }
    result
}
fn line(value: &Value, bound: usize) -> io::Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(value)?;
    if bytes.len() > bound { return Err(io::Error::other("encoded line limit")); }
    bytes.push(b'\n'); Ok(bytes)
}
fn frame() -> Result<Vec<u8>, Error> {
    let mut pending = Vec::new();
    let mut scanned = 0;
    loop {
        if cancelled() { return Err(Error::new("cancelled", "Shutdown requested before complete input")); }
        if let Some(end) = pending[scanned..].iter().position(|b| *b == b'\n').map(|n| n+scanned) {
            if end > MAX_REQUEST_BYTES { return Err(Error::invalid("Request frame exceeds its byte bound")); }
            pending.truncate(end); return Ok(pending);
        }
        scanned = pending.len();
        if pending.len() > MAX_REQUEST_BYTES { return Err(Error::invalid("Request frame exceeds its byte bound")); }
        let mut poll = libc::pollfd { fd: 0, events: libc::POLLIN, revents: 0 };
        let ready = unsafe { libc::poll(&mut poll, 1, 50) };
        if ready < 0 {
            if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted { continue; }
            return Err(Error::new("input_read_failed", "Required input could not be read"));
        }
        if ready == 0 { continue; }
        let mut bytes = [0; 8192];
        let n = unsafe { libc::read(0, bytes.as_mut_ptr().cast(), bytes.len()) };
        if n < 0 {
            if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted { continue; }
            return Err(Error::new("input_read_failed", "Required input could not be read"));
        }
        if n == 0 { return Err(Error::invalid("EOF before a complete request frame")); }
        pending.extend_from_slice(&bytes[..n as usize]);
    }
}
// Direct constructed-record copies only. This is not an observer connection;
// no connected wrapper, captured stderr, inherited descriptor, queue or retry.
struct ErrorRecords {publisher:Option<mrc_artifact::publication::Publisher>,last:Option<String>}
impl ErrorRecords{fn new(publisher:Option<mrc_artifact::publication::Publisher>)->Self{Self{publisher,last:None}}}
fn record(code: &str, outcome: ErrorOutcome, trace_id: Option<mrc_discovery_protocol::correlation::TraceId>, id: Option<&str>, instance: Option<&str>, uncertain: bool, effects: Option<Value>, socket: &mut ErrorRecords) -> i32 {
    let _=instance;
    let facts=match effects{None=>Default::default(),Some(Value::Object(f))=>f,Some(_)=>return 3};
    let context=mrc_reporting::Reporter::new("mrc-artifact",env!("CARGO_PKG_VERSION")).context(trace_id,id.map(str::to_owned),None);
    let delivered=(||->io::Result<()>{
        let mut header=context.header(mrc_discovery_protocol::report::Level::Error,mrc_discovery_protocol::report::Disposition::Terminal,code,contracts::error_message(code),facts)?;
        header.outcome=Some(outcome);header.settlement=uncertain.then_some(Settlement::Uncertain);header.causes=socket.last.clone().map(|id|vec![id]);
        let report=context.emit(header)?;if let Some(p)=&socket.publisher{p.emit(mrc_discovery_protocol::output::Kind::Error,&mrc_reporting::projection(report.header()));}socket.last=Some(report.id().into());Ok(())
    })().is_ok();
    if !delivered||outcome==ErrorOutcome::DeliveryFailed{3}else if outcome==ErrorOutcome::Rejected{2}else{1}
}
fn run() -> i32 {
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = signal as *const () as usize;
        libc::sigemptyset(&mut action.sa_mask);
        if libc::sigaction(libc::SIGINT, &action, std::ptr::null_mut()) != 0 || libc::sigaction(libc::SIGTERM, &action, std::ptr::null_mut()) != 0 {
            return record("signal_setup_failed", ErrorOutcome::Failed, None, None, None, false, Some(Value::Object(mrc_reporting::io_facts(&io::Error::last_os_error()))), &mut ErrorRecords::new(None));
        }
    }
    let bytes = match frame() {
        Ok(bytes) => bytes,
        Err(error) => return record(error.code, if error.code == "invalid_request" { ErrorOutcome::Rejected } else if error.code == "cancelled" { ErrorOutcome::Cancelled } else { ErrorOutcome::Failed }, None, None, None, false, Some(Value::Object(error.facts)), &mut ErrorRecords::new(None)),
    };
    let wire = protocol::decode(&bytes);
    let id = wire.as_ref().ok().and_then(|v| v.get("request_id")).and_then(Value::as_str)
        .filter(|s| !s.is_empty() && s.len() <= 256).map(str::to_owned);
    let invocation = match wire.and_then(protocol::Invocation::from_wire) {
        Ok(invocation) => invocation,
        Err(error) => return record(error.code, ErrorOutcome::Rejected, None, None, None, false, Some(Value::Object(error.facts)), &mut ErrorRecords::new(None)),
    };
    let trace = invocation.trace_id;
    let instance=mrc_reporting::instance_id().to_owned();
    let mut socket=ErrorRecords::new(Some(mrc_artifact::publication::Publisher::new(&invocation.output_targets,trace,"mrc-artifact",&instance)));
    let mut observer=observation::Session::new(&invocation.output_targets,&instance,trace);
    let result_delivery=invocation.result_delivery;
    let (name, observed) = match &invocation.operation {
        InvocationOperation::DescribeTools => ("describe_tools", None),
        InvocationOperation::RetrievalTool(_) => ("artifact_retrieve", Some(observation::Operation::Retrieve)),
        InvocationOperation::RetrievalMany(_) => ("artifact_retrieve_many", Some(observation::Operation::RetrieveMany)),
        InvocationOperation::Storage(request) => match request.operation {
            protocol::Operation::Append {..} => ("append", Some(observation::Operation::Append)),
            protocol::Operation::Allocate {} => ("allocate", Some(observation::Operation::Allocate)),
            protocol::Operation::Index { .. } => ("index", Some(observation::Operation::Index)),
            protocol::Operation::Refresh { .. } => ("refresh", Some(observation::Operation::Refresh)),
            protocol::Operation::Retrieve { .. } => ("retrieve", Some(observation::Operation::Retrieve)),
        },
    };
    if let Some(operation) = observed { observer.started(operation); }
    let mut outcome = match invocation.operation {
        InvocationOperation::DescribeTools => if cancelled() { protocol::Outcome::error(Error::new("cancelled", "Cancelled")) }
            else { protocol::Outcome::completed(json!({"tools":[tool::describe(),tool::describe_many()]})) },
        InvocationOperation::RetrievalMany(requests) => protocol::execute_many(requests, &STOP),
        InvocationOperation::RetrievalTool(request) | InvocationOperation::Storage(request) =>
            protocol::execute(request, &STOP).unwrap_or_else(protocol::Outcome::error),
    };
    outcome.request_id = invocation.request_id; outcome.trace_id = Some(trace);
    // Encoding may replace an oversized required result with a bounded incomplete
    // effects summary, but never turns that limit into successful production.
    let bytes = mrc_artifact::output::encode(&mut outcome, Some(name)).expect("bounded owned product");
    if let Some(operation) = observed { observer.finished(operation, &outcome); }
    let mut exit = 0;
    if let Some(error) = &outcome.error {
        let terminal = match outcome.status { Status::Cancelled => ErrorOutcome::Cancelled, Status::Limit => ErrorOutcome::Limit, _ => ErrorOutcome::Failed };
        exit = record(error.code, terminal, Some(trace), id.as_deref(), Some(&instance), outcome.settlement.is_some(),
            Some({let mut facts=error.facts.clone();facts.insert("original_message".into(),json!(error.message));if let Some(result)=&outcome.result {facts.insert("effects".into(),contracts::safe_effects(result));}Value::Object(facts)}), &mut socket);
    }
    if !bytes.is_empty(){if let Some(p)=&socket.publisher{let product:Value=serde_json::from_slice(&bytes).expect("encoded product");p.emit(mrc_discovery_protocol::output::Kind::Result,&product);}}
    if let Err(error)=if result_delivery==mrc_discovery_protocol::output::ResultDelivery::Stdout && !bytes.is_empty(){write_fd(1,&bytes)}else{Ok(())} {
        return record("output_delivery_failed", ErrorOutcome::DeliveryFailed, Some(trace), id.as_deref(), Some(&instance), outcome.settlement.is_some(),
            Some({let mut facts=mrc_reporting::io_facts(&error);if let Some(result)=&outcome.result{facts.insert("effects".into(),contracts::safe_effects(result));}Value::Object(facts)}), &mut socket);
    }
    exit
}
fn main() {
    mrc_reporting::instance_id();
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
    }
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let bytes = if args == ["describe", "--json"] { Some(line(&serde_json::to_value(contracts::discovery()).expect("static discovery"), contracts::MAX_RESPONSE_BYTES).expect("bounded discovery")) }
    else if args == ["--help"] { Some(b"mrc-artifact describe --json | invoke | --help | --version\n".to_vec()) }
    else if args == ["--version"] { Some(format!("mrc-artifact {}\n", env!("CARGO_PKG_VERSION")).into_bytes()) }
    else { None };
    let exit = if let Some(bytes) = bytes {
        match write_fd(1,&bytes){Ok(())=>0,Err(error)=>record("output_delivery_failed", ErrorOutcome::DeliveryFailed, None, None, None, false, Some(Value::Object(mrc_reporting::io_facts(&error))), &mut ErrorRecords::new(None))}
    } else if args == ["invoke"] { run() }
    else { record("invalid_request", ErrorOutcome::Rejected, None, None, None, false, None, &mut ErrorRecords::new(None)) };
    std::process::exit(if mrc_reporting::delivery_failed(){3}else{exit});
}

#[cfg(test)]
mod record_tests {
    use super::*;
    #[test]
    fn malformed_error_records_fail_before_delivery() {
        let mut socket = ErrorRecords::new(None);
        assert_eq!(record("invalid_request", ErrorOutcome::Rejected, None, Some(""), None, false, None, &mut socket), 3);
        assert_eq!(record("cancelled", ErrorOutcome::Cancelled, None, None, None, true, None, &mut socket), 3);
        assert_eq!(record("io_error", ErrorOutcome::Failed, None, None, None, false, Some(json!("not an object")), &mut socket), 3);
    }
}
