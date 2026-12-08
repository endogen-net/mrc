//! One request, checked required delivery and independent optional channels.
use crate::{contract::{Request, COMPONENT, PROTOCOL}, error::Error};
use serde_json::{Value, json};
use mrc_discovery_protocol::message::{ErrorOutcome, Settlement};
use std::{io, sync::atomic::{AtomicBool, Ordering}};
use crate::contract::{MAX_REQUEST, MAX_RESPONSE};
static STOP: AtomicBool = AtomicBool::new(false);
extern "C" fn signal(_: libc::c_int) { STOP.store(true, Ordering::Relaxed); }
pub fn cancelled() -> bool { STOP.load(Ordering::Relaxed) }

// The process owns these descriptors; restore flags even on failure. One finite
// budget per required line. No buffering/truncation can turn delivery into success.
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
            if end > MAX_REQUEST { return Err(Error::invalid("Request frame exceeds its byte bound")); }
            pending.truncate(end); return Ok(pending);
        }
        scanned = pending.len();
        if pending.len() > MAX_REQUEST { return Err(Error::invalid("Request frame exceeds its byte bound")); }
        let mut poll = libc::pollfd { fd: 0, events: libc::POLLIN, revents: 0 };
        let ready = unsafe { libc::poll(&mut poll, 1, 50) };
        if ready < 0 {
            if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted { continue; }
            return Err(Error::new("input_read_failed", "Required input could not be read").native(io::Error::last_os_error()));
        }
        if ready == 0 { continue; }
        let mut bytes = [0; 8192];
        let n = unsafe { libc::read(0, bytes.as_mut_ptr().cast(), bytes.len()) };
        if n < 0 {
            if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted { continue; }
            return Err(Error::new("input_read_failed", "Required input could not be read").native(io::Error::last_os_error()));
        }
        if n == 0 { return Err(Error::invalid("EOF before a complete request frame")); }
        pending.extend_from_slice(&bytes[..n as usize]);
    }
}
// Selected live targets receive bounded projections; full evidence stays on stderr.
struct ErrorRecords(Option<crate::publication::Publisher>);
impl ErrorRecords {
 fn selected(targets:&[mrc_discovery_protocol::output::Target],instance:&str,trace:mrc_discovery_protocol::TraceId)->Self {
  Self(Some(crate::publication::Publisher::new(targets,trace,COMPONENT,instance)))
 }
}
fn report(error: Error, rejected: bool, trace_id: Option<mrc_discovery_protocol::correlation::TraceId>, id: Option<&str>, instance: Option<&str>, socket: &mut ErrorRecords) -> i32 {
    let outcome = if rejected { ErrorOutcome::Rejected } else { match error.code {
        "cancelled" => ErrorOutcome::Cancelled, "response_limit" | "revision_limit" => ErrorOutcome::Limit,
        "output_delivery_failed" => ErrorOutcome::DeliveryFailed, _ => ErrorOutcome::Failed,
    }};
    let _=instance;
    let context=mrc_reporting::Reporter::new(COMPONENT,env!("CARGO_PKG_VERSION")).context(trace_id,id.map(str::to_owned),None);
    fn emit(context:&mrc_reporting::Context,mut error:Error,outcome:Option<ErrorOutcome>,socket:&mut ErrorRecords)->io::Result<String> {
        let mut causes=Vec::new();
        for prior in std::mem::take(&mut error.prior) {causes.push(emit(context,prior,None,socket)?);}
        emit_with_causes(context,error,outcome,socket,causes)
    }
    fn emit_with_causes(context:&mrc_reporting::Context,error:Error,outcome:Option<ErrorOutcome>,socket:&mut ErrorRecords,causes:Vec<String>)->io::Result<String> {
        let mut facts=error.facts;
        if let Some(effects)=error.effects {facts.insert("effects".into(),serde_json::to_value(effects)?);}
        let mut header=context.header(mrc_discovery_protocol::report::Level::Error,if outcome.is_some(){mrc_discovery_protocol::report::Disposition::Terminal}else{mrc_discovery_protocol::report::Disposition::Observation},error.code,error.message,facts)?;
        header.outcome=outcome;if outcome.is_some()&&error.uncertain {header.settlement=Some(Settlement::Uncertain);}
        if !causes.is_empty(){header.causes=Some(causes);}
        let report=context.emit(header)?;
        if let Some(p)=&socket.0 {p.emit(mrc_discovery_protocol::output::Kind::Error,&mrc_reporting::projection(report.header()));}
        Ok(report.id().into())
    }
    if emit(&context,error,Some(outcome),socket).is_err()||outcome==ErrorOutcome::DeliveryFailed {3}else if rejected{2}else{1}
}

