use crate::error::Result;
use serde::{Serialize,Deserialize};
pub use mrc_discovery_protocol::interfaces::artifact::{PathValue,Encoded};
pub fn validate_relative(bytes:&[u8])->Result<()> { mrc_discovery_protocol::interfaces::artifact::validate_relative(bytes).map_err(Into::into) }
/// Validated artifact-relative Unix bytes, not a wire path representation.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(transparent)]
pub struct RelativePath(Vec<u8>);
impl RelativePath {
    /// Filesystem and stored-metadata paths are new input boundaries.
    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self> {
        validate_relative(&bytes)?;
        Ok(Self(bytes))
    }
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}
impl Serialize for RelativePath {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        PathValue::from_bytes(&self.0).serialize(serializer)
    }
}
