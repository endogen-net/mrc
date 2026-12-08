//! Gateway-owned network diagnostics. JSON lines on stderr, captured by the
//! service journal, never submitted to MRC Reporting or Error retention.
use crate::network::Rejection;
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Only closed, source-defined (stage, code) keys are used. First occurrence per
/// minute is detailed; repetitions have one count-only summary at the boundary.
#[derive(Default)]
pub struct NetworkLog {
    repeated: BTreeMap<(&'static str, &'static str), u64>,
}
impl NetworkLog {
    pub fn record(&mut self, connection: Option<uuid::Uuid>, error: &Rejection) -> Option<Value> {
        let count = self.repeated.entry((error.stage, error.code)).or_default();
        let first = *count == 0;
        *count = count.saturating_add(1);
        first.then(|| json!({
            "component": "mrc-gateway", "level": "warning", "event": "connection_rejected",
            "connection": connection.map(|id| id.to_string()), "stage": error.stage, "reason": error.code, "facts": error.facts,
        }))
    }
    pub fn flush(&mut self) -> Vec<Value> {
        std::mem::take(&mut self.repeated).into_iter().filter_map(|((stage, code), count)| {
            (count > 1).then(|| json!({
                "component": "mrc-gateway", "level": "warning", "event": "rejections_summarized",
                "stage": stage, "reason": code, "additional_count": count - 1,
            }))
        }).collect()
    }
}
pub fn write(record: Value) {
    eprintln!("{record}");
}
pub fn completed(log: &mut NetworkLog, result: Result<(uuid::Uuid, Result<(), Rejection>), tokio::task::JoinError>) {
    let (connection, error) = match result {
        Ok((_, Ok(()))) => return,
        Ok((id, Err(error))) => (Some(id), error),
        // Do not stringify panic payloads: a dependency could include input.
        Err(_) => (None, Rejection::new("connection", "task_failed")),
    };
    if let Some(record) = log.record(connection, &error) { write(record); }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn repetition_is_bounded_summarized_and_reset() {
        let mut log = NetworkLog::default();
        let error = Rejection::new("tls", "tls_failed");
        let first = log.record(Some(uuid::Uuid::new_v4()), &error).unwrap();
        assert_eq!(first["reason"], "tls_failed");
        assert!(first.to_string().len() < 512);
        for _ in 0..10_000 { assert!(log.record(None, &error).is_none()); }
        let summary = log.flush();
        assert_eq!(summary.len(), 1);
        assert_eq!(summary[0]["additional_count"], 10_000);
        assert!(log.flush().is_empty());
        assert!(log.record(None, &error).is_some());
    }
}
