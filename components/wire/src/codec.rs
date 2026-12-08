//! Strict JSON decoding: serde_json's default Value accepts duplicate keys.
//! Decode into a value with explicit duplicate rejection at every object.
use serde::{Deserialize, Deserializer, Serialize, de::{self, MapAccess, SeqAccess, Visitor}};
use serde_json::{Map, Value};
use std::fmt;

pub(crate) struct StrictValue(pub(crate) Value);
impl<'de> Deserialize<'de> for StrictValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Json;
        impl<'de> Visitor<'de> for Json {
            type Value = StrictValue;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result { f.write_str("JSON without duplicate keys") }
            fn visit_bool<E: de::Error>(self, v: bool) -> Result<StrictValue, E> { Ok(StrictValue(v.into())) }
            fn visit_i64<E: de::Error>(self, v: i64) -> Result<StrictValue, E> { Ok(StrictValue(v.into())) }
            fn visit_u64<E: de::Error>(self, v: u64) -> Result<StrictValue, E> { Ok(StrictValue(v.into())) }
            fn visit_f64<E: de::Error>(self, v: f64) -> Result<StrictValue, E> {
                serde_json::Number::from_f64(v).map(|n| StrictValue(Value::Number(n)))
                    .ok_or_else(|| E::custom("invalid number"))
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<StrictValue, E> { Ok(StrictValue(v.into())) }
            fn visit_string<E: de::Error>(self, v: String) -> Result<StrictValue, E> { Ok(StrictValue(v.into())) }
            fn visit_unit<E: de::Error>(self) -> Result<StrictValue, E> { Ok(StrictValue(Value::Null)) }
            fn visit_none<E: de::Error>(self) -> Result<StrictValue, E> { Ok(StrictValue(Value::Null)) }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<StrictValue, A::Error> {
                let mut values = Vec::new();
                while let Some(StrictValue(v)) = seq.next_element()? { values.push(v); }
                Ok(StrictValue(Value::Array(values)))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<StrictValue, A::Error> {
                let mut values = Map::new();
                while let Some(key) = map.next_key::<String>()? {
                    if values.contains_key(&key) { return Err(de::Error::custom("duplicate object key")); }
                    let StrictValue(value) = map.next_value()?;
                    values.insert(key, value);
                }
                Ok(StrictValue(Value::Object(values)))
            }
        }
        deserializer.deserialize_any(Json)
    }
}
/// Native decoding failure, retained by the consuming owner. Credential-bearing
/// products must use only `location()` and exclude the source bytes/message.
#[derive(Debug)]
pub enum DecodeError { Json(serde_json::Error), Shape(serde_json::Error), Validation(crate::validation::Invalid) }
impl std::fmt::Display for DecodeError {fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result{match self{Self::Json(e)|Self::Shape(e)=>e.fmt(f),Self::Validation(e)=>e.fmt(f)}}}
impl std::error::Error for DecodeError {fn source(&self)->Option<&(dyn std::error::Error+'static)>{Some(match self{Self::Json(e)|Self::Shape(e)=>e,Self::Validation(e)=>e})}}
impl DecodeError {
 pub fn location(&self)->Value{match self{Self::Json(e)|Self::Shape(e)=>serde_json::json!({"stage":if matches!(self,Self::Json(_)){"json"}else{"shape"},"line":e.line(),"column":e.column(),"category":format!("{:?}",e.classify())}),Self::Validation(e)=>serde_json::json!({"stage":"validation","reason":e.0})}}
}
pub fn decode_value_detailed(bytes:&[u8],max_bytes:usize)->Result<Value,DecodeError>{
 if bytes.len()>max_bytes{return Err(DecodeError::Validation(crate::validation::Invalid("document exceeds byte limit")));}
 serde_json::from_slice::<StrictValue>(bytes).map(|value|value.0).map_err(DecodeError::Json)
}
pub fn decode_detailed<T>(bytes:&[u8],max_bytes:usize)->Result<T,DecodeError>
where T:serde::de::DeserializeOwned+crate::validation::Validate{
 let value=decode_value_detailed(bytes,max_bytes)?;
 let decoded:T=serde_json::from_value(value).map_err(DecodeError::Shape)?;
 decoded.validate().map_err(DecodeError::Validation)?;Ok(decoded)
}
/// Decode an unambiguous JSON value for boundaries that retain rejected
/// correlation before decoding their named interface. No I/O or payload logging.
pub fn decode_value(bytes: &[u8], max_bytes: usize) -> Result<Value, crate::validation::Invalid> {
    use crate::validation::Invalid;
    if bytes.len() > max_bytes { return Err(Invalid("document exceeds byte limit")); }
    serde_json::from_slice::<StrictValue>(bytes)
        .map(|value| value.0).map_err(|_| Invalid("invalid JSON or duplicate keys"))
}

/// Decode one JSON document (without transport framing). The caller owns I/O
/// and supplies its declared byte limit. Diagnostics never include payloads.
pub fn decode<T>(bytes: &[u8], max_bytes: usize) -> Result<T, crate::validation::Invalid>
where T: serde::de::DeserializeOwned + crate::validation::Validate {
    use crate::validation::Invalid;
    let value = decode_value(bytes, max_bytes)?;
    let decoded: T = serde_json::from_value(value)
        .map_err(|_| Invalid("invalid wire shape"))?;
    decoded.validate()?;
    Ok(decoded)
}

/// Validate and encode a document before delivery. No framing or I/O is owned here.
pub fn encode<T>(value: &T, max_bytes: usize) -> Result<Vec<u8>, crate::validation::Invalid>
where T: Serialize + crate::validation::Validate {
    use crate::validation::Invalid;
    value.validate()?;
    let bytes = serde_json::to_vec(value).map_err(|_| Invalid("cannot encode wire shape"))?;
    if bytes.len() > max_bytes { return Err(Invalid("document exceeds byte limit")); }
    Ok(bytes)
}
