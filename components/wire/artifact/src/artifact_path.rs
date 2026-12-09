//! Lossless Unix path representation and pure relative-path validation.
use crate::validation::Invalid;
type Result<T> = std::result::Result<T, Invalid>;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(untagged)]
pub enum PathValue {
    Text(String),
    Bytes(Encoded),
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Encoded {
    pub base64: String,
}
impl PathValue {
    pub fn from_bytes(bytes: &[u8]) -> Self {
        match std::str::from_utf8(bytes) {
            Ok(s) => Self::Text(s.into()),
            Err(_) => Self::Bytes(Encoded {
                base64: STANDARD.encode(bytes),
            }),
        }
    }
    pub fn bytes(&self) -> Result<Vec<u8>> {
        match self {
            Self::Text(s) => Ok(s.as_bytes().to_vec()),
            Self::Bytes(b) => STANDARD
                .decode(&b.base64)
                .map_err(|_| Invalid("invalid path base64")),
        }
    }
    pub fn relative(&self) -> Result<Vec<u8>> {
        let bytes = self.bytes()?;
        validate_relative(&bytes)?;
        Ok(bytes)
    }
}
pub fn validate_relative(bytes: &[u8]) -> Result<()> {
    if bytes.contains(&0)
        || bytes.len() > 4096
        || bytes
            .split(|b| *b == b'/')
            .any(|c| c.is_empty() || c == b"." || c == b"..")
    {
        return Err(Invalid(
            "path must be nonempty, relative, <=4096 bytes, with no NUL, empty, dot or parent components",
        ));
    }
    Ok(())
}

