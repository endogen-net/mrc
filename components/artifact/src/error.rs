use serde::Serialize;
use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Debug, Serialize)]
pub struct Error {
    #[serde(skip)] pub facts:serde_json::Map<String,Value>,
    pub code: &'static str,
    pub message: String,
    #[serde(skip)]
    pub uncertain: bool,
    #[serde(skip)]
    pub effects: Option<Value>,
}
pub type Result<T> = std::result::Result<T, Error>;
impl Error {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self { facts:Default::default(), code, message: message.into(), uncertain: false, effects: None }
    }
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new("invalid_request", message)
    }
    pub fn with_effects(mut self, effects: Value) -> Self {
        self.effects = Some(effects); self
    }
}
pub fn check_cancel(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Relaxed) {
        Err(Error::new("cancelled", "artifact operation cancelled"))
    } else { Ok(()) }
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}
impl std::error::Error for Error {}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self { {let mut error=Self::new("io_error","Native filesystem operation failed");error.facts=mrc_reporting::io_facts(&e);error} }
}
impl From<rustix::io::Errno> for Error {
    fn from(e: rustix::io::Errno) -> Self { std::io::Error::from(e).into() }
}
impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self { {let mut error=Self::new("invalid_json","Stored JSON could not be decoded");error.facts=serde_json::json!({"native":{"message":e.to_string(),"line":e.line(),"column":e.column()}}).as_object().unwrap().clone();error} }
}

impl From<mrc_discovery_protocol::validation::Invalid> for Error {
 fn from(error:mrc_discovery_protocol::validation::Invalid)->Self {Self::invalid(error.0)}
}
