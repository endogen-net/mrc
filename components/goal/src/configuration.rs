//! Goal-owned storage selection and local host identity.
use crate::error::{Error, Result};
pub fn database_path()->Result<String>{
 let path=mrc_entry_config::ordinary().and_then(|entry|entry.installed_goal()).map_err(|e|Error::invalid(e.to_string()))?;
 path.into_os_string().into_string().map_err(|_|Error::invalid("Goal path must be UTF-8"))
}
pub fn hostname() -> Result<String> {
    let mut bytes = [0u8; 256];
    if unsafe { libc::gethostname(bytes.as_mut_ptr().cast(), bytes.len()) } != 0 { return Err(Error::invalid(format!("Could not read hostname: {}", std::io::Error::last_os_error()))); }
    let end = bytes.iter().position(|b| *b == 0).ok_or_else(|| Error::invalid("Hostname exceeds limit"))?;
    let host = String::from_utf8(bytes[..end].to_vec()).map_err(|_| Error::invalid("Hostname must be UTF-8"))?;
    mrc_discovery_protocol::interfaces::state::identifier(&host)?; Ok(host)
}
