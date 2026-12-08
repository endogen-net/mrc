use crate::{LoginMethod, AccountStatus, AuthError, Result, Secret, UsableCredentials, now};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode, decode_header, jwk::JwkSet};
use rand::{RngCore, rngs::OsRng};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fmt,
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;
use url::Url;
use uuid::Uuid;
use zeroize::Zeroizing;

pub const RESOURCE: &str = "https://api.openai.com/v1";
// Protocol reference: openai/codex 61469096fe086ccdbe87c06f9efc4ee59a4b51fe,
// codex-rs/login/src/server.rs. MRC intentionally requests only identity/offline
// scopes (no connectors), adds an OIDC nonce, and identifies its origin as MRC.
pub(crate) const CODEX_CLIENT: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
const CODEX_SCOPES: &str = "openid profile email offline_access";
const BOOTSTRAP: &str = "dynamic_agent_client";
const SCOPES: &str =
    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
const MAX_BODY: usize = 256 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);

#[cfg(test)]
mod reporting_tests {
    use super::*;
    use tokio::{io::{AsyncReadExt, AsyncWriteExt}, net::TcpListener};

    #[tokio::test]
    async fn token_timeout_retains_policy_and_safe_explanation_without_replay() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0u8; 4096];
            assert!(socket.read(&mut request).await.unwrap() > 0);
            // Exercise the actual configured total timeout, not an invented
            // DNS/TCP/TLS subphase or a test-specific production policy.
            tokio::time::sleep(REQUEST_TIMEOUT + Duration::from_secs(2)).await;
            assert!(tokio::time::timeout(Duration::from_millis(50), listener.accept()).await.is_err());
        });
        let provider = Provider::at(&base).unwrap();
        let result = tokio::time::timeout(REQUEST_TIMEOUT + Duration::from_secs(1),
            provider.token_request(&[("grant_type", "authorization_code"), ("code", "synthetic-secret")], false)).await.unwrap();
        let failure = match result { Err(error) => error, Ok(_) => panic!("unexpected token success") };
        assert!(failure.uncertain);
        assert_eq!(failure.error.public_message(), "Authentication could not complete: token request timed out");
        let AuthError::Evidence { facts, .. } = &failure.error else { panic!("missing native facts") };
        assert_eq!(facts["grant"], "authorization_code");
        assert_eq!(facts["refresh"], false);
        assert_eq!(facts["connect_timeout_ms"], 8000);
        assert_eq!(facts["request_timeout_ms"], 15000);
        assert!(facts["elapsed_ms"].as_u64().unwrap() >= 14000);
        assert_eq!(facts["transport_classification"], "delivery_unknown");
        assert_eq!(facts["timeout"], true);
        assert!(!serde_json::to_string(facts).unwrap().contains("synthetic-secret"));
        assert!(!failure.error.public_message().contains("synthetic-secret"));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn token_rejection_is_not_reported_as_timeout_or_echoed() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0u8; 4096];
            assert!(socket.read(&mut request).await.unwrap() > 0);
            let body = r#"{"error":"invalid_grant","error_description":"synthetic-secret"}"#;
            let response = format!("HTTP/1.1 400 Bad Request\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            socket.write_all(response.as_bytes()).await.unwrap();
        });
        let provider = Provider::at(&base).unwrap();
        let failure = match provider.token_request(&[("refresh_token", "synthetic-secret")], true).await {
            Err(error) => error, Ok(_) => panic!("unexpected token success")
        };
        assert!(!failure.uncertain);
        assert_eq!(failure.error.category(), &AuthError::ReauthenticationRequired);
        assert!(!failure.error.public_message().contains("timed out"));
        assert!(!format!("{:?}", failure.error).contains("synthetic-secret"));
        server.await.unwrap();
    }
}

// Only proven non-delivery or an explicit OAuth rejection permits another refresh.
// All failures after possible token issuance retain the durable refresh intent.
pub(crate) struct TokenFailure {
    pub error: AuthError,
    pub uncertain: bool,
}
impl TokenFailure {
    fn rejected(error: AuthError) -> Self { Self { error, uncertain: false } }
}
impl From<AuthError> for TokenFailure {
    fn from(error: AuthError) -> Self { Self { error, uncertain: true } }
}

