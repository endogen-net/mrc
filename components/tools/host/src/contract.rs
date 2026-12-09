pub use mrc_wire_management::tool_host::*;
pub const COMPONENT: &str = if crate::CLIENT { CLIENT_COMPONENT } else { TOOL_COMPONENT };
