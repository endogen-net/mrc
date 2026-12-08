//! Independent simulator evidence, not MRC Output, Error or State storage.
use serde_json::{Value, json};
use std::{fs::{File, OpenOptions}, io::{self, Write}, os::unix::fs::OpenOptionsExt, path::Path};

pub struct Evidence {
    file: File,
    scenario: String,
    sequence: u64,
    capture_requests: bool,
}

impl Evidence {
    pub fn create(path: &Path, scenario: &str, capture_requests: bool) -> io::Result<Self> {
        let file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)?;
        Ok(Self { file, scenario: scenario.into(), sequence: 0, capture_requests })
    }
    pub(crate) fn record(&mut self, event: &str, exchange: Option<&str>, details: Value) -> io::Result<()> {
        let value = json!({"version":1,"scenario":self.scenario,"sequence":self.sequence,
            "event":event,"exchange":exchange,"details":details});
        let mut bytes = serde_json::to_vec(&value)?;
        bytes.push(b'\n');
        self.file.write_all(&bytes)?;
        self.file.sync_data()?;
        self.sequence += 1;
        Ok(())
    }
    pub(crate) fn request(&mut self, exchange: &str, request: &Value, bytes: usize) -> io::Result<()> {
        let details = if self.capture_requests { json!({"bytes":bytes,"body":request}) }
            else { json!({"bytes":bytes,"body_captured":false}) };
        self.record("request_received", Some(exchange), details)
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    #[test]
    fn required_evidence_write_failure_is_not_ignored() {
        let mut evidence = Evidence {
            file: OpenOptions::new().write(true).open("/dev/full").unwrap(),
            scenario: "full".into(), sequence: 0, capture_requests: false,
        };
        assert!(evidence.record("started",None,json!({})).is_err());
        assert_eq!(evidence.sequence,0);
    }
}
