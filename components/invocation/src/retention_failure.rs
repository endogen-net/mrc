//! Transient evidence for a failed required archive delivery. Not an emergency
//! journal: only an entry owner may install a durable failure receiver.
use std::io::{self, Read, Seek, Write};
use serde_json::Value;
use mrc_reporting::{Context, report::{Attachment, Representation, EndedBy}};

pub type Receiver = Box<dyn FnOnce(Value, &mut dyn Read) -> io::Result<()> + Send>;
#[derive(Default)]
pub struct Evidence {
    file: Option<std::fs::File>,
    pub bytes: u64,
    pub error: Option<Value>,
}
impl Evidence {
    pub fn push(&mut self, bytes: &[u8]) {
        if self.error.is_some() { return; }
        let result = (|| -> io::Result<()> {
            // Unlinked, private scratch file. Bounded RAM; no durable fallback log.
            if self.file.is_none() { self.file = Some(tempfile::tempfile()?); }
            self.file.as_mut().unwrap().write_all(bytes)?;
            self.bytes += bytes.len() as u64;
            Ok(())
        })();
        if let Err(error) = result { self.error = Some(serde_json::json!(mrc_reporting::io_facts(&error))); }
    }
    pub fn reader(&mut self) -> io::Result<Box<dyn Read + '_>> {
        match &mut self.file {
            Some(file) => { file.rewind()?; Ok(Box::new(file)) },
            None => Ok(Box::new(io::empty())),
        }
    }
    pub fn deliver(&mut self, context: &Context, code: &str, mut facts: Value, receiver: Option<Receiver>) -> io::Result<()> {
        facts["available_bytes"] = self.bytes.into();
        if let Some(error) = &self.error { facts["evidence_capture_failure"] = error.clone(); }
        if let Some(receiver) = receiver { return receiver(facts, &mut self.reader()?); }
        let mut header = context.header(mrc_reporting::report::Level::Error,
            mrc_reporting::report::Disposition::Observation, code,
            "Observed dependency evidence", facts.as_object().unwrap().clone())?;
        header.attachments = Some(vec![Attachment { name: "original_stderr".into(),
            source: "dependency.stderr".into(), media_type: "application/octet-stream".into(),
            representation: Representation::ObservedBytes, transformations: None }]);
        let complete = facts["eof"] == true && self.error.is_none();
        let count = self.bytes;
        let mut report = context.emit(header)?;
        let mut attachment = report.attachment("original_stderr")?;
        io::copy(&mut self.reader()?, &mut attachment)?;
        attachment.finish(complete, if complete { EndedBy::Eof } else { EndedBy::Unavailable }, Some(count))?;
        Ok(())
    }
}
