pub use mrc_wire_broker::tool_broker::*;
pub const COMPONENT: &str = if crate::CLIENT {
    CLIENT_COMPONENT
} else {
    TOOL_COMPONENT
};
