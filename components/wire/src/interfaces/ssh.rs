//! Explicit OpenSSH configuration; protocol-only, no transport implementation.
use serde::{Serialize,Deserialize};
use schemars::JsonSchema;
use std::path::PathBuf;
use crate::validation::{Validate,Invalid};
/// Connection requirements shared by invocation transport and Broker exports. No transient socket paths.
#[derive(Debug,Clone,PartialEq,Eq,Serialize,Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Connection {
    /// Absolute path to the selected OpenSSH executable.
    #[schemars(extend("x-mrc-sensitive"=false))]
    pub ssh_binary:PathBuf,
    /// OpenSSH host alias or destination; connection credentials remain in SSH configuration.
    #[schemars(extend("x-mrc-sensitive"=false))]
    pub destination:String,
    /// Absolute path to the caller-selected SSH configuration file.
    #[schemars(extend("x-mrc-sensitive"=false))]
    pub config_file:PathBuf,
}
impl Validate for Connection {
    fn validate(&self)->Result<(),Invalid>{
        for p in [&self.ssh_binary,&self.config_file]{super::invocation::absolute(p.to_str().ok_or(Invalid("UTF-8 path required"))?)?;}
        if self.destination.is_empty() || self.destination.len()>256 || self.destination.starts_with('-') || self.destination.chars().any(|c|c.is_control()||c.is_whitespace()) {return Err(Invalid("invalid SSH destination"));}
        Ok(())
    }
}
#[derive(Debug,Clone,PartialEq,Eq,Serialize,Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Export {
    /// Absolute path to the selected OpenSSH executable.
    #[schemars(extend("x-mrc-sensitive"=false))]
    pub ssh_binary:PathBuf,
    /// OpenSSH host alias or destination; connection credentials remain in SSH configuration.
    #[schemars(extend("x-mrc-sensitive"=false))]
    pub destination:String,
    /// Absolute path to the caller-selected SSH configuration file.
    #[schemars(extend("x-mrc-sensitive"=false))]
    pub config_file:PathBuf,
    pub control_path:PathBuf,
    pub remote_socket:PathBuf,
}
impl Validate for Export {
    fn validate(&self)->Result<(),Invalid>{
        for p in [&self.ssh_binary,&self.config_file]{super::invocation::absolute(p.to_str().ok_or(Invalid("UTF-8 path required"))?)?;}
        super::runtime_gate::socket(&self.control_path)?;
        super::runtime_gate::socket(&self.remote_socket)?;
        if self.destination.is_empty() || self.destination.starts_with('-') || self.destination.chars().any(|c|c.is_whitespace()||c=='\0') {return Err(Invalid("invalid SSH destination"));} Ok(())
    }
}
