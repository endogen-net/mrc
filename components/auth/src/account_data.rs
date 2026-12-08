//! Auth-owned independent account-domain selection and provider queries.
//! No model requests, credential substitution, or speculative backend probes.
use crate::{Auth, AuthError, Result, LoginMethod};
use mrc_discovery_protocol::{
    interfaces::auth::{
        AccountData, AccountOutcome, AccountQuery, AccountQueryInput,
    },
    validation::Validate,
};
use serde_json::json;

fn observed() -> Result<u64> {
    u64::try_from(crate::clock::timestamp_ms().map_err(|_| AuthError::ProviderResponse)?)
        .map_err(|_| AuthError::ProviderResponse)
}

impl Auth {
    pub async fn account_query(&self, input: AccountQueryInput) -> Result<AccountData> {
        input.validate().map_err(|_| AuthError::InvalidRequest)?;
        let account = {
            let locked = self.store.lock().await?;
            let id = input.account_id.clone().or_else(|| locked.account_data_default()).ok_or(AuthError::AccountDefaultMissing)?;
            locked.account(&id)?.clone()
        };
        let status = account.status();
        if input.query == AccountQuery::Usage && account.method == LoginMethod::Codex {
            let credentials = self.usable_credentials(&account.id).await?;
            let account = self.store.lock().await?.account(&account.id)?.clone();
            // Tokens are private Auth data; only the structured provider result leaves Auth.
            let work = self.provider.quota(&credentials, &account);
            let (http_status, provider_request_id, payload) = tokio::select! { biased;
                result = work => result?,
                _ = self.cancelled() => return Err(AuthError::Cancelled),
            };
            return Ok(AccountData {
                identity: Some(account.status()), provider_account_id: provider_account_id(&account),
                account_id: account.id, query: input.query, observed_at_ms: observed()?,
                outcome: if (200..300).contains(&http_status) { AccountOutcome::Success } else { AccountOutcome::Rejected },
                http_status: Some(http_status), provider_request_id, payload,
            });
        }
        let (outcome, payload) = match &input.query {
            AccountQuery::Identity => (
                AccountOutcome::Success,
                json!({"provenance":"local_authenticated_metadata","identity":status}),
            ),
            AccountQuery::Usage
            | AccountQuery::ResetCredits
            | AccountQuery::Profile
            | AccountQuery::ThreadUsage { .. }
            | AccountQuery::Workspaces
            | AccountQuery::Settings
            | AccountQuery::Notices
            | AccountQuery::PlanHistory
            | AccountQuery::CreditEvents
            | AccountQuery::Analytics { .. } => (
                AccountOutcome::Unsupported,
                json!({
                    "provenance":"auth_capability",
                    "code":"account_query_not_established_for_grant",
                    "method":account.method,
                    "resource": if account.method == LoginMethod::Dynamic { Some(crate::RESOURCE) } else { None },
                    "required_provider_contract":["endpoint","grant_requirements","response_semantics"],
                    "usage_settings_url":"https://chatgpt.com/settings/usage"
                }),
            ),
        };
        Ok(AccountData {
            identity: Some(status), provider_account_id: provider_account_id(&account),
            account_id: account.id,
            query: input.query,
            observed_at_ms: observed()?,
            outcome,
            http_status: None,
            provider_request_id: None,
            payload,
        })
    }
}
// Quota alone is enabled for the optional Codex-compatible method. Other
// remote operations remain unimplemented until independently established.
impl crate::protocol::Provider {
    async fn quota(&self, credentials: &crate::UsableCredentials, account: &crate::protocol::Account) -> Result<(u16, Option<String>, serde_json::Value)> {
        let mut request = self.client.get(&self.quota_url).bearer_auth(credentials.access_token());
        // This routing hint comes from the ID token validated at login/refresh.
        // It is not an authentication substitute or a locally invented identity.
        if let Some(id) = provider_account_id(account) { request = request.header("ChatGPT-Account-Id", id); }
        let mut response = request.send().await.map_err(|error| AuthError::Network.network(error,"quota_request_or_read"))?;
        let status = response.status().as_u16();
        let request_id = response.headers().get("x-request-id").and_then(|v| v.to_str().ok())
            .filter(|s| s.len() <= 256 && !s.chars().any(char::is_control)).map(str::to_owned);
        const LIMIT: usize = 2 * 1024 * 1024 - 4096;
        if response.content_length().is_some_and(|n| n > LIMIT as u64) { return Err(AuthError::ResponseLimit); }
        let mut bytes = zeroize::Zeroizing::new(Vec::new());
        while let Some(chunk) = response.chunk().await.map_err(|error| AuthError::Network.network(error,"quota_request_or_read"))? {
            if bytes.len() + chunk.len() > LIMIT { return Err(AuthError::ResponseLimit); }
            bytes.extend_from_slice(&chunk);
        }
        let payload = match serde_json::from_slice::<serde_json::Value>(&bytes) {
            Ok(value) => value,
            Err(_) if !(200..300).contains(&status) => serde_json::Value::String(std::str::from_utf8(&bytes).map_err(|error| AuthError::ProviderResponse.safe_native(&error,"decode_quota_text"))?.to_owned()),
            Err(error) => return Err(AuthError::ProviderResponse.json_error(&error,"decode_quota_response")),
        };
        // Never publish credentials echoed by a misbehaving upstream.
        let echoes_credentials = std::str::from_utf8(&bytes).is_ok_and(|body| {
            body.contains(credentials.access_token()) || account.tokens.as_ref().is_some_and(|tokens| {
                body.contains(tokens.refresh_token.expose()) || body.contains(tokens.id_token.expose())
            })
        });
        if contains_secrets(&payload) || echoes_credentials {
            return Err(AuthError::ProviderResponse);
        }
        if !(200..300).contains(&status) {
            let error=AuthError::ProviderResponse.with_facts(json!({"phase":"quota_response","http_status":status,"provider_request_id":request_id,"account_id":account.id,"payload":payload,"coverage":{"payload":"credential_fields_and_known_tokens_checked"}}).as_object().unwrap().clone());
            let _=error.report_observation(&self.reporting);
        }
        Ok((status, request_id, payload))
    }
}
fn provider_account_id(account: &crate::protocol::Account) -> Option<String> {
    use base64::Engine;
    let token = &account.tokens.as_ref()?.id_token;
    let payload = token.expose().split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(payload).ok()?;
    let claims: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let id = claims.get("https://api.openai.com/auth")?.get("chatgpt_account_id")?.as_str()?;
    (!id.is_empty() && id.len() <= 256 && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')).then(|| id.to_owned())
}
fn contains_secrets(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Object(map) => map.iter().any(|(key, value)| {
            matches!(key.to_ascii_lowercase().as_str(), "access_token" | "refresh_token" | "id_token" | "authorization" | "cookie" | "set-cookie" | "client_secret") || contains_secrets(value)
        }),
        serde_json::Value::Array(values) => values.iter().any(contains_secrets),
        _ => false,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use std::time::Duration;
    #[test]
    fn selected_socket_gets_complete_product_and_missing_field_is_silent() {
        use mrc_discovery_protocol::{
            component,
            interfaces::auth::{MachineProduct, MachineResult},
            output::{Kind, Record, ResultDelivery, Selection, Target},
        };
        use std::{
            io::{BufRead, BufReader},
            os::unix::net::UnixListener,
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("selected.sock");
        let absent = dir.path().join("absent.sock");
        let listener = UnixListener::bind(&path).unwrap();
        listener.set_nonblocking(true).unwrap();
        let silent = UnixListener::bind(&absent).unwrap();
        silent.set_nonblocking(true).unwrap();
        let target = |id: &str, path: &std::path::Path, field: &str| Target {
            producer_sockets:Default::default(), id: id.into(),
            socket_path: path.display().to_string(),
            select: Selection {
                kinds: vec![Kind::Data],
                components: vec!["mrc-auth".into()],
                surfaces: vec!["account.data".into()],
                fields: vec![field.into()],
            },
        };
        let trace =
            mrc_discovery_protocol::TraceId::parse("12345678-1234-4234-8234-123456789abc").unwrap();
        let payload: Value =
            serde_json::from_str(include_str!("../tests/fixtures/account-data/usage.json"))
                .unwrap();
        let product = MachineProduct(component::Product {
            protocol: component::ComponentProtocol::Component,
            version: 1,
            trace_id: trace,
            request_id: Some("query-request".into()),
            result: MachineResult::AccountData(AccountData {
                identity: None, provider_account_id: None,
                account_id: "selected-local".into(),
                query: AccountQuery::Usage,
                observed_at_ms: 1,
                outcome: AccountOutcome::Success,
                http_status: Some(200),
                provider_request_id: None,
                payload: payload.clone(),
            }),
        });
        let mut records = crate::records::Records::new();
        records.trace_id = Some(trace);
        records.select(
            &[
                target("all", &path, ""),
                target("absent", &absent, "/result/payload/missing"),
            ],
            ResultDelivery::Stdout,
        );
        records.publish_surface(Kind::Data, "account.data", &product);
        drop(records);
        let (stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let mut line = String::new();
        BufReader::new(stream).read_line(&mut line).unwrap();
        let record: Record = serde_json::from_str(&line).unwrap();
        assert_eq!(record.surface, "account.data");
        assert_eq!(record.trace_id, trace);
        assert_eq!(record.values[""]["request_id"], "query-request");
        assert_eq!(record.values[""]["result"]["payload"], payload);
        assert!(silent.accept().is_err());
    }
}
