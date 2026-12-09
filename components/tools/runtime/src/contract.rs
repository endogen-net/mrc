pub use mrc_wire_routing::tool_runtime::*;
pub const COMPONENT: &str = if crate::CLIENT {
    CLIENT_COMPONENT
} else {
    TOOL_COMPONENT
};
