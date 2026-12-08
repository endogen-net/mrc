//! Versioned provider-owned replay. All output item fields are retained verbatim.
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
#[derive(Debug, Clone, Serialize)]
pub struct Replay {
    version: u8,
    provider: String,
    output: Vec<Value>,
}
impl Replay {
    pub(crate) fn new(output: Vec<Value>) -> Self {
        Self {
            version: crate::definitions::WIRE_VERSION,
            provider: crate::definitions::REPLAY_PROVIDER.into(),
            output,
        }
    }
    pub(crate) fn output(&self) -> &[Value] {
        &self.output
    }
}
impl<'de> Deserialize<'de> for Replay {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let mut value = Value::deserialize(d)?;
        crate::definitions::replay()
            .validate(&mut value)
            .map_err(|e| serde::de::Error::custom(e.code))?;
        let w: WireReplay = serde_json::from_value(value).map_err(serde::de::Error::custom)?;
        Ok(w.normalize())
    }
}

// Private wire conversion shared by standalone replay decoding and the complete
// request boundary; both validate before calling normalize.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct WireReplay {
    version: u8,
    provider: String,
    output: Vec<Value>,
}
impl WireReplay {
    pub(crate) fn normalize(self) -> Replay {
        let _ = (self.version, self.provider);
        Replay::new(self.output)
    }
}
