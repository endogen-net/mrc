//! Required machine response encoding and delivery. No secret-bearing diagnostics.
use serde_json::Value;
use std::io::{self, Write};
use zeroize::{Zeroize, Zeroizing};

pub use mrc_discovery_protocol::interfaces::auth::MAX_RESPONSE_BYTES;

struct BoundedBuffer(Zeroizing<Vec<u8>>);
impl Write for BoundedBuffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_RESPONSE_BYTES - self.0.len() {
            return Err(io::Error::other("response bound exceeded"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> { Ok(()) }
}
fn encode(value: &impl serde::Serialize) -> Option<Zeroizing<Vec<u8>>> {
    let mut buffer = BoundedBuffer(Zeroizing::new(Vec::new()));
    serde_json::to_writer(&mut buffer, value).ok()?;
    Some(buffer.0)
}
/// Encode completely before writing; credentials are erased on every path.
pub fn deliver(response: &mut Value, out: &mut impl Write) -> io::Result<()> {
    let encoded = encode(response);
    if let Some(Value::String(token)) = response.get_mut("result")
        .and_then(|result| result.get_mut("access_token")) { token.zeroize(); }
    let bytes = encoded.ok_or_else(|| io::Error::other("response bound exceeded"))?;
    out.write_all(&bytes)?;
    out.write_all(b"\n")?;
    out.flush()
}
/// Production encoding remains bounded and secret-safe. The typed result is
/// validated at the machine boundary; its credential variant erases on drop.
pub fn encode_product(response: &mrc_discovery_protocol::interfaces::auth::MachineProduct) -> Option<Zeroizing<Vec<u8>>> {
    encode(response)
}

pub use mrc_discovery_protocol::interfaces::auth::product_schema as schema;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn overflow_fails_without_a_fabricated_product_and_erases_credentials() {
        let mut response=json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"result":{"access_token":"a".repeat(MAX_RESPONSE_BYTES)}});
        let mut bytes=Vec::new();
        assert!(deliver(&mut response,&mut bytes).is_err());
        assert!(bytes.is_empty());
        assert!(response["result"]["access_token"].as_str().unwrap().bytes().all(|b|b==0));
    }
    #[test]
    fn typed_credentials_encode_without_untyped_copies_and_stay_bounded() {
        use mrc_discovery_protocol::{component, interfaces::auth};
        let mut product = auth::MachineProduct(component::Product {
            protocol: component::ComponentProtocol::Component, version: 1, trace_id: mrc_discovery_protocol::correlation::TraceId::parse("12345678-1234-4234-8234-123456789abc").unwrap(),
            request_id: Some("correlation".into()),
            result: auth::MachineResult::Credentials(auth::CredentialResult {
                account_id: "account".into(), access_token: "synthetic-token".into(), expires_at: 0,
            }),
        });
        let bytes = encode_product(&product).unwrap();
        let decoded: auth::CredentialProduct = mrc_discovery_protocol::codec::decode(&bytes, MAX_RESPONSE_BYTES).unwrap();
        assert_eq!(decoded.0.request_id.as_deref(), Some("correlation"));
        assert_eq!(decoded.0.result.access_token, "synthetic-token");
        if let auth::MachineResult::Credentials(result) = &mut product.0.result {
            result.access_token = "a".repeat(MAX_RESPONSE_BYTES);
        }
        assert!(encode_product(&product).is_none());
    }
    #[test]
    fn product_has_no_failure_envelope() {
        let mut response=json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"result":{"accounts":[]}});
        let mut bytes=Vec::new(); deliver(&mut response,&mut bytes).unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(),response);
        assert_eq!(schema("status")["required"],json!(["trace_id","protocol","version","result"]));
    }
}
