//! Entry owns transport, signals and bounded delivery, not publication logic.
use crate::contract::*;
use protocol::message::{ErrorCode, ErrorOutcome};
use serde_json::Value;
use std::{
    io,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
static STOP: AtomicBool = AtomicBool::new(false);
extern "C" fn signal(_: libc::c_int) {
    STOP.store(true, Ordering::Relaxed);
}
pub fn cancelled() -> bool {
    STOP.load(Ordering::Relaxed)
}
fn setup() -> io::Result<()> {
    unsafe {
        let mut a: libc::sigaction = std::mem::zeroed();
        a.sa_sigaction = signal as *const () as usize;
        libc::sigemptyset(&mut a.sa_mask);
        if libc::sigaction(libc::SIGINT, &a, std::ptr::null_mut()) != 0
            || libc::sigaction(libc::SIGTERM, &a, std::ptr::null_mut()) != 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}
fn frame() -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    loop {
        if cancelled() {
            return Err(io::Error::other("shutdown before admission"));
        }
        let mut fd = libc::pollfd {
            fd: 0,
            events: libc::POLLIN,
            revents: 0,
        };
        let n = unsafe { libc::poll(&mut fd, 1, 100) };
        if n < 0 {
            if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(io::Error::last_os_error());
        }
        if n == 0 {
            continue;
        }
        let mut buf = [0; 8192];
        let capacity = buf.len().min(MAX_REQUEST + 1 - bytes.len());
        let n = unsafe { libc::read(0, buf.as_mut_ptr().cast(), capacity) };
        if n < 0 {
            if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(io::Error::last_os_error());
        }
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "EOF before complete frame",
            ));
        }
        if let Some(end) = buf[..n as usize].iter().position(|b| *b == b'\n') {
            if end + 1 != n as usize || bytes.len() + end > MAX_REQUEST {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "invalid request frame",
                ));
            }
            bytes.extend_from_slice(&buf[..end]);
            return Ok(bytes);
        }
        bytes.extend_from_slice(&buf[..n as usize]);
        if bytes.len() > MAX_REQUEST {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "request bound exceeded",
            ));
        }
    }
}
fn deliver(bytes: &[u8]) -> io::Result<()> {
    let flags = unsafe { libc::fcntl(1, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(1, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    let result = (|| {
        let deadline = Instant::now() + Duration::from_secs(DELIVERY_SECONDS);
        let mut offset = 0;
        while offset < bytes.len() {
            if Instant::now() >= deadline {
                return Err(io::Error::other("delivery timed out"));
            }
            let n =
                unsafe { libc::write(1, bytes[offset..].as_ptr().cast(), bytes.len() - offset) };
            if n > 0 {
                offset += n as usize;
                continue;
            }
            if n == 0 {
                return Err(io::Error::other("zero write"));
            }
            let e = io::Error::last_os_error();
            if !matches!(
                e.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
            ) {
                return Err(e);
            }
            let mut fd = libc::pollfd {
                fd: 1,
                events: libc::POLLOUT,
                revents: 0,
            };
            unsafe {
                libc::poll(&mut fd, 1, 20);
            }
        }
        Ok(())
    })();
    if unsafe { libc::fcntl(1, libc::F_SETFL, flags) } < 0 {
        return Err(io::Error::last_os_error());
    }
    result
}
fn json(value: &Value) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(value)?;
    // Successful payloads are bounded activity replies or static tool descriptions.
    // Never replace an acknowledged operation with an evidence-free overflow reply.
    if bytes.len() > MAX_RESPONSE {
        return Err(io::Error::other("internal response invariant broken"));
    }
    bytes.push(b'\n');
    deliver(&bytes)
}
pub fn serve() -> i32 {
    let mut records = crate::records::Records::new();
    let args: Vec<_> = std::env::args().skip(1).collect();
    let early = match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["describe", "--json"] => Some(json(&crate::discovery::discovery())),
        ["--help"] => Some(deliver(
            format!("{COMPONENT} describe --json | invoke | --version\n").as_bytes(),
        )),
        ["--version"] => Some(deliver(
            format!("{} {}\n", COMPONENT, env!("CARGO_PKG_VERSION")).as_bytes(),
        )),
        ["invoke"] => None,
        _ => {
            return if records
                .error(ErrorCode::InvalidCli, ErrorOutcome::Rejected, false, None)
                .is_ok()
            {
                2
            } else {
                3
            };
        }
    };
    if let Some(result) = early {
        return match result {
            Ok(()) => 0,
            Err(error) => {
                let _ = records.error(
                    ErrorCode::OutputDeliveryFailed,
                    ErrorOutcome::DeliveryFailed,
                    false,
                    Some(Value::Object(mrc_reporting::io_facts(&error))),
                );
                3
            }
        };
    }
    if let Err(error) = setup() {
        return if records
            .error(
                ErrorCode::SignalSetupFailed,
                ErrorOutcome::Failed,
                false,
                Some(Value::Object(mrc_reporting::io_facts(&error))),
            )
            .is_ok()
        {
            1
        } else {
            3
        };
    }
    let raw = match frame() {
        Ok(raw) => raw,
        Err(e) => {
            let (code, outcome, exit) = if cancelled() {
                ("cancelled", ErrorOutcome::Cancelled, 1)
            } else if e.kind() == io::ErrorKind::InvalidInput {
                ("input_framing_failed", ErrorOutcome::Rejected, 2)
            } else {
                ("input_read_failed", ErrorOutcome::Failed, 1)
            };
            return if records
                .error(
                    code.parse().expect("defined wire error code"),
                    outcome,
                    false,
                    Some(Value::Object(mrc_reporting::io_facts(&e))),
                )
                .is_ok()
            {
                exit
            } else {
                3
            };
        }
    };
    let decoded = protocol::codec::decode_value_detailed(&raw, MAX_REQUEST);
    let request = match decoded.and_then(|raw| Request::parse(raw, crate::CLIENT).map_err(protocol::codec::DecodeError::Validation)) {
        Ok(request) => request,
        Err(reason) => {
            // Only a fully validated common envelope may receive a correlated
            // operation rejection. Parsing has not dispatched any operation.
            if let Ok(envelope) = protocol::codec::decode::<protocol::tools::Request>(&raw, MAX_REQUEST) {
                records.trace_id = Some(envelope.trace_id);
                records.request_id = envelope.request_id.clone();
                records.operation = Some(envelope.operation.clone());
                records.select(&envelope.output_targets, envelope.result_delivery);
                let message = match &reason { protocol::codec::DecodeError::Validation(reason) => reason.0, _ => "Invalid runtime tool request" };
                let result = protocol::tools::RejectedResult { result_complete: false,
                    error: protocol::tools::OperationError { code: ErrorCode::InvalidRequest, message: protocol::tools::rejection_message(&envelope, Operation::schema_definitions(crate::CLIENT), message) } };
                let product = protocol::component::Product { protocol: envelope.protocol, version: envelope.version, trace_id: envelope.trace_id, request_id: envelope.request_id, result };
                let reported = records.error(ErrorCode::InvalidRequest, ErrorOutcome::Rejected, false,
                    Some(serde_json::json!({"validation":reason.location(),"source_excluded":"request bytes may contain credentials"}))).is_ok();
                match serde_json::to_vec(&product).map_err(io::Error::other).and_then(|mut bytes| { bytes.push(b'\n'); records.deliver_product(&bytes) }) {
                    Ok(()) => return if reported && !mrc_reporting::delivery_failed() { 2 } else { 3 },
                    Err(error) => { let _ = records.error(ErrorCode::OutputDeliveryFailed, ErrorOutcome::DeliveryFailed, false, Some(Value::Object(mrc_reporting::io_facts(&error)))); return 3; }
                }
            }
            return if records.error(ErrorCode::InvalidRequest, ErrorOutcome::Rejected, false,
                Some(serde_json::json!({"validation":reason.location(),"source_excluded":"request bytes may contain credentials"}))).is_ok() { 2 } else { 3 };
        }
    };
    records.trace_id = Some(request.trace_id);
    records.request_id = request.request_id.clone();
    records.operation = Some(crate::dependency::Call::operation_name(&request.operation).into());
    records.operation_facts = mrc_tool_runtime::response::operation_facts(&request.operation)
        .as_object().expect("owner-selected facts").clone();
    let mut observer = Some(crate::observation::Publisher::connect(
        &request.output_targets,
        request.trace_id,
    ));
    if let Some(o) = &mut observer {
        o.event("started");
    }
    records.select(&request.output_targets, request.result_delivery);
    let reply = match request.operation {
        Operation::Describe => crate::discovery::tools(),
        operation => match crate::dependency::Call::prepare(
            request.trace_id,
            operation,
            request.request_id,
            &request.output_targets,
        ) {
            Ok(call) => {
                if crate::CLIENT {
                    crate::runtime::invoke(call)
                } else {
                    mrc_tool_runtime::invoke_gate(call,cancelled)
                }
            }
            Err(limit) => limit,
        },
    };
    records.references(&reply);
    let mut result = reply
        .get("result")
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}));
    let success = reply["status"] == "completed";
    if !success {
        result["result_complete"] = false.into();
        if let Some(code)=reply["error"]["code"].as_str(){result["failure"]=serde_json::json!({"code":code,"uncertain":reply["settlement"]=="uncertain"});}
    }
    let mut product = serde_json::json!({"protocol":"mrc-component","version":1,"trace_id":request.trace_id,"result":result});
    if let Some(id) = &records.request_id {
        product["request_id"] = id.clone().into();
    }
    let mut exit = if success { 0 } else { 1 };
    // Emit the primary outcome before attempting the required product channel.
    // Records carries its exact report ID into any later delivery failure.
    if let Some(code) = reply["error"]["code"].as_str() {
        let kind = match reply["status"].as_str() {
            Some("cancelled") => ErrorOutcome::Cancelled,
            Some("limit") => ErrorOutcome::Limit,
            _ => ErrorOutcome::Failed,
        };
        if records
            .error(
                code.parse().expect("defined wire error code"),
                kind,
                reply["settlement"] == "uncertain",
                Some(mrc_tool_runtime::response::recovery_facts(&reply)),
            )
            .is_err()
        {
            exit = 3;
        }
    }
    if let Err(error) = serde_json::to_vec(&product)
        .map_err(io::Error::other)
        .and_then(|mut bytes| {
            bytes.push(b'\n');
            records.deliver_product(&bytes)
        })
    {
        let mut facts = mrc_reporting::io_facts(&error);
        facts.insert("production_completed".into(), success.into());
        let _ = records.error(
            ErrorCode::OutputDeliveryFailed,
            ErrorOutcome::DeliveryFailed,
            false,
            Some(Value::Object(facts)),
        );
        exit = 3;
    }
    if let Some(o) = &mut observer {
        o.event(if exit == 3 {
            "delivery_failed"
        } else {
            "settled"
        });
    }
    if mrc_reporting::delivery_failed() {
        3
    } else {
        exit
    }
}
