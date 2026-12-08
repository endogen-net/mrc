//! Entry owns the required exchange; common Reporting owns stderr delivery.
use libc as c;
use protocol::message::{ErrorCode, ErrorOutcome, Settlement};
use serde_json::{Value, json};
use std::{
    io,
    time::{Duration, Instant},
};
pub struct Records {
    pub trace_id: Option<protocol::TraceId>,
    pub request_id: Option<String>,
    pub operation: Option<String>,
    pub operation_facts: serde_json::Map<String, Value>,
    pub instance_id: String,
    publisher: Option<crate::publication::Publisher>,
    pub result_delivery: protocol::output::ResultDelivery,
    pub causes: Vec<String>,
    pub dependencies: Vec<protocol::report::ObservationRef>,
    delivery_failed: bool,
}
impl Records {
    pub fn new() -> Self {
        Self {
            trace_id: None,
            request_id: None,
            operation: None,
            operation_facts: Default::default(),
            instance_id: mrc_reporting::instance_id().into(),
            publisher: None,
            result_delivery: Default::default(),
            causes: Vec::new(),
            dependencies: Vec::new(),
            delivery_failed: false,
        }
    }
    pub fn select(
        &mut self,
        targets: &[protocol::output::Target],
        delivery: protocol::output::ResultDelivery,
    ) {
        self.result_delivery = delivery;
        if let Some(trace) = self.trace_id {
            self.publisher = Some(crate::publication::Publisher::new(
                targets,
                trace,
                crate::contract::COMPONENT,
                &self.instance_id,
            ));
        }
    }
    pub fn publish(&self, kind: protocol::output::Kind, value: &impl serde::Serialize) {
        if let Some(p) = &self.publisher {
            p.emit(kind, value);
        }
    }
    pub fn deliver_product(&self, bytes: &[u8]) -> io::Result<()> {
        if let Ok(value) = serde_json::from_slice::<Value>(bytes) {
            self.publish(protocol::output::Kind::Result, &value);
        }
        if self.result_delivery == protocol::output::ResultDelivery::Stdout {
            deliver(1, bytes)
        } else {
            Ok(())
        }
    }
    pub fn references(&mut self, result: &Value) {
        self.causes = result
            .get("causes")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();
        self.dependencies = result
            .get("dependencies")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();
    }
    pub fn error(
        &mut self,
        code: ErrorCode,
        outcome: ErrorOutcome,
        uncertain: bool,
        details: Option<Value>,
    ) -> io::Result<()> {
        if self.delivery_failed {
            return Err(io::Error::other("report delivery already failed"));
        }
        let mut facts = self.operation_facts.clone();
        match details {
            None => {}
            Some(Value::Object(details)) => facts.extend(details),
            Some(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "owner facts must be an object",
                ));
            }
        };
        let context =
            mrc_reporting::Reporter::new(crate::contract::COMPONENT, env!("CARGO_PKG_VERSION"))
                .context(
                    self.trace_id,
                    self.request_id.clone(),
                    self.operation.clone(),
                );
        let mut header = context.header(
            protocol::report::Level::Error,
            protocol::report::Disposition::Terminal,
            code.as_str(),
            "Runtime operation did not complete; inspect linked dependency reports and recovery facts",
            facts,
        )?;
        header.outcome = Some(outcome);
        header.settlement = uncertain.then_some(Settlement::Uncertain);
        if !self.causes.is_empty() {
            header.causes = Some(self.causes.clone());
        }
        if !self.dependencies.is_empty() {
            header.dependencies = Some(self.dependencies.clone());
        }
        match context.emit(header) {
            Ok(report) => {
                self.publish(
                    protocol::output::Kind::Error,
                    &mrc_reporting::projection(report.header()),
                );
                self.causes = vec![report.id().into()];
                Ok(())
            }
            Err(e) => {
                self.delivery_failed = true;
                Err(e)
            }
        }
    }
}
pub fn deliver(fd: i32, bytes: &[u8]) -> io::Result<()> {
    let flags = unsafe { c::fcntl(fd, c::F_GETFL) };
    if flags < 0 || unsafe { c::fcntl(fd, c::F_SETFL, flags | c::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    let result = (|| {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut offset = 0;
        while offset < bytes.len() {
            if Instant::now() >= deadline {
                return Err(io::Error::other("delivery timeout"));
            }
            let n = unsafe { c::write(fd, bytes[offset..].as_ptr().cast(), bytes.len() - offset) };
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
            let mut poll = c::pollfd {
                fd,
                events: c::POLLOUT,
                revents: 0,
            };
            unsafe {
                c::poll(&mut poll, 1, 20);
            }
        }
        Ok(())
    })();
    if unsafe { c::fcntl(fd, c::F_SETFL, flags) } < 0 {
        return Err(io::Error::last_os_error());
    }
    result
}
pub fn metadata() -> Value {
    json!({"requests_per_process":1,"exits":{"success":0,"production_failure":1,"input_rejection":2,"delivery_failure":3},
 "messages":protocol::execution::ReportStream::new(),
 "observations":{"schema":protocol::schemas::observation(),"max_record_bytes":65536,"max_records":257,"max_total_bytes":1048576+65536},
 "budgets":{"required_delivery_ms":5000,"cleanup_ms":2000,"optional_connect_ms":0,"optional_write_ms":200,"optional_buffer_bytes":35651584+65536,
 "lifecycle":{"cancellation":"stop further effects and settle owned children; failed cleanup is uncertain","partial_output":"not success without exit 0 and complete validated product","optional_sockets":"selected targets propagated explicitly; direct publication; bounded best-effort reconnect for later records","delivery":"nonblocking pipes/sockets bounded; regular filesystem/device calls remain OS-bound"}}})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn malformed_error_records_fail_before_delivery() {
        let mut records = Records::new();
        assert!(
            records
                .error(ErrorCode::Cancelled, ErrorOutcome::Cancelled, true, None)
                .is_err()
        );
        assert!(
            records
                .error(
                    ErrorCode::InvalidRequest,
                    ErrorOutcome::Rejected,
                    false,
                    Some(json!("not an object"))
                )
                .is_err()
        );
        records.request_id = Some(String::new());
        assert!(
            records
                .error(
                    ErrorCode::InvalidRequest,
                    ErrorOutcome::Rejected,
                    false,
                    None
                )
                .is_err()
        );
    }
}
