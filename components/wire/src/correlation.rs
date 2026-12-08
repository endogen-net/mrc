//! Activity correlation only. Initiators generate IDs and emitters read clocks;
//! Wire neither generates IDs nor timestamps, and never invents missing values.
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use crate::validation::Invalid;

/// One activity-wide UUID, propagated unchanged across executable calls.
/// The wire spelling is the conventional 36-character hyphenated UUID.
/// Uppercase hex is accepted; serialization uses canonical lowercase.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TraceId(uuid::Uuid);
impl TraceId {
    pub fn parse(value: &str) -> Result<Self, Invalid> {
        if value.len() != 36 || [8, 13, 18, 23].iter().any(|i| value.as_bytes()[*i] != b'-') {
            return Err(Invalid("trace_id must be a hyphenated UUID"));
        }
        uuid::Uuid::parse_str(value).map(Self).map_err(|_| Invalid("invalid trace_id UUID"))
    }
}
impl std::str::FromStr for TraceId {
    type Err = Invalid;
    fn from_str(value: &str) -> Result<Self, Invalid> { Self::parse(value) }
}
impl std::fmt::Display for TraceId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { self.0.hyphenated().fmt(f) }
}
impl Serialize for TraceId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}
impl<'de> Deserialize<'de> for TraceId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::parse(&String::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}
impl schemars::JsonSchema for TraceId {
    fn schema_name() -> std::borrow::Cow<'static, str> { "TraceId".into() }
    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schema().try_into().expect("trace ID schema")
    }
}
pub fn schema() -> serde_json::Value {
    serde_json::json!({"type":"string", "format":"uuid",
        "pattern":"^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$"})
}
/// UTC Unix epoch milliseconds. Signed integer, not a duration or ordering proof.
/// Emitters obtain the value; forwarded records keep their original timestamp.
pub type TimestampMs = i64;

/// Admission for boundaries using operation-specific normalization. Check the
/// required trace before normalizing operation input; never generate a fallback.
pub(crate) fn required_trace(value: &serde_json::Value) -> Result<TraceId, Invalid> {
    TraceId::parse(value.get("trace_id").and_then(serde_json::Value::as_str)
        .ok_or(Invalid("missing or invalid trace_id"))?)
}

// Integer-token spelling is enforced by Serde; JSON Schema treats 1.0 as the
// mathematical integer 1, so the projection declares that runtime restriction.
pub(crate) fn timestamp_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    serde_json::json!({"type":"integer", "minimum":TimestampMs::MIN, "maximum":TimestampMs::MAX,
        "x-mrc-runtime-constraints":[{"id":"signed-integer-token",
            "description":"Signed 64-bit JSON integer token for Unix epoch milliseconds; no floating-point/exponent notation or string coercion."}]})
        .try_into().expect("timestamp schema")
}
