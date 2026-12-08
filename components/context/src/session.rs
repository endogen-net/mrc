use std::{io, sync::{Arc, atomic::{AtomicBool, Ordering}}, time::{Duration, Instant}};
use crate::{contract::{self, MAX_INPUT, MAX_OUTPUT, Outcome}, delivery};

#[derive(Clone)]
pub struct Cancellation(Arc<AtomicBool>);
impl Cancellation {
    pub fn requested(&self) -> bool { self.0.load(Ordering::Relaxed) }
    #[cfg(test)]
    pub fn new(requested: bool) -> Self { Self(Arc::new(AtomicBool::new(requested))) }
    #[cfg(test)]
    pub fn request(&self) { self.0.store(true, Ordering::Relaxed); }
}
struct Signals(Vec<signal_hook_registry::SigId>);
impl Signals {
    fn install(cancellation: &Cancellation) -> io::Result<Self> {
        let mut registrations = Self(Vec::new());
        for signal in [libc::SIGINT, libc::SIGTERM] {
            let flag = cancellation.0.clone();
            // This signal callback only sets an atomic. No raw signals reach Core.
            registrations.0.push(unsafe { signal_hook_registry::register(signal,
                move || flag.store(true, Ordering::Relaxed)) }?);
        }
        Ok(registrations)
    }
}
impl Drop for Signals {
    fn drop(&mut self) {
        for id in self.0.drain(..) { signal_hook_registry::unregister(id); }
    }
}

enum Frame { Request(Vec<u8>), Eof, Cancelled }
struct Frames {
    buffer: [u8; 8192],
    start: usize,
    end: usize,
}
impl Frames {
    fn new() -> Self { Self { buffer:[0; 8192], start:0, end:0 } }
    fn read(&mut self, cancellation: &Cancellation) -> io::Result<Frame> {
        let mut frame = Vec::new();
        loop {
            if cancellation.requested() { return Ok(Frame::Cancelled); }
            if self.start < self.end {
                let available = &self.buffer[self.start..self.end];
                let newline = available.iter().position(|b| *b == b'\n');
                let count = newline.unwrap_or(available.len());
                if count > MAX_INPUT - frame.len() {
                    return Err(io::Error::new(io::ErrorKind::InvalidData,"oversized frame"));
                }
                // Reserve exactly the declared frame bound at worst, not Vec's
                // geometric growth beyond it. The fixed read buffer is separate.
                if frame.len() + count > frame.capacity() {
                    let capacity = (frame.capacity().max(8192) * 2).min(MAX_INPUT);
                    frame.reserve_exact(capacity.max(frame.len() + count) - frame.len());
                }
                frame.extend_from_slice(&available[..count]);
                self.start += count;
                if newline.is_some() {
                    self.start += 1;
                    return Ok(Frame::Request(frame));
                }
            }
            if !delivery::wait(libc::STDIN_FILENO, libc::POLLIN, Duration::from_millis(50))? { continue; }
            let count = unsafe { libc::read(libc::STDIN_FILENO, self.buffer.as_mut_ptr().cast(), self.buffer.len()) };
            if count < 0 {
                let error = io::Error::last_os_error();
                if matches!(error.kind(), io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock) { continue; }
                return Err(error);
            }
            if count == 0 {
                return if frame.is_empty() { Ok(Frame::Eof) } else { Err(io::Error::new(io::ErrorKind::InvalidData,"unterminated frame")) };
            }
            self.start = 0;
            self.end = count as usize;
        }
    }
}

struct Selected {publisher:crate::publication::Publisher,delivery:mrc_discovery_protocol::output::ResultDelivery}
fn respond(mut outcome: Outcome, id: Option<&str>, selected: Option<&Selected>, trace_id: Option<mrc_discovery_protocol::correlation::TraceId>) -> u8 {
    let published=outcome.result.as_ref().is_some_and(|v|v.get("understanding").is_some());
    if matches!(outcome.status, contract::Status::Completed) {
        let mut bytes = match serde_json::to_vec(&outcome.response(id, trace_id.expect("admitted completed request"))) {
            Ok(bytes) => bytes,
            Err(_) => return crate::records::finish(Outcome::failed("output_delivery_failed", if published {"Consolidation was published, but the product could not be encoded"} else {"Product could not be encoded"}), id, selected.map(|s|&s.publisher), trace_id),
        };
        if bytes.len() > MAX_OUTPUT { outcome = if published {
            Outcome::limit("response_limit","Consolidation was published, but the product exceeds the output bound")
        } else {Outcome::response_limit()}; }
        else {
            if let Some(selected)=selected {
                selected.publisher.emit(mrc_discovery_protocol::output::Kind::Result,&outcome.response(id,trace_id.expect("admitted trace")));
                if selected.delivery==mrc_discovery_protocol::output::ResultDelivery::Targets {return 0;}
            }
            bytes.push(b'\n');
            return match delivery::write_all(libc::STDOUT_FILENO, &bytes, Instant::now() + delivery::OUTPUT_TIMEOUT) {
                Ok(()) => 0,
                Err(_) => crate::records::finish(Outcome::failed("output_delivery_failed", if published {"Consolidation was published, but the required product could not be delivered"} else {"Required product could not be delivered"}), id, selected.map(|s|&s.publisher), trace_id),
            };
        }
    }
    crate::records::finish(outcome, id, selected.map(|s|&s.publisher), trace_id)
}