pub fn serve() -> i32 {
    mrc_reporting::instance_id();
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
    }
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let static_bytes = if args == ["describe", "--json"] {
        Some(line(&serde_json::to_value(crate::discovery::describe()).expect("static discovery"), MAX_RESPONSE).expect("bounded discovery"))
    } else if args == ["--help"] { Some(format!("{COMPONENT} describe --json | invoke | init [--database-path PATH] | --help | --version\n").into_bytes()) }
    else if args == ["--version"] { Some(format!("{COMPONENT} {}\n", env!("CARGO_PKG_VERSION")).into_bytes()) }
    else { None };
    if let Some(bytes) = static_bytes {
        if let Err(error)=write_fd(1,&bytes){return report(Error::new("output_delivery_failed", "Required output could not be delivered").native(error), false, None, None, None, &mut ErrorRecords(None));}return 0;
    }
    let init = args.first().is_some_and(|arg| arg == "init");
    if args != ["invoke"] && !(init && (args.len() == 1 || (args.len() == 3 && args[1] == "--database-path" && !args[2].is_empty()))) {
        return report(Error::invalid("Use invoke or init [--database-path PATH]"), true, None, None, None, &mut ErrorRecords(None));
    }
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = signal as *const () as usize;
        libc::sigemptyset(&mut action.sa_mask);
        if libc::sigaction(libc::SIGINT, &action, std::ptr::null_mut()) != 0 || libc::sigaction(libc::SIGTERM, &action, std::ptr::null_mut()) != 0 {
            return report(Error::new("signal_setup_failed", "Cancellation handlers could not be installed").native(io::Error::last_os_error()), false, None, None, None, &mut ErrorRecords(None));
        }
    }
    let raw = if init {
        // Resolve relative user paths without probing storage or loading profiles.
        let path = if args.len() == 1 {
            let path = match mrc_entry_config::ordinary().and_then(|entry|entry.resource_path("understanding.database_path")) {
                Ok(path)=>path,
                Err(error)=>return report(Error::invalid(error.to_string()),true,None,None,None,&mut ErrorRecords(None)),
            };
            if let Err(error) = std::fs::create_dir_all(path.parent().expect("default database parent")) {
                return report(Error::new("database_error", "Cannot create default database directory").native(error), false, None, None, None, &mut ErrorRecords(None));
            }
            path
        } else { std::path::PathBuf::from(&args[2]) };
        let path = if path.is_absolute() { path } else {
            match std::env::current_dir() {
                Ok(directory) => directory.join(path),
                Err(error) => return report(Error::new("input_read_failed", "Cannot resolve database path from current directory").native(error), false, None, None, None, &mut ErrorRecords(None)),
            }
        };
        match path.to_str() {
            Some(path) => Ok(json!({"protocol": PROTOCOL, "version": 1,
                "trace_id": uuid::Uuid::new_v4().to_string(), "operation": "database_init",
                "input": {"create_only": true}, "config": {"database_path": path}})),
            None => Err(Error::invalid("Database path must be UTF-8")),
        }
    } else {
        let bytes = match frame() {
            Ok(bytes) => bytes,
            Err(error) => { let rejected = error.code == "invalid_request"; return report(error, rejected, None, None, None, &mut ErrorRecords(None)); }
        };
        mrc_discovery_protocol::codec::decode_value_detailed(&bytes,bytes.len()).map_err(|error|{let mut owned=crate::error::Error::invalid("Invalid or ambiguous JSON");owned.facts.insert("validation".into(),error.location());owned.facts.insert("source_exclusion".into(),json!("unvalidated input may contain credentials"));owned})
    };
    let id = raw.as_ref().ok().and_then(|v| v.get("request_id")).and_then(Value::as_str)
        .filter(|s| !s.is_empty() && s.len() <= 256).map(str::to_owned);
    let request = match raw.and_then(Request::parse) {
        Ok(request) => request,
        Err(error) => return report(error, true, None, None, None, &mut ErrorRecords(None)),
    };
    let trace = request.trace_id;
    let instance = mrc_reporting::instance_id().to_owned();
    let mut observer=Some(crate::observation::Publisher::connect(&request.output_targets,&instance,trace));
    let mut socket=ErrorRecords::selected(&request.output_targets,&instance,trace);
    let result_delivery=request.result_delivery;
    if let Some(p) = &mut observer { p.event("started", None); }
    let publishing = matches!(&request.operation, crate::contract::Operation::Publish { .. });
    let result = if cancelled() { Err(Error::new("cancelled", "Shutdown requested before storage work")) }
        else { crate::storage::execute(request, &cancelled) };
    let result = match result {
        Ok(result) => result,
        Err(error) => {
            if let Some(p) = &mut observer { p.event("failed", Some(error.code)); }
            return report(error, false, Some(trace), id.as_deref(), Some(&instance), &mut socket);
        }
    };
    // Storage has confirmed commit and close. Lost product delivery must not
    // erase the known publication or imply that retrying it would be harmless.
    let effects = crate::error::Effects {
        transaction: crate::error::TransactionSettlement::Committed,
        publication: if publishing {
            let crate::contract::OperationResult::Record(record) = &result else {
                panic!("publication must return its committed record");
            };
            Some(crate::error::Publication {
                understanding_id: record.understanding.id.clone(),
                revision: crate::contract::Revision(record.understanding.revision),
            })
        } else { None },
    };
    let mut product = json!({"protocol":PROTOCOL,"version":1,"trace_id":trace,"result":result});
    if let Some(id) = &id { product["request_id"] = json!(id); }
    let bytes = match line(&product, MAX_RESPONSE) {
        Ok(bytes) => bytes,
        Err(native) => {
            let mut error = Error::new("response_limit", "Storage completed but its required product exceeds the output bound").native(native);
            error.effects = Some(effects);
            return report(error, false, Some(trace), id.as_deref(), Some(&instance), &mut socket);
        }
    };
    if let Some(p)=&socket.0 {p.emit(mrc_discovery_protocol::output::Kind::Result,&product);}
    let delivery = if result_delivery==mrc_discovery_protocol::output::ResultDelivery::Stdout {write_fd(1,&bytes)}else{Ok(())};
    if let Err(native)=delivery {
        if let Some(p) = &mut observer { p.event("result_write_failed", Some("output_delivery_failed")); }
        let mut error = Error::new("output_delivery_failed", "Storage completed but its required product could not be delivered").native(native);
        error.effects = Some(effects); // Delivery is lost, not the settled transaction.
        return report(error, false, Some(trace), id.as_deref(), Some(&instance), &mut socket);
    }
    if let Some(p) = &mut observer { p.event("completed", None); }
    0
}

#[cfg(test)]
mod record_tests {
    use super::*;
    #[test]
    fn malformed_error_records_fail_before_delivery() {
        let mut socket = ErrorRecords(None);
        assert_eq!(report(Error::invalid("invalid"), true, None, Some(""), None, &mut socket), 3);
        let mut error = Error::new("cancelled", "stopped");
        error.uncertain = true;
        assert_eq!(report(error, false, None, None, None, &mut socket), 3);
        let error = Error::new("database_error", "x".repeat(mrc_discovery_protocol::message::MAX_MESSAGE_BYTES + 1));
        assert_eq!(report(error, false, None, None, None, &mut socket), 3);
    }
}