#[derive(Clone)]
pub(crate) struct Provider {
    pub(crate) reporting: mrc_reporting::Context,
    pub(crate) client: reqwest::Client,
    pub(crate) quota_url: String,
    authorize: String,
    token: String,
    jwks: String,
    discovery: String,
    issuer: String,
}
impl Provider {
    pub(crate) fn production() -> Result<Self> {
        Self::at("https://auth.openai.com")
    }
    pub(crate) fn at(base: &str) -> Result<Self> {
        Ok(Self {
            reporting: mrc_reporting::Reporter::new("mrc-auth",env!("CARGO_PKG_VERSION")).context(None,None,None),
            client: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(REQUEST_TIMEOUT)
                .connect_timeout(CONNECT_TIMEOUT)
                .user_agent("mrc-auth/0.1 MRC")
                .build()
                .map_err(|error| AuthError::Network.network(error,"provider_request"))?,
            quota_url: "https://chatgpt.com/backend-api/wham/usage".into(),
            authorize: format!("{base}/api/accounts/authorize"),
            token: format!("{base}/api/accounts/oauth/token"),
            jwks: format!("{base}/.well-known/jwks.json"),
            discovery: format!("{base}/.well-known/openid-configuration"),
            issuer: base.to_owned(),
        })
    }
    fn for_method(&self, method: LoginMethod) -> Self {
        let mut provider = self.clone();
        if method == LoginMethod::Codex {
            provider.authorize = format!("{}/oauth/authorize", self.issuer);
            provider.token = format!("{}/oauth/token", self.issuer);
        }
        provider
    }
    async fn token_request(&self, form: &[(&str, &str)], refresh: bool) -> std::result::Result<TokenResponse, TokenFailure> {
        let started = Instant::now();
        let result = async {
        let response = self
            .client
            .post(&self.token)
            .form(form)
            .send()
            .await
            .map_err(|error| {
                let undelivered=error.is_connect();
                let error=AuthError::Network.network(error,"token_request").with_facts(serde_json::json!({
                    // Existing TokenFailure classification is unchanged. This
                    // records library flags, not an invented DNS/TCP/TLS phase.
                    "transport_classification":if undelivered {"connect_error"} else {"delivery_unknown"}
                }).as_object().unwrap().clone());
                if undelivered {TokenFailure::rejected(error)}else{error.into()}
            })?;
        let status = response.status();
        let bytes = bounded_body(response).await?;
        if status != reqwest::StatusCode::OK {
            #[derive(Deserialize)]
            struct ErrorBody {
                error: String,
            }
            let code = serde_json::from_slice::<ErrorBody>(&bytes)
                .ok()
                .map(|e| e.error);
            // OAuth bodies may contain credentials. Only recognized OAuth codes
            // and safe status/binding facts are retained; no token body is copied.
            let failure=|category:AuthError| {
                let known=code.as_deref().filter(|code|matches!(*code,"invalid_grant"|"invalid_refresh_token"|"token_expired"|"refresh_token_expired"|"refresh_token_invalidated"|"refresh_token_reused"|"invalid_client"|"invalid_request"|"invalid_scope"|"unauthorized_client"|"unsupported_grant_type"|"temporarily_unavailable"));
                category.with_facts(serde_json::json!({"phase":"token_response","http_status":status.as_u16(),"oauth_code":known,"endpoint":safe_endpoint(&self.token),"refresh":refresh,"coverage":{"response_body":"excluded_credentials","request_body":"excluded_credentials"}}).as_object().unwrap().clone())
            };
            if refresh
                && status.is_client_error()
                && matches!(
                    code.as_deref(),
                    Some(
                        "invalid_grant"
                            | "invalid_refresh_token"
                            | "token_expired"
                            | "refresh_token_expired"
                            | "refresh_token_invalidated"
                            | "refresh_token_reused"
                    )
                )
            {
                return Err(TokenFailure::rejected(failure(AuthError::ReauthenticationRequired)));
            }
            if status.is_client_error() && matches!(code.as_deref(),
                Some("invalid_client" | "invalid_request" | "invalid_scope" | "unauthorized_client" | "unsupported_grant_type")) {
                return Err(TokenFailure::rejected(failure(AuthError::ClientConfiguration)));
            }
            if refresh && status.is_client_error() && code.as_deref() == Some("temporarily_unavailable") {
                return Err(TokenFailure::rejected(failure(AuthError::Network)));
            }
            if !refresh && code.as_deref() == Some("invalid_grant") {
                return Err(TokenFailure::rejected(failure(AuthError::CodeExpired)));
            }
            return Err(failure(AuthError::Network).into());
        }
        serde_json::from_slice(&bytes).map_err(|error| AuthError::TokenResponse.json_error(&error,"decode_token_response").into())
        }.await;
        result.map_err(|mut failure: TokenFailure| {
            failure.error = failure.error.with_facts(serde_json::json!({
                "refresh":refresh,
                "grant":if refresh {"refresh_token"} else {"authorization_code"},
                "connect_timeout_ms":CONNECT_TIMEOUT.as_millis() as u64,
                "request_timeout_ms":REQUEST_TIMEOUT.as_millis() as u64,
                "elapsed_ms":started.elapsed().as_millis().min(u64::MAX as u128) as u64
            }).as_object().unwrap().clone());
            failure
        })
    }
    async fn identity(
        &self,
        token: &Secret,
        client_id: &str,
        nonce: Option<&Secret>,
    ) -> Result<Claims> {
        let header = decode_header(token.expose()).map_err(|error| AuthError::Identity.identity_error(&error,"decode_id_header"))?;
        if header.alg != Algorithm::RS256 {
            return Err(AuthError::Identity);
        }
        let kid = header.kid.ok_or(AuthError::Identity)?;
        let response = self
            .client
            .get(&self.jwks)
            .send()
            .await
            .map_err(|error| AuthError::Network.network(error,"provider_request"))?;
        if response.status() != reqwest::StatusCode::OK {
            return Err(AuthError::Network.with_facts(serde_json::json!({"phase":"provider_response","http_status":response.status().as_u16(),"endpoint":safe_endpoint(response.url().as_str()),"coverage":{"response_body":"excluded_credentials"}}).as_object().unwrap().clone()));
        }
        let keys: JwkSet = serde_json::from_slice(&bounded_body(response).await?)
            .map_err(|error| AuthError::Identity.json_error(&error,"decode_identity_keys"))?;
        let key = keys.find(&kid).ok_or(AuthError::Identity)?;
        if key
            .common
            .key_algorithm
            .is_some_and(|a| a.to_string() != "RS256")
        {
            return Err(AuthError::Identity);
        }
        let key = DecodingKey::from_jwk(key).map_err(|error| AuthError::Identity.identity_error(&error,"decode_identity_key"))?;
        let mut validation = Validation::new(Algorithm::RS256);
        validation.set_audience(&[client_id]);
        validation.set_issuer(&[&self.issuer]);
        validation.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
        validation.leeway = 0;
        validation.validate_nbf = true;
        let claims = decode::<Claims>(token.expose(), &key, &validation)
            .map_err(|error| AuthError::Identity.identity_error(&error,"validate_identity_claims"))?
            .claims;
        if !safe_text(&claims.sub, 1024) || claims.exp <= now()? {
            return Err(AuthError::Identity);
        }
        if let Some(nonce) = nonce
            && !claims
                .nonce
                .as_ref()
                .is_some_and(|n| bool::from(n.as_bytes().ct_eq(nonce.expose().as_bytes())))
        {
            return Err(AuthError::Identity);
        }
        if claims.aud.as_array().is_some_and(|a| a.len() > 1)
            && claims.azp.as_deref() != Some(client_id)
        {
            return Err(AuthError::Identity);
        }
        if claims.email.as_ref().is_some_and(|e| !safe_text(e, 320)) {
            return Err(AuthError::Identity);
        }
        Ok(claims)
    }
    pub(crate) async fn exchange(
        &self,
        pending: &PendingLogin,
        callback: Callback,
    ) -> Result<Account> {
        let provider = self.for_method(pending.method);
        let mut form = vec![
                    ("grant_type", "authorization_code"),
                    ("client_id", &callback.client_id),
                    ("code", callback.code.expose()),
                    ("code_verifier", pending.verifier.expose()),
                    ("redirect_uri", &pending.redirect_uri),
                ];
        if pending.method == LoginMethod::Dynamic { form.push(("resource", RESOURCE)); }
        let response = provider.token_request(&form, false)
            .await.map_err(|failure| failure.error)?;
        let id_token = response.id_token.as_ref().ok_or(AuthError::TokenResponse)?;
        let identity = self
            .identity(id_token, &callback.client_id, Some(&pending.nonce))
            .await?;
        if pending
            .account
            .as_ref()
            .is_some_and(|a| a.subject != identity.sub || a.issuer != identity.iss)
        {
            return Err(AuthError::Identity);
        }
        let tokens = response.tokens(None, pending.method)?;
        // A valid identity without inference permission is retained as a disabled registration,
        // but cannot replace an existing usable credential set.
        if require_method_scopes(pending.method, &tokens.scopes).is_err()
            && pending.account.as_ref().is_some_and(|a| {
                a.tokens
                    .as_ref()
                    .is_some_and(|t| require_method_scopes(pending.method, &t.scopes).is_ok())
            })
        {
            return Err(AuthError::MissingScope);
        }
        Ok(Account {
            method: pending.method,
            id: Uuid::new_v4().to_string(),
            name: None,
            revision: 1,
            client_id: callback.client_id,
            subject: identity.sub,
            issuer: identity.iss,
            email: identity.email,
            tokens: Some(tokens),
            refresh_pending: false,
        })
    }
    pub(crate) async fn refresh(&self, account: &Account) -> std::result::Result<Tokens, TokenFailure> {
        let previous = account
            .tokens
            .as_ref()
            .ok_or(AuthError::ReauthenticationRequired)?;
        let provider = self.for_method(account.method);
        let mut form = vec![
            ("grant_type", "refresh_token"), ("client_id", account.client_id.as_str()),
            ("refresh_token", previous.refresh_token.expose()),
        ];
        if account.method == LoginMethod::Dynamic { form.push(("resource", RESOURCE)); }
        let response = provider.token_request(&form, true).await?;
        if let Some(id_token) = response.id_token.as_ref() {
            let claims = self.identity(id_token, &account.client_id, None).await?;
            if claims.sub != account.subject || claims.iss != account.issuer {
                return Err(AuthError::Identity.into());
            }
        }
        let tokens = response.tokens(Some(previous), account.method)?;
        require_method_scopes(account.method, &tokens.scopes)?;
        Ok(tokens)
    }
    pub(crate) async fn revoke(&self, client_id: &str, token: &Secret) -> bool {
        #[derive(Deserialize)]
        struct Discovery {
            issuer: String,
            revocation_endpoint: String,
        }
        let endpoint = async {
            let response = self
                .client
                .get(&self.discovery)
                .send()
                .await
                .map_err(|error| AuthError::Network.network(error,"provider_request"))?;
            if response.status() != reqwest::StatusCode::OK {
                return Err(AuthError::Network.with_facts(serde_json::json!({"phase":"provider_response","http_status":response.status().as_u16(),"endpoint":safe_endpoint(response.url().as_str()),"coverage":{"response_body":"excluded_credentials"}}).as_object().unwrap().clone()));
            }
            let d: Discovery = serde_json::from_slice(&bounded_body(response).await?)
                .map_err(|error| AuthError::TokenResponse.json_error(&error,"decode_provider_discovery"))?;
            let endpoint =
                Url::parse(&d.revocation_endpoint).map_err(|error| AuthError::TokenResponse.safe_native(&error,"parse_provider_endpoint"))?;
            let issuer = Url::parse(&self.issuer).map_err(|error| AuthError::TokenResponse.safe_native(&error,"parse_provider_endpoint"))?;
            if d.issuer != self.issuer
                || endpoint.origin() != issuer.origin()
                || endpoint.fragment().is_some()
                || !endpoint.username().is_empty()
                || endpoint.password().is_some()
            {
                return Err(AuthError::TokenResponse);
            }
            Ok(endpoint)
        }
        .await;
        let endpoint = match endpoint {Ok(endpoint)=>endpoint,Err(error)=>{let _=error.report_observation(&self.reporting);return false;}};
        for attempt in 0..3 {
            let response = self
                .client
                .post(endpoint.clone())
                .form(&[
                    ("token", token.expose()),
                    ("token_type_hint", "refresh_token"),
                    ("client_id", client_id),
                ])
                .send()
                .await;
            match response {
                Ok(r) if r.status() == reqwest::StatusCode::OK => return true,
                Ok(r) => {
                    let retry=r.status().is_server_error();
                    let error=AuthError::RevocationUnconfirmed.with_facts(serde_json::json!({"phase":"revocation_attempt","attempt":attempt+1,"http_status":r.status().as_u16(),"endpoint":safe_endpoint(endpoint.as_str()),"coverage":{"response_body":"excluded_credentials"}}).as_object().unwrap().clone());
                    let _=error.report_observation(&self.reporting);if !retry{return false;}
                },
                Err(error) => {let _=AuthError::RevocationUnconfirmed.network(error,"revocation_attempt").report_observation(&self.reporting);},
            }
            if attempt < 2 {
                tokio::time::sleep(Duration::from_millis(200 << attempt)).await;
            }
        }
        false
    }
}
async fn bounded_body(mut response: reqwest::Response) -> Result<Zeroizing<Vec<u8>>> {
    if response
        .content_length()
        .is_some_and(|n| n > MAX_BODY as u64)
    {
        return Err(AuthError::TokenResponse);
    }
    let mut bytes = Zeroizing::new(Vec::new());
    while let Some(chunk) = response.chunk().await.map_err(|error| AuthError::Network.network(error,"provider_request"))? {
        if bytes.len() + chunk.len() > MAX_BODY {
            return Err(AuthError::TokenResponse);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}
#[derive(Deserialize)]
struct Claims {
    sub: String,
    iss: String,
    exp: u64,
    aud: serde_json::Value,
    nonce: Option<String>,
    email: Option<String>,
    azp: Option<String>,
}
#[derive(Deserialize)]
struct TokenResponse {
    access_token: Secret,
    refresh_token: Option<Secret>,
    id_token: Option<Secret>,
    token_type: String,
    expires_in: u64,
    scope: Option<String>,
    earliest_refresh_at: Option<u64>,
}
impl TokenResponse {
    fn tokens(self, previous: Option<&Tokens>, method: LoginMethod) -> Result<Tokens> {
        if self.access_token.expose().is_empty()
            || self.refresh_token.as_ref().is_some_and(|t| t.expose().is_empty() || t.expose().chars().any(char::is_control))
            || self.access_token.expose().chars().any(char::is_control)
            || !self.token_type.eq_ignore_ascii_case("Bearer")
            || self.expires_in == 0
        {
            return Err(AuthError::TokenResponse);
        }
        let received_at = now()?;
        let expires_at = received_at
            .checked_add(self.expires_in)
            .ok_or(AuthError::TokenResponse)?;
        if self.earliest_refresh_at.is_some_and(|t| t > expires_at) {
            return Err(AuthError::TokenResponse);
        }
        let scopes = match self.scope {
            Some(scope) => scope.split_ascii_whitespace().map(str::to_owned).collect(),
            None => match previous {
                Some(t) => t.scopes.clone(),
                None if method == LoginMethod::Codex => Vec::new(), // Provider did not report granted scopes.
                None => return Err(AuthError::TokenResponse),
            },
        };
        let id_token = self
            .id_token
            .or_else(|| previous.map(|t| t.id_token.clone()))
            .ok_or(AuthError::TokenResponse)?;
        let tokens = Tokens {
            access_token: self.access_token,
            refresh_token: self.refresh_token.or_else(|| {
                (method == LoginMethod::Codex).then(|| previous.map(|t| t.refresh_token.clone())).flatten()
            }).ok_or(AuthError::TokenResponse)?,
            id_token,
            expires_at,
            received_at,
            earliest_refresh_at: self.earliest_refresh_at,
            scopes,
        };
        if !tokens.valid_record() {
            return Err(AuthError::TokenResponse);
        }
        Ok(tokens)
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Tokens {
    pub access_token: Secret,
    pub refresh_token: Secret,
    pub id_token: Secret,
    pub expires_at: u64,
    pub received_at: u64,
    pub earliest_refresh_at: Option<u64>,
    pub scopes: Vec<String>,
}
impl Tokens {
    fn valid_record(&self) -> bool {
        [&self.access_token, &self.refresh_token, &self.id_token]
            .iter()
            .all(|s| {
                !s.expose().is_empty()
                    && !s.expose().chars().any(char::is_whitespace)
                    && !s.expose().chars().any(char::is_control)
            })
            && self.received_at > 0
            && self.expires_at > self.received_at
            && self
                .earliest_refresh_at
                .is_none_or(|t| t <= self.expires_at)
            && self.scopes.iter().all(|s| {
                !s.is_empty()
                    && !s.chars().any(char::is_whitespace)
                    && !s.chars().any(char::is_control)
            })
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Account {
    #[serde(default)]
    pub method: LoginMethod,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub revision: u64,
    pub client_id: String,
    pub subject: String,
    pub issuer: String,
    pub email: Option<String>,
    pub tokens: Option<Tokens>,
    pub refresh_pending: bool,
}
impl Account {
    pub(crate) fn status(&self) -> AccountStatus {
        let state = if self.refresh_pending {
            crate::AccountState::RefreshUncertain
        } else if let Some(t) = &self.tokens {
            if require_method_scopes(self.method, &t.scopes).is_err() {
                crate::AccountState::PlanPermissionDisabled
            } else if t.expires_at > now().unwrap_or(u64::MAX) {
                crate::AccountState::Authenticated
            } else {
                crate::AccountState::RefreshRequired
            }
        } else {
            crate::AccountState::AuthenticationRequired
        };
        AccountStatus {
            method: self.method,
            account_id: self.id.clone(),
            name: self.name.clone(),
            client_id: self.client_id.clone(),
            subject: self.subject.clone(),
            email: self.email.clone(),
            state,
            expires_at: self.tokens.as_ref().map(|t| t.expires_at),
        }
    }
    pub(crate) fn usable(&self) -> Result<UsableCredentials> {
        let t = self
            .tokens
            .as_ref()
            .ok_or(AuthError::ReauthenticationRequired)?;
        Ok(UsableCredentials {
            account_id: self.id.clone(),
            client_id: self.client_id.clone(),
            subject: self.subject.clone(),
            expires_at: t.expires_at,
            access_token: t.access_token.clone(),
        })
    }
    pub(crate) fn valid_record(&self) -> bool {
        Uuid::parse_str(&self.id).is_ok()
            && self.name.as_deref().is_none_or(mrc_discovery_protocol::interfaces::auth::valid_name)
            && safe_text(&self.subject, 1024)
            && issued_client(&self.client_id)
            && (self.method != LoginMethod::Codex || self.client_id == CODEX_CLIENT)
            && safe_text(&self.issuer, 1024)
            && self.email.as_ref().is_none_or(|s| safe_text(s, 320))
            && self.tokens.as_ref().is_none_or(Tokens::valid_record)
            && (!self.refresh_pending || self.tokens.is_some())
    }
}
pub(crate) fn require_method_scopes(method: LoginMethod, scopes: &[String]) -> Result<()> {
    match method {
        LoginMethod::Dynamic => require_scopes(scopes),
        // The optional backend grant has no public-API direct-use scope contract.
        // Do not invent granted scopes; the quota endpoint decides authorization.
        LoginMethod::Codex => Ok(()),
    }
}
pub(crate) fn require_scopes(scopes: &[String]) -> Result<()> {
    if ["chatgpt.tokens.use.direct", "resource.invoke"]
        .iter()
        .all(|s| scopes.iter().any(|g| g == s))
    {
        Ok(())
    } else {
        Err(AuthError::MissingScope)
    }
}
fn safe_text(text: &str, max: usize) -> bool {
    !text.is_empty() && text.len() <= max && !text.chars().any(char::is_control)
}
fn issued_client(id: &str) -> bool {
    id != BOOTSTRAP
        && safe_text(id, 256)
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
}
fn random_secret() -> Result<Secret> {
    let mut bytes = Zeroizing::new([0u8; 32]);
    OsRng
        .try_fill_bytes(bytes.as_mut())
        .map_err(|error| AuthError::Storage.safe_native(&error,"generate_auth_entropy"))?;
    Ok(Secret::new(URL_SAFE_NO_PAD.encode(*bytes)))
}

/// Authorization attempt exists only in memory, including its PKCE/state/nonce.
/// The browser URL is sensitive interaction data, not a log/diagnostic message.
pub struct PendingLogin {
    pub(crate) reporting: mrc_reporting::Context,
    pub(crate) method: LoginMethod,
    pub(crate) host_id: String,
    pub(crate) account: Option<Account>,
    redirect_uri: String,
    state: Secret,
    nonce: Secret,
    verifier: Secret,
    authorization_url: Secret,
    started: Instant,
    pub(crate) consumed: bool,
    pub(crate) retry_client_id: Option<String>,
    registration_client_id: Option<String>,
    enable_plan: bool,
}
impl fmt::Debug for PendingLogin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PendingLogin([REDACTED])")
    }
}
impl PendingLogin {
    #[cfg(test)]
    pub(crate) fn new(
        provider: &Provider,
        host_id: String,
        account: Option<Account>,
        redirect: &str,
        enable_plan: bool,
    ) -> Result<Self> {
        let method = account.as_ref().map(|a| a.method).unwrap_or_default();
        Self::new_with_method(provider, host_id, account, redirect, enable_plan, method)
    }
    pub(crate) fn new_with_method(provider: &Provider, host_id: String, account: Option<Account>, redirect: &str, enable_plan: bool, method: LoginMethod) -> Result<Self> {
        Self::create(provider, host_id, account, None, redirect, enable_plan, method)
    }
    pub(crate) fn retry(self, provider: &Provider) -> Result<Self> {
        let client_id = self.retry_client_id.ok_or(AuthError::CodeExpired)?;
        Self::create(
            provider,
            self.host_id,
            self.account,
            Some(client_id),
            &self.redirect_uri,
            self.enable_plan,
            self.method,
        )
    }
    fn create(
        provider: &Provider,
        host_id: String,
        account: Option<Account>,
        registration_client_id: Option<String>,
        redirect: &str,
        enable_plan: bool,
        method: LoginMethod,
    ) -> Result<Self> {
        if method == LoginMethod::Codex && enable_plan { return Err(AuthError::InvalidRequest); }
        let provider = provider.for_method(method);
        let registration_client_id = if method == LoginMethod::Codex { Some(CODEX_CLIENT.to_owned()) } else { registration_client_id };
        let redirect_url = Url::parse(redirect).map_err(|error| AuthError::Callback.safe_native(&error,"parse_callback_url"))?;
        if redirect_url.scheme() != "http"
            || !(redirect_url.host_str() == Some("127.0.0.1") || (method == LoginMethod::Codex && redirect_url.host_str() == Some("localhost")))
            || redirect_url.port().is_none()
            || redirect_url.path() != "/auth/callback"
            || redirect_url.query().is_some()
            || redirect_url.fragment().is_some()
            || !redirect_url.username().is_empty()
            || redirect_url.password().is_some()
        {
            return Err(AuthError::Callback);
        }
        let state = random_secret()?;
        let nonce = random_secret()?;
        let verifier = random_secret()?;
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.expose().as_bytes()));
        let mut url =
            Url::parse(&provider.authorize).map_err(|error| AuthError::ClientConfiguration.safe_native(&error,"parse_authorization_endpoint"))?;
        {
            let mut query = url.query_pairs_mut();
            query.append_pair(
                "client_id",
                account
                    .as_ref()
                    .map(|a| a.client_id.as_str())
                    .or(registration_client_id.as_deref())
                    .unwrap_or(BOOTSTRAP),
            );
            if account.is_none() && registration_client_id.is_none() {
                query.append_pair("agent_name_hint", "MRC");
            }
            if method == LoginMethod::Dynamic {
                query.append_pair("ext_agent_host_id", &host_id).append_pair("resource", RESOURCE);
            } else {
                query.append_pair("id_token_add_organizations", "true")
                    .append_pair("codex_cli_simplified_flow", "true").append_pair("originator", "mrc");
            }
            query
                .append_pair("response_type", "code")
                .append_pair("redirect_uri", redirect)
                .append_pair("scope", if method == LoginMethod::Dynamic { SCOPES } else { CODEX_SCOPES })
                .append_pair("state", state.expose())
                .append_pair("nonce", nonce.expose())
                .append_pair("code_challenge_method", "S256")
                .append_pair("code_challenge", &challenge);
            // Hints are optional. Do not put retained ID tokens in a printed/headless URL.
            if enable_plan {
                query.append_pair("prompt", "consent");
            }
        }
        Ok(Self {
            reporting:provider.reporting.clone(),
            method,
            host_id,
            account,
            redirect_uri: redirect.to_owned(),
            state,
            nonce,
            verifier,
            authorization_url: Secret::new(url.to_string()),
            started: Instant::now(),
            consumed: false,
            retry_client_id: None,
            registration_client_id,
            enable_plan,
        })
    }
    pub fn authorization_url(&self) -> &str {
        self.authorization_url.expose()
    }
    pub fn redirect_uri(&self) -> &str {
        &self.redirect_uri
    }
    pub fn validate_callback_url(&self, callback: &str) -> Result<()> {
        self.validate_callback(callback).map(|_| ())
    }
    pub(crate) fn validate_callback(&self, callback: &str) -> Result<Callback> {
        if self.consumed {
            return Err(AuthError::CodeExpired);
        }
        if self.started.elapsed() > Duration::from_secs(crate::definitions::LOGIN_TIMEOUT_SECONDS) {
            return Err(AuthError::Expired);
        }
        if callback.len() > crate::definitions::CALLBACK_MAX_BYTES {
            return Err(AuthError::Callback);
        }
        let url = Url::parse(callback).map_err(|error| AuthError::Callback.safe_native(&error,"parse_callback_url"))?;
        let mut base = url.clone();
        base.set_query(None);
        if base.as_str() != self.redirect_uri || url.fragment().is_some() {
            return Err(AuthError::Callback);
        }
        let mut values = HashMap::new();
        for (key, value) in url.query_pairs() {
            if values
                .insert(key.into_owned(), value.into_owned())
                .is_some()
            {
                return Err(AuthError::Callback);
            }
        }
        let state = values.get("state").ok_or(AuthError::Callback)?;
        if !bool::from(state.as_bytes().ct_eq(self.state.expose().as_bytes())) {
            return Err(AuthError::Callback);
        }
        if let Some(error) = values.get("error") {
            return Err(if error == "access_denied" {
                AuthError::Declined
            } else {
                AuthError::AuthorizationFailed
            });
        }
        let client_id = if let Some(account) = &self.account {
            if values
                .get("client_id")
                .is_some_and(|id| id != &account.client_id)
            {
                return Err(AuthError::Conflict);
            }
            account.client_id.clone()
        } else if let Some(id) = &self.registration_client_id {
            if values
                .get("client_id")
                .is_some_and(|returned| returned != id)
            {
                return Err(AuthError::Conflict);
            }
            id.clone()
        } else {
            let id = values
                .get("client_id")
                .filter(|s| issued_client(s))
                .ok_or(AuthError::RegistrationIncomplete)?;
            id.clone()
        };
        let code = values
            .get("code")
            .filter(|s| safe_text(s, 4096))
            .ok_or(AuthError::Callback)?;
        Ok(Callback {
            client_id,
            code: Secret::new(code.clone()),
        })
    }
}
pub(crate) struct Callback {
    pub client_id: String,
    pub code: Secret,
}

fn safe_endpoint(value:&str)->Option<String>{url::Url::parse(value).ok().map(|url|format!("{}://{}{}",url.scheme(),url.host_str().unwrap_or(""),url.path()))}