pub fn run() -> u8 {
    let cancellation = Cancellation(Arc::new(AtomicBool::new(false)));
    let Ok(_signals) = Signals::install(&cancellation) else {
        return crate::records::finish(Outcome::failed("signal_setup_failed", "Cancellation handlers could not be installed"), None, None, None);
    };
    let Ok(_input_flags) = delivery::Nonblocking::new(libc::STDIN_FILENO) else {
        return crate::records::finish(Outcome::failed("input_read_failed", "Required input could not be read"), None, None, None);
    };
    let Ok(_output_flags) = delivery::Nonblocking::new(libc::STDOUT_FILENO) else {
        return crate::records::finish(Outcome::failed("output_delivery_failed", "Required product channel is unavailable"), None, None, None);
    };
    let frame = match Frames::new().read(&cancellation) {
        Ok(Frame::Request(frame)) => frame,
        Ok(Frame::Cancelled) => return respond(Outcome::cancelled(), None, None, None),
        Ok(Frame::Eof) => return respond(Outcome::failed("input_framing_failed", "Expected one bounded newline-terminated request"), None, None, None),
        Err(error) => return respond(Outcome::failed(if error.kind()==io::ErrorKind::InvalidData {"input_framing_failed"} else {"input_read_failed"}, "Required input acquisition failed"), None, None, None),
    };
    let value = match mrc_discovery_protocol::codec::decode_value(&frame, MAX_INPUT) {
        Ok(value) => value,
        Err(_) => return respond(Outcome::failed("input_invalid", "Malformed JSON request"), None, None, None),
    };
    let id = contract::request_id(&value);
    let admission = match contract::normalize(&value) {
        Ok(admission) => admission,
        Err(error) => return respond(error, None, None, None),
    };
    let selected=Selected{publisher:crate::publication::Publisher::new(&admission.output_targets,admission.trace_id,"mrc-context",mrc_reporting::instance_id()),delivery:admission.result_delivery};
    selected.publisher.emit_surface(mrc_discovery_protocol::output::Kind::Lifecycle,"context.started",&serde_json::json!({}));
    let mut outcome = crate::core::build(admission.build, &cancellation, admission.trace_id, &admission.output_targets);
    if matches!(outcome.status, contract::Status::Completed) {
        let valid=outcome.result.as_ref().and_then(|v|serde_json::from_value::<mrc_discovery_protocol::interfaces::context::ResultData>(v.clone()).ok()).is_some_and(|v|mrc_discovery_protocol::validation::Validate::validate(&v).is_ok());
        if !valid {outcome=Outcome::failed("output_encode_failed","Prepared product violates its wire contract");}
    }
    if matches!(outcome.status, contract::Status::Completed) && serde_json::to_vec(&outcome.response(id.as_deref(), admission.trace_id)).expect("owned product encodes").len()>MAX_OUTPUT {outcome=Outcome::response_limit();}
    if let Some(stats)=&outcome.stats {
        selected.publisher.emit_state(mrc_discovery_protocol::output::Kind::Data,"context.stats",stats);
        if matches!(outcome.status,contract::Status::Completed) {
            selected.publisher.emit_surface(mrc_discovery_protocol::output::Kind::Data,"context.prepared",stats);
        }
    }
    selected.publisher.emit(mrc_discovery_protocol::output::Kind::Diagnostic,&serde_json::json!({"event":"settled","status":outcome.status_name(),"code":outcome.code}));
    respond(outcome,id.as_deref(),Some(&selected),Some(admission.trace_id))
}
