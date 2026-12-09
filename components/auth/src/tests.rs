//! Synthetic credentials and a test-only signing key. No real account data.
use super::*;
use mrc_discovery_protocol::validation::Validate;
use crate::protocol::{PendingLogin, Provider};
use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    task::JoinHandle,
};
use url::Url;

const TEST_KEY: &[u8] = include_bytes!("../../../tests/components/auth/fixtures/test-only-rsa.pem");
const REQUIRED: &str =
    "openid email profile offline_access resource.invoke chatgpt.tokens.use.direct";
#[derive(Clone, Default)]
struct Config {
    nonce: String,
    claim_overrides: Option<Value>,
    bad_signature: bool,
    missing_id: bool,
    missing_scope: bool,
    omit_scope: bool,
    missing_refresh: bool,
    error: Option<(u16, String)>,
    refresh_delay: bool,
    revoke_fail: bool,
    quota_reply: Option<(u16, String)>,
}
struct Shared {
    config: Mutex<Config>,
    forms: Mutex<Vec<HashMap<String, String>>>,
    paths: Mutex<Vec<String>>,
    quota_headers: Mutex<Vec<String>>,
    refreshes: AtomicUsize,
    revocations: AtomicUsize,
}
struct Mock {
    base: String,
    shared: Arc<Shared>,
    job: JoinHandle<()>,
}
impl Drop for Mock {
    fn drop(&mut self) {
        self.job.abort();
    }
}
impl Mock {
    async fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let shared = Arc::new(Shared {
            config: Mutex::new(Config::default()),
            forms: Mutex::new(vec![]),
            paths: Mutex::new(vec![]),
            quota_headers: Mutex::new(vec![]),
            refreshes: AtomicUsize::new(0),
            revocations: AtomicUsize::new(0),
        });
        let b = base.clone();
        let s = shared.clone();
        let job = tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let base = b.clone();
                let shared = s.clone();
                tokio::spawn(async move {
                    let mut bytes = Vec::new();
                    let mut chunk = [0u8; 4096];
                    let (headers, body_at) = loop {
                        let n = socket.read(&mut chunk).await.unwrap();
                        if n == 0 {
                            return;
                        }
                        bytes.extend_from_slice(&chunk[..n]);
                        if let Some(i) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                            break (String::from_utf8(bytes[..i].to_vec()).unwrap(), i + 4);
                        }
                    };
                    let length: usize = headers
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length: ")
                                .map(|s| s.parse().unwrap())
                        })
                        .unwrap_or(0);
                    while bytes.len() < body_at + length {
                        let n = socket.read(&mut chunk).await.unwrap();
                        if n == 0 {
                            return;
                        }
                        bytes.extend_from_slice(&chunk[..n]);
                    }
                    let path = headers.split_whitespace().nth(1).unwrap();
                    shared.paths.lock().unwrap().push(path.to_owned());
                    let config = shared.config.lock().unwrap().clone();
                    let mut status = 200;
                    let body = if path == "/quota" {
                        shared.quota_headers.lock().unwrap().push(headers.clone());
                        let (code, body) = config.quota_reply.clone().unwrap();
                        status = code; body
                    } else if path == "/.well-known/jwks.json" {
                        include_str!("../../../tests/components/auth/fixtures/jwks.json").to_owned()
                    } else if path == "/.well-known/openid-configuration" {
                        json!({"issuer":base,"revocation_endpoint":format!("{base}/revoke")})
                            .to_string()
                    } else if path == "/revoke" {
                        shared.revocations.fetch_add(1, Ordering::SeqCst);
                        let form = url::form_urlencoded::parse(&bytes[body_at..])
                            .map(|(k, v)| (k.into_owned(), v.into_owned()))
                            .collect();
                        shared.forms.lock().unwrap().push(form);
                        if config.revoke_fail {
                            status = 503;
                        }
                        String::new()
                    } else {
                        let form: HashMap<String, String> =
                            url::form_urlencoded::parse(&bytes[body_at..])
                                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                                .collect();
                        let refresh = form.get("grant_type").is_some_and(|v| v == "refresh_token");
                        let client = form.get("client_id").unwrap().clone();
                        shared.forms.lock().unwrap().push(form);
                        let count = if refresh {
                            shared.refreshes.fetch_add(1, Ordering::SeqCst) + 1
                        } else {
                            0
                        };
                        if refresh && config.refresh_delay {
                            tokio::time::sleep(Duration::from_millis(100)).await;
                        }
                        if let Some((code, error)) = config.error {
                            status = code;
                            json!({"error":error,"error_description":"SYNTHETIC-SECRET-DO-NOT-LOG"})
                                .to_string()
                        } else {
                            let mut claims = json!({"iss":base,"aud":client,"sub":"test-subject","exp":now().unwrap()+3600,"nonce":config.nonce,"email":"test@example.invalid"});
                            if let Some(overrides) = config.claim_overrides {
                                for (k, v) in overrides.as_object().unwrap() {
                                    if v.is_null() {
                                        claims.as_object_mut().unwrap().remove(k);
                                    } else {
                                        claims[k] = v.clone();
                                    }
                                }
                            }
                            let mut h = Header::new(Algorithm::RS256);
                            h.kid = Some("test-only".to_owned());
                            let mut id =
                                encode(&h, &claims, &EncodingKey::from_rsa_pem(TEST_KEY).unwrap())
                                    .unwrap();
                            if config.bad_signature {
                                id.push('x');
                            }
                            let mut response = json!({"access_token":format!("test-access-{count}"),"refresh_token":format!("test-refresh-{count}"),"id_token":id,"token_type":"Bearer","expires_in":3600,"scope":if config.missing_scope { "openid email" } else { REQUIRED }});
                            if config.omit_scope { response.as_object_mut().unwrap().remove("scope"); }
                            if config.missing_id {
                                response.as_object_mut().unwrap().remove("id_token");
                            }
                            if config.missing_refresh {
                                response.as_object_mut().unwrap().remove("refresh_token");
                            }
                            response.to_string()
                        }
                    };
                    let response = format!(
                        "HTTP/1.1 {status} Mock\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                });
            }
        });
        Self { base, shared, job }
    }
    fn set(&self, f: impl FnOnce(&mut Config)) {
        f(&mut self.shared.config.lock().unwrap());
    }
    fn auth(&self, directory: &std::path::Path) -> Auth {
        Auth {
            store: store::Store::new(crate::input::directory(Some(directory.to_owned())).unwrap()).unwrap(),
            provider: { let mut provider = Provider::at(&self.base).unwrap(); provider.quota_url = format!("{}/quota", self.base); provider },
        }
    }
    async fn pending(&self, auth: &Auth, account: Option<&str>, redirect: &str) -> PendingLogin {
        let pending = auth.begin_login(account, redirect, false).await.unwrap();
        let p = params(&pending);
        self.set(|c| c.nonce = p["nonce"].clone());
        pending
    }
    async fn login(&self, auth: &Auth) -> AccountStatus {
        let mut pending = self
            .pending(auth, None, "http://127.0.0.1:1455/auth/callback")
            .await;
        let url = callback(&pending, Some("oaiapp_test"));
        auth.complete_login(&mut pending, &url).await.unwrap()
    }
}
fn params(p: &PendingLogin) -> HashMap<String, String> {
    Url::parse(p.authorization_url())
        .unwrap()
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}
fn callback(p: &PendingLogin, client: Option<&str>) -> String {
    let mut url = Url::parse(p.redirect_uri()).unwrap();
    url.query_pairs_mut()
        .append_pair("state", &params(p)["state"])
        .append_pair("code", "test-code");
    if let Some(client) = client {
        url.query_pairs_mut().append_pair("client_id", client);
    }
    url.to_string()
}
async fn expire(auth: &Auth, id: &str) {
    let mut locked = auth.store.lock().await.unwrap();
    let mut account = locked.account(id).unwrap().clone();
    let tokens = account.tokens.as_mut().unwrap();
    tokens.expires_at = now().unwrap() - 1;
    tokens.received_at = tokens.expires_at - 3600;
    tokens.earliest_refresh_at = None;
    locked.replace(account).unwrap();
}

#[tokio::test]
async fn first_registration_pkce_host_persistence_and_explicit_access() {
    let mock = Mock::new().await;
    let temp = tempfile::tempdir().unwrap();
    let auth = mock.auth(temp.path());
    let mut first = mock
        .pending(&auth, None, "http://127.0.0.1:1455/auth/callback")
        .await;
    let p = params(&first);
    assert_eq!(p["client_id"], "dynamic_agent_client");
    assert_eq!(p["agent_name_hint"], "MRC");
    assert_eq!(p["resource"], RESOURCE);
    assert_eq!(
        p["scope"],
        REQUIRED.replace("openid email profile", "openid profile email")
    );
    assert_eq!(p["code_challenge_method"], "S256");
    assert!(p["ext_agent_host_id"].starts_with("urn:uuid:"));
    let second = mock.pending(&auth, None, first.redirect_uri()).await;
    let q = params(&second);
    assert_eq!(p["ext_agent_host_id"], q["ext_agent_host_id"]);
    for field in ["state", "nonce", "code_challenge"] {
        assert_ne!(p[field], q[field]);
    }
    // Reset mock nonce to the attempt actually completed.
    mock.set(|c| c.nonce = p["nonce"].clone());
    let cb = callback(&first, Some("oaiapp_test"));
    let status = auth.complete_login(&mut first, &cb).await.unwrap();
    assert_eq!(status.state, crate::AccountState::Authenticated);
    let form = mock.shared.forms.lock().unwrap()[0].clone();
    assert_eq!(form["client_id"], "oaiapp_test");
    assert_eq!(form["redirect_uri"], "http://127.0.0.1:1455/auth/callback");
    use base64::Engine;
    use sha2::Digest;
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(sha2::Sha256::digest(form["code_verifier"].as_bytes()));
    assert_eq!(challenge, p["code_challenge"]);
    let restarted = mock.auth(temp.path());
    assert_eq!(restarted.status().await.unwrap().len(), 1);
    let usable = restarted
        .usable_credentials(&status.account_id)
        .await
        .unwrap();
    assert_eq!(usable.access_token(), "test-access-0");
    assert_eq!(mock.shared.refreshes.load(Ordering::SeqCst), 0);
    assert!(!format!("{usable:?}").contains("test-access"));
    let returned = mock
        .pending(
            &restarted,
            Some(&status.account_id),
            "http://127.0.0.1:54321/auth/callback",
        )
        .await;
    let r = params(&returned);
    assert_eq!(r["client_id"], "oaiapp_test");
    assert_eq!(r["ext_agent_host_id"], p["ext_agent_host_id"]);
    assert!(!r.contains_key("agent_name_hint"));
    assert!(!r.contains_key("id_token_hint"));
}

#[tokio::test]
async fn callback_validation_manual_errors_and_incomplete_registration() {
    let mock = Mock::new().await;
    let temp = tempfile::tempdir().unwrap();
    let auth = mock.auth(temp.path());
    let mut p = mock
        .pending(&auth, None, "http://127.0.0.1:1455/auth/callback")
        .await;
    assert!(
        p.validate_callback_url(&callback(&p, Some("oaiapp_test")))
            .is_ok()
    );
    let wrong = callback(&p, Some("oaiapp_test")).replace(&params(&p)["state"], "wrong-state");
    assert_eq!(p.validate_callback_url(&wrong).map_err(|error|error.category().clone()), Err(AuthError::Callback));
    assert_eq!(
        p.validate_callback_url(&callback(&p, None)).map_err(|error|error.category().clone()),
        Err(AuthError::RegistrationIncomplete)
    );
    assert_eq!(
        p.validate_callback_url(&callback(&p, Some("dynamic_agent_client"))).map_err(|error|error.category().clone()),
        Err(AuthError::RegistrationIncomplete)
    );
    for input in [
        "test-code".to_owned(),
        callback(&p, Some("oaiapp_test")).replace("127.0.0.1", "localhost"),
        format!("{}&state=duplicate", callback(&p, Some("oaiapp_test"))),
        format!("{}#fragment", callback(&p, Some("oaiapp_test"))),
    ] {
        assert_eq!(p.validate_callback_url(&input).map_err(|error|error.category().clone()), Err(AuthError::Callback));
    }
    let declined = format!(
        "{}?state={}&error=access_denied&error_description=SYNTHETIC-SECRET",
        p.redirect_uri(),
        params(&p)["state"]
    );
    assert_eq!(p.validate_callback_url(&declined).map_err(|error|error.category().clone()), Err(AuthError::Declined));
    assert_eq!(
        auth.complete_login(&mut p, &declined).await.unwrap_err().category().clone(),
        AuthError::Declined
    );
    assert!(mock.shared.forms.lock().unwrap().is_empty());
}

#[tokio::test]
async fn identity_checks_reject_bad_signature_issuer_audience_expiration_nonce_subject() {
    let cases = [
        json!({"iss":"https://wrong.invalid"}),
        json!({"aud":"wrong-client"}),
        json!({"exp":1}),
        json!({"nonce":"wrong-nonce"}),
        json!({"nonce":null}),
        json!({"sub":""}),
        json!({"aud":["oaiapp_test","other"],"azp":"other"}),
    ];
    let mock = Mock::new().await;
    let temp = tempfile::tempdir().unwrap();
    let auth = mock.auth(temp.path());
    for claims in cases {
        let mut p = mock
            .pending(&auth, None, "http://127.0.0.1:1455/auth/callback")
            .await;
        mock.set(|c| c.claim_overrides = Some(claims));
        let cb = callback(&p, Some("oaiapp_test"));
        assert_eq!(
            auth.complete_login(&mut p, &cb).await.unwrap_err().category().clone(),
            AuthError::Identity
        );
    }
    mock.set(|c| {
        c.claim_overrides = None;
        c.bad_signature = true;
    });
    let mut p = mock
        .pending(&auth, None, "http://127.0.0.1:1455/auth/callback")
        .await;
    let cb = callback(&p, Some("oaiapp_test"));
    assert_eq!(
        auth.complete_login(&mut p, &cb).await.unwrap_err().category().clone(),
        AuthError::Identity
    );
    assert!(auth.status().await.unwrap().is_empty());
}

#[tokio::test]
async fn disabled_permission_is_retained_but_never_usable() {
    let mock = Mock::new().await;
    let temp = tempfile::tempdir().unwrap();
    let auth = mock.auth(temp.path());
    mock.set(|c| c.missing_scope = true);
    let status = mock.login(&auth).await;
    assert_eq!(status.state, crate::AccountState::PlanPermissionDisabled);
    assert_eq!(
        auth.usable_credentials(&status.account_id)
            .await
            .unwrap_err().category().clone(),
        AuthError::MissingScope
    );
    let p = auth
        .begin_login(
            Some(&status.account_id),
            "http://127.0.0.1:1455/auth/callback",
            true,
        )
        .await
        .unwrap();
    assert_eq!(params(&p)["prompt"], "consent");
}

#[tokio::test]
async fn rotating_refresh_is_serialized_and_rechecked_across_owners() {
    let mock = Mock::new().await;
    let temp = tempfile::tempdir().unwrap();
    let auth = mock.auth(temp.path());
    let status = mock.login(&auth).await;
    expire(&auth, &status.account_id).await;
    mock.set(|c| c.refresh_delay = true);
    let other = mock.auth(temp.path());
    let (a, b) = tokio::join!(
        auth.usable_credentials(&status.account_id),
        other.usable_credentials(&status.account_id)
    );
    assert_eq!(a.unwrap().access_token(), "test-access-1");
    assert_eq!(b.unwrap().access_token(), "test-access-1");
    assert_eq!(mock.shared.refreshes.load(Ordering::SeqCst), 1);
    let locked = auth.store.lock().await.unwrap();
    let account = locked.account(&status.account_id).unwrap();
    assert_eq!(
        account.tokens.as_ref().unwrap().refresh_token.expose(),
        "test-refresh-1"
    );
    assert!(!account.refresh_pending);
    let forms = mock.shared.forms.lock().unwrap();
    let refresh = forms.last().unwrap();
    assert_eq!(refresh["client_id"], "oaiapp_test");
    assert_eq!(refresh["refresh_token"], "test-refresh-0");
    assert_eq!(refresh["resource"], RESOURCE);
    assert!(!refresh.contains_key("scope"));
}

#[tokio::test]
async fn unknown_rotation_is_not_replayed_and_old_set_stays_coherent() {
    let mock = Mock::new().await;
    let temp = tempfile::tempdir().unwrap();
    let auth = mock.auth(temp.path());
    let status = mock.login(&auth).await;
    expire(&auth, &status.account_id).await;
    mock.set(|c| c.error = Some((503, "temporary".to_owned())));
    assert_eq!(
        auth.usable_credentials(&status.account_id)
            .await
            .unwrap_err().category().clone(),
        AuthError::RefreshUncertain
    );
    let restarted = mock.auth(temp.path());
    assert_eq!(
        restarted
            .usable_credentials(&status.account_id)
            .await
            .unwrap_err().category().clone(),
        AuthError::RefreshUncertain
    );
    assert_eq!(mock.shared.refreshes.load(Ordering::SeqCst), 1);
    let locked = restarted.store.lock().await.unwrap();
    let account = locked.account(&status.account_id).unwrap();
    assert_eq!(
        account.tokens.as_ref().unwrap().access_token.expose(),
        "test-access-0"
    );
    assert_eq!(
        account.tokens.as_ref().unwrap().refresh_token.expose(),
        "test-refresh-0"
    );
    assert!(account.refresh_pending);
}

#[tokio::test]
async fn server_failure_does_not_establish_a_terminal_oauth_rejection() {
    let mock = Mock::new().await;
    let temp = tempfile::tempdir().unwrap();
    let auth = mock.auth(temp.path());
    let status = mock.login(&auth).await;
    expire(&auth, &status.account_id).await;
    mock.set(|config| config.error = Some((503, "invalid_grant".into())));
    assert_eq!(auth.usable_credentials(&status.account_id).await.unwrap_err().category().clone(), AuthError::RefreshUncertain);
    let reopened = mock.auth(temp.path());
    assert_eq!(reopened.usable_credentials(&status.account_id).await.unwrap_err().category().clone(), AuthError::RefreshUncertain);
    let locked = reopened.store.lock().await.unwrap();
    let account = locked.account(&status.account_id).unwrap();
    assert!(account.refresh_pending);
    assert_eq!(account.tokens.as_ref().unwrap().refresh_token.expose(), "test-refresh-0");
    assert_eq!(mock.shared.refreshes.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn refresh_connection_failure_preserves_retryable_credentials() {
    let mock = Mock::new().await;
    let temp = tempfile::tempdir().unwrap();
    let mut auth = mock.auth(temp.path());
    let status = mock.login(&auth).await;
    expire(&auth, &status.account_id).await;
    // A closed endpoint proves that no refresh request reached a provider.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    auth.provider = Provider::at(&base).unwrap();
    let error = auth.usable_credentials(&status.account_id).await.unwrap_err();
    assert_eq!(error.category(), &AuthError::Network);
    assert_eq!(error.public_message(), "Authentication could not complete: token-endpoint connection failed");
    let AuthError::Evidence { facts, .. } = &error else { panic!("missing network facts") };
    assert_eq!(facts["grant"], "refresh_token");
    assert_eq!(facts["connect_timeout_ms"], 8000);
    assert_eq!(facts["request_timeout_ms"], 15000);
    assert!(facts["elapsed_ms"].is_u64());
    {
        let locked = auth.store.lock().await.unwrap();
        let account = locked.account(&status.account_id).unwrap();
        assert!(!account.refresh_pending);
        assert_eq!(account.tokens.as_ref().unwrap().refresh_token.expose(), "test-refresh-0");
    }
    let reopened = mock.auth(temp.path());
    assert_eq!(reopened.usable_credentials(&status.account_id).await.unwrap().access_token(), "test-access-1");
    assert_eq!(mock.shared.refreshes.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn explicit_refresh_rejections_do_not_poison_the_saved_profile() {
    for (code, expected) in [
        ("temporarily_unavailable", AuthError::Network),
        ("invalid_client", AuthError::ClientConfiguration),
        ("invalid_scope", AuthError::ClientConfiguration),
    ] {
        let mock = Mock::new().await;
        let temp = tempfile::tempdir().unwrap();
        let auth = mock.auth(temp.path());
        let status = mock.login(&auth).await;
        expire(&auth, &status.account_id).await;
        let revision = auth.store.lock().await.unwrap().account(&status.account_id).unwrap().revision;
        mock.set(|config| config.error = Some((400, code.to_owned())));
        assert_eq!(auth.usable_credentials(&status.account_id).await.unwrap_err().category().clone(), expected);
        {
            let locked = auth.store.lock().await.unwrap();
            let account = locked.account(&status.account_id).unwrap();
            assert!(!account.refresh_pending);
            assert_eq!(account.revision, revision + 2);
            assert_eq!(account.tokens.as_ref().unwrap().refresh_token.expose(), "test-refresh-0");
        }
        mock.set(|config| config.error = None);
        let reopened = mock.auth(temp.path());
        assert_eq!(reopened.usable_credentials(&status.account_id).await.unwrap().access_token(), "test-access-2");
        assert_eq!(mock.shared.refreshes.load(Ordering::SeqCst), 2);
    }
}

#[tokio::test]
async fn pending_refresh_allows_unexpired_access_without_replaying_rotation() {
    let mock = Mock::new().await;
    let temp = tempfile::tempdir().unwrap();
    let auth = mock.auth(temp.path());
    let status = mock.login(&auth).await;
    {
        let mut locked = auth.store.lock().await.unwrap();
        let mut account = locked.account(&status.account_id).unwrap().clone();
        account.refresh_pending = true;
        // Even inside the usual refresh margin, no refresh is safe here.
        account.tokens.as_mut().unwrap().expires_at = now().unwrap() + 30;
        locked.replace(account).unwrap();
    }
    let reopened = mock.auth(temp.path());
    assert_eq!(reopened.usable_credentials(&status.account_id).await.unwrap().access_token(), "test-access-0");
    assert!(reopened.store.lock().await.unwrap().account(&status.account_id).unwrap().refresh_pending);
    expire(&reopened, &status.account_id).await;
    assert_eq!(reopened.usable_credentials(&status.account_id).await.unwrap_err().category().clone(), AuthError::RefreshUncertain);
    assert_eq!(mock.shared.refreshes.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn malformed_refresh_success_keeps_rotation_uncertain() {
    let mock = Mock::new().await;
    let temp = tempfile::tempdir().unwrap();
    let auth = mock.auth(temp.path());
    let status = mock.login(&auth).await;
    expire(&auth, &status.account_id).await;
    mock.set(|config| config.missing_refresh = true);
    assert_eq!(auth.usable_credentials(&status.account_id).await.unwrap_err().category().clone(), AuthError::RefreshUncertain);
    let reopened = mock.auth(temp.path());
    assert_eq!(reopened.usable_credentials(&status.account_id).await.unwrap_err().category().clone(), AuthError::RefreshUncertain);
    assert_eq!(mock.shared.refreshes.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn terminal_refresh_clears_tokens_but_reuses_registration() {
    let mock = Mock::new().await;
    let temp = tempfile::tempdir().unwrap();
    let auth = mock.auth(temp.path());
    let status = mock.login(&auth).await;
    expire(&auth, &status.account_id).await;
    mock.set(|c| c.error = Some((400, "refresh_token_reused".to_owned())));
    assert_eq!(
        auth.usable_credentials(&status.account_id)
            .await
            .unwrap_err().category().clone(),
        AuthError::ReauthenticationRequired
    );
    let p = mock
        .pending(
            &auth,
            Some(&status.account_id),
            "http://127.0.0.1:1455/auth/callback",
        )
        .await;
    assert_eq!(params(&p)["client_id"], "oaiapp_test");
    let locked = auth.store.lock().await.unwrap();
    assert!(locked.account(&status.account_id).unwrap().tokens.is_none());
}

#[tokio::test]
async fn returning_auth_preserves_old_credentials_on_failure_and_rejects_changed_identity() {
    let mock = Mock::new().await;
    let temp = tempfile::tempdir().unwrap();
    let auth = mock.auth(temp.path());
    let status = mock.login(&auth).await;
    let mut p = mock
        .pending(
            &auth,
            Some(&status.account_id),
            "http://127.0.0.1:54321/auth/callback",
        )
        .await;
    assert_eq!(
        p.validate_callback_url(&callback(&p, Some("oaiapp_changed"))).map_err(|error|error.category().clone()),
        Err(AuthError::Conflict)
    );
    mock.set(|c| c.claim_overrides = Some(json!({"sub":"other-subject"})));
    let cb = callback(&p, None);
    assert_eq!(
        auth.complete_login(&mut p, &cb).await.unwrap_err().category().clone(),
        AuthError::Identity
    );
    mock.set(|c| {
        c.claim_overrides = None;
        c.missing_scope = true;
    });
    let mut p = mock
        .pending(
            &auth,
            Some(&status.account_id),
            "http://127.0.0.1:1455/auth/callback",
        )
        .await;
    let cb = callback(&p, None);
    assert_eq!(
        auth.complete_login(&mut p, &cb).await.unwrap_err().category().clone(),
        AuthError::MissingScope
    );
    assert_eq!(
        auth.usable_credentials(&status.account_id)
            .await
            .unwrap()
            .access_token(),
        "test-access-0"
    );
    mock.set(|c| c.missing_scope = false);
    let mut p = mock
        .pending(
            &auth,
            Some(&status.account_id),
            "http://127.0.0.1:1455/auth/callback",
        )
        .await;
    let cb = callback(&p, None);
    let new = auth.complete_login(&mut p, &cb).await.unwrap();
    assert_eq!(new.account_id, status.account_id);
    assert_eq!(auth.status().await.unwrap().len(), 1);
}

#[tokio::test]
async fn cancellation_logout_and_late_callback_cannot_restore_tokens() {
    let mock = Mock::new().await;
    let temp = tempfile::tempdir().unwrap();
    let auth = mock.auth(temp.path());
    let status = mock.login(&auth).await;
    let cancelled = mock
        .pending(
            &auth,
            Some(&status.account_id),
            "http://127.0.0.1:1455/auth/callback",
        )
        .await;
    auth.cancel_login(cancelled);
    assert_eq!(
        auth.usable_credentials(&status.account_id)
            .await
            .unwrap()
            .access_token(),
        "test-access-0"
    );
    let mut pending = mock
        .pending(
            &auth,
            Some(&status.account_id),
            "http://127.0.0.1:1455/auth/callback",
        )
        .await;
    let cb = callback(&pending, None);
    let logout = auth.logout(&status.account_id).await.unwrap();
    assert!(logout.remote_revocation_confirmed && logout.local_tokens_cleared);
    assert_eq!(
        auth.complete_login(&mut pending, &cb).await.unwrap_err().category().clone(),
        AuthError::Conflict
    );
    let returning = mock
        .pending(
            &auth,
            Some(&status.account_id),
            "http://127.0.0.1:1455/auth/callback",
        )
        .await;
    assert_eq!(params(&returning)["client_id"], status.client_id);
    let forms = mock.shared.forms.lock().unwrap();
    assert!(forms.iter().any(|f| {
        f.get("token_type_hint")
            .is_some_and(|s| s == "refresh_token")
            && f["client_id"] == "oaiapp_test"
    }));
}

#[tokio::test]
async fn automatic_loopback_and_manual_paste_share_validation() {
    let mock = Mock::new().await;
    let temp = tempfile::tempdir().unwrap();
    let auth = mock.auth(temp.path());
    let listener = Loopback::bind(0).await.unwrap();
    let mut pending = mock.pending(&auth, None, listener.redirect_uri()).await;
    let cb = callback(&pending, Some("oaiapp_test"));
    let browser = async {
        // Unsolicited wrong state must not terminate an otherwise valid attempt.
        let invalid = cb.replace(&params(&pending)["state"], "bad-state");
        assert_eq!(
            reqwest::get(invalid)
                .await
                .unwrap_or_else(|_| panic!("callback request failed; URL withheld"))
                .status(),
            400
        );
        let r = reqwest::get(&cb)
            .await
            .unwrap_or_else(|_| panic!("callback request failed; URL withheld"));
        assert_eq!(r.status(), 200);
        let body = r
            .text()
            .await
            .unwrap_or_else(|_| panic!("callback response unavailable; details withheld"));
        assert!(!body.contains("test-code"));
        assert!(!body.contains(&params(&pending)["state"]));
    };
    let (url, ()) = tokio::join!(listener.receive(&pending), browser);
    let received = url.unwrap();
    assert!(received == cb, "callback mismatch; URLs withheld");
    let status = auth.complete_login(&mut pending, &received).await.unwrap();
    assert_eq!(status.state, crate::AccountState::Authenticated);
}

#[tokio::test]
async fn automatic_oauth_errors_end_attempt_without_exchange_or_credential_changes() {
    let mock = Mock::new().await;
    let temp = tempfile::tempdir().unwrap();
    let auth = mock.auth(temp.path());
    let original = mock.login(&auth).await;
    let forms_before = mock.shared.forms.lock().unwrap().len();
    for (code, expected) in [
        ("access_denied", AuthError::Declined),
        ("server_error", AuthError::AuthorizationFailed),
        ("temporarily_unavailable", AuthError::AuthorizationFailed),
    ] {
        let listener = Loopback::bind(0).await.unwrap();
        let mut pending = mock
            .pending(&auth, Some(&original.account_id), listener.redirect_uri())
            .await;
        let cb = format!(
            "{}?state={}&error={code}&error_description=SYNTHETIC-SECRET",
            pending.redirect_uri(),
            params(&pending)["state"],
        );
        let browser = async {
            // Even an OAuth error must have the original state before it can end an attempt.
            let invalid = cb.replace(&params(&pending)["state"], "wrong-state");
            assert_eq!(
                reqwest::get(invalid)
                    .await
                    .unwrap_or_else(|_| panic!("callback request failed; URL withheld"))
                    .status(),
                400
            );
            let response = reqwest::get(&cb)
                .await
                .unwrap_or_else(|_| panic!("callback request failed; URL withheld"));
            assert_eq!(response.status(), 200);
            let body = response
                .text()
                .await
                .unwrap_or_else(|_| panic!("callback response unavailable; details withheld"));
            assert!(!body.contains("SYNTHETIC-SECRET"));
        };
        let (received, ()) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(listener.receive(&pending), browser)
        })
        .await
        .expect("validated OAuth error did not terminate callback wait");
        let error = auth
            .complete_login(&mut pending, &received.unwrap())
            .await
            .unwrap_err().category().clone();
        assert_eq!(error, expected);
        assert!(!format!("{error:?} {error}").contains("SYNTHETIC-SECRET"));
        assert!(pending.consumed);
        assert_eq!(auth.status().await.unwrap().len(), 1);
        assert_eq!(
            auth.usable_credentials(&original.account_id)
                .await
                .unwrap()
                .access_token(),
            "test-access-0",
        );
        assert_eq!(mock.shared.forms.lock().unwrap().len(), forms_before);
    }
}

#[tokio::test]
async fn failed_new_login_token_response_and_error_redaction() {
    let mock = Mock::new().await;
    let temp = tempfile::tempdir().unwrap();
    let auth = mock.auth(temp.path());
    let original = mock.login(&auth).await;
    for kind in 0..3 {
        let mut p = mock
            .pending(&auth, None, "http://127.0.0.1:1455/auth/callback")
            .await;
        mock.set(|c| {
            c.missing_id = kind == 0;
            c.missing_refresh = kind == 1;
            c.error = if kind == 2 {
                Some((400, "unknown".to_owned()))
            } else {
                None
            };
        });
        let cb = callback(&p, Some("oaiapp_new"));
        let error = auth.complete_login(&mut p, &cb).await.unwrap_err().category().clone();
        assert!(!format!("{error:?} {error}").contains("SYNTHETIC-SECRET"));
        assert_eq!(auth.status().await.unwrap().len(), 1);
        assert_eq!(
            auth.usable_credentials(&original.account_id)
                .await
                .unwrap()
                .access_token(),
            "test-access-0"
        );
    }
}

#[tokio::test]
async fn storage_permissions_symlinks_and_crash_marker() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let mock = Mock::new().await;
    let temp = tempfile::tempdir().unwrap();
    let auth = mock.auth(temp.path());
    let status = mock.login(&auth).await;
    let file = temp.path().join("credentials.json");
    assert_eq!(
        std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    {
        let mut locked = auth.store.lock().await.unwrap();
        let mut account = locked.account(&status.account_id).unwrap().clone();
        account.refresh_pending = true;
        locked.replace(account).unwrap();
    }
    // The crash marker blocks refreshing, not use of an unexpired access token.
    expire(&auth, &status.account_id).await;
    assert_eq!(
        mock.auth(temp.path())
            .usable_credentials(&status.account_id)
            .await
            .unwrap_err().category().clone(),
        AuthError::RefreshUncertain
    );
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(matches!(auth.status().await.map_err(|error|error.category().clone()), Err(AuthError::Storage)));
    std::fs::remove_file(&file).unwrap();
    symlink("/etc/passwd", &file).unwrap();
    assert!(matches!(auth.status().await.map_err(|error|error.category().clone()), Err(AuthError::Storage)));
}

#[tokio::test]
async fn storage_directory_symlinks_follow_and_pin_private_destination() {
    use std::os::unix::fs::symlink;
    let mock = Mock::new().await;
    let temp = tempfile::tempdir().unwrap();
    let real = temp.path().join("real");
    std::fs::create_dir(&real).unwrap();
    let auth = mock.auth(&real.join("auth"));
    let status = mock.login(&auth).await;

    // A whole config directory may be a relative symlink, with a chain of aliases.
    let alias = temp.path().join("alias");
    symlink("real", &alias).unwrap();
    let chain = temp.path().join("chain");
    symlink("alias", &chain).unwrap();
    let via_ancestor = mock.auth(&chain.join("auth"));
    assert_eq!(via_ancestor.status().await.unwrap().len(), 1);

    // The credential directory itself may also be a symlink.
    let leaf = temp.path().join("auth-alias");
    symlink(real.join("auth"), &leaf).unwrap();
    let via_leaf = mock.auth(&leaf);
    assert_eq!(via_leaf.status().await.unwrap().len(), 1);

    // Resolve before storing the path: retargeting an alias must not switch stores.
    std::fs::remove_file(&alias).unwrap();
    symlink("other", &alias).unwrap();
    assert_eq!(via_ancestor.usable_credentials(&status.account_id).await.unwrap().access_token(), "test-access-0");
    assert!(!temp.path().join("other").exists());
}

#[test]
fn storage_directory_symlinks_reject_unsafe_or_invalid_destinations() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let temp = tempfile::tempdir().unwrap();
    let real = temp.path().join("real");
    std::fs::create_dir(&real).unwrap();
    std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o755)).unwrap();
    let alias = temp.path().join("alias");
    symlink(&real, &alias).unwrap();
    assert!(crate::input::directory(Some(alias.clone())).and_then(Auth::new).is_err());
    std::fs::remove_file(&alias).unwrap();
    symlink("missing", &alias).unwrap();
    assert!(crate::input::directory(Some(alias.clone())).and_then(Auth::new).is_err());
    assert!(!temp.path().join("missing").exists());
    std::fs::remove_file(&alias).unwrap();
    std::fs::write(temp.path().join("file"), b"not a directory").unwrap();
    symlink("file", &alias).unwrap();
    assert!(crate::input::directory(Some(alias.clone())).and_then(Auth::new).is_err());
    std::fs::remove_file(&alias).unwrap();
    symlink("alias", &alias).unwrap();
    assert!(crate::input::directory(Some(alias)).and_then(Auth::new).is_err());
}

#[tokio::test]
async fn logout_reports_unconfirmed_remote_revocation() {
    let mock = Mock::new().await;
    let temp = tempfile::tempdir().unwrap();
    let auth = mock.auth(temp.path());
    let status = mock.login(&auth).await;
    mock.set(|c| c.revoke_fail = true);
    let outcome = auth.logout(&status.account_id).await.unwrap();
    assert!(outcome.local_tokens_cleared);
    assert!(!outcome.remote_revocation_confirmed);
    assert_eq!(mock.shared.revocations.load(Ordering::SeqCst), 3);
    assert_eq!(
        auth.usable_credentials(&status.account_id)
            .await
            .unwrap_err().category().clone(),
        AuthError::ReauthenticationRequired
    );
}

// Spawn the test binary itself, never exposing a mock-provider switch in production.
#[test]
#[ignore = "helper invoked only by the cross-process regression"]
fn refresh_child() {
    let directory = std::env::var_os("MRC_TEST_STORE").unwrap();
    let base = std::env::var("MRC_TEST_BASE").unwrap();
    let id = std::env::var("MRC_TEST_ACCOUNT").unwrap();
    let auth = Auth {
        store: store::Store::new(crate::input::directory(Some(directory.into())).unwrap()).unwrap(),
        provider: Provider::at(&base).unwrap(),
    };
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let result = runtime.block_on(auth.usable_credentials(&id)).unwrap();
    assert_eq!(result.access_token(), "test-access-1");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn independent_processes_do_not_race_rotating_refresh() {
    let mock = Mock::new().await;
    let temp = tempfile::tempdir().unwrap();
    let auth = mock.auth(temp.path());
    let status = mock.login(&auth).await;
    expire(&auth, &status.account_id).await;
    mock.set(|c| c.refresh_delay = true);
    let spawn = || {
        std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::refresh_child", "--ignored"])
            .env("MRC_TEST_STORE", temp.path())
            .env("MRC_TEST_BASE", &mock.base)
            .env("MRC_TEST_ACCOUNT", &status.account_id)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap()
    };
    let first = spawn();
    let second = spawn();
    let (a, b) = tokio::join!(
        tokio::task::spawn_blocking(move || first.wait_with_output().unwrap()),
        tokio::task::spawn_blocking(move || second.wait_with_output().unwrap())
    );
    let a = a.unwrap();
    let b = b.unwrap();
    assert!(a.status.success(), "{}", String::from_utf8_lossy(&a.stdout));
    assert!(b.status.success(), "{}", String::from_utf8_lossy(&b.stdout));
    assert_eq!(mock.shared.refreshes.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn cancellation_during_refresh_leaves_durable_uncertainty() {
    let mock = Mock::new().await;
    let temp = tempfile::tempdir().unwrap();
    let auth = mock.auth(temp.path());
    let status = mock.login(&auth).await;
    expire(&auth, &status.account_id).await;
    mock.set(|c| c.refresh_delay = true);
    let child_auth = auth.clone();
    let id = status.account_id.clone();
    let task = tokio::spawn(async move { child_auth.usable_credentials(&id).await });
    while mock.shared.refreshes.load(Ordering::SeqCst) == 0 {
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    task.abort();
    let _ = task.await;
    assert_eq!(
        mock.auth(temp.path())
            .usable_credentials(&status.account_id)
            .await
            .unwrap_err().category().clone(),
        AuthError::RefreshUncertain
    );
    assert_eq!(mock.shared.refreshes.load(Ordering::SeqCst), 1);
    assert_eq!(auth.status().await.unwrap()[0].state, crate::AccountState::RefreshUncertain);
}

#[tokio::test]
async fn refresh_validates_new_identity_and_requires_replacement_token() {
    let mock = Mock::new().await;
    let temp = tempfile::tempdir().unwrap();
    let auth = mock.auth(temp.path());
    let status = mock.login(&auth).await;
    expire(&auth, &status.account_id).await;
    mock.set(|c| c.claim_overrides = Some(json!({"sub":"changed"})));
    assert_eq!(
        auth.usable_credentials(&status.account_id)
            .await
            .unwrap_err().category().clone(),
        AuthError::RefreshUncertain
    );
    let locked = auth.store.lock().await.unwrap();
    assert_eq!(
        locked
            .account(&status.account_id)
            .unwrap()
            .tokens
            .as_ref()
            .unwrap()
            .refresh_token
            .expose(),
        "test-refresh-0"
    );
    drop(locked);
    // Reauthorization is the explicit recovery operation, never another bootstrap.
    mock.set(|c| c.claim_overrides = None);
    let mut pending = mock
        .pending(
            &auth,
            Some(&status.account_id),
            "http://127.0.0.1:1455/auth/callback",
        )
        .await;
    let cb = callback(&pending, None);
    auth.complete_login(&mut pending, &cb).await.unwrap();
    expire(&auth, &status.account_id).await;
    mock.set(|c| c.missing_refresh = true);
    assert_eq!(
        auth.usable_credentials(&status.account_id)
            .await
            .unwrap_err().category().clone(),
        AuthError::RefreshUncertain
    );
}

#[tokio::test]
async fn separate_registrations_with_same_identity_remain_separate() {
    let mock = Mock::new().await;
    let temp = tempfile::tempdir().unwrap();
    let auth = mock.auth(temp.path());
    let first = mock.login(&auth).await;
    let mut pending = mock
        .pending(&auth, None, "http://127.0.0.1:1455/auth/callback")
        .await;
    let cb = callback(&pending, Some("oaiapp_second_workspace"));
    let second = auth.complete_login(&mut pending, &cb).await.unwrap();
    assert_eq!(first.subject, second.subject);
    assert_eq!(first.email, second.email);
    assert_ne!(first.account_id, second.account_id);
    assert_ne!(first.client_id, second.client_id);
    assert_eq!(auth.status().await.unwrap().len(), 2);
    auth.logout(&first.account_id).await.unwrap();
    assert!(auth.usable_credentials(&second.account_id).await.is_ok());
}

#[tokio::test]
async fn expired_code_retries_using_issued_identity_and_fresh_attempt() {
    let mock = Mock::new().await;
    let temp = tempfile::tempdir().unwrap();
    let auth = mock.auth(temp.path());
    let mut pending = mock
        .pending(&auth, None, "http://127.0.0.1:1455/auth/callback")
        .await;
    let before = params(&pending);
    let cb = callback(&pending, Some("oaiapp_test"));
    mock.set(|c| c.error = Some((400, "invalid_grant".to_owned())));
    assert_eq!(
        auth.complete_login(&mut pending, &cb).await.unwrap_err().category().clone(),
        AuthError::CodeExpired
    );
    assert_eq!(
        auth.complete_login(&mut pending, &cb).await.unwrap_err().category().clone(),
        AuthError::CodeExpired
    );
    assert_eq!(mock.shared.forms.lock().unwrap().len(), 1);
    let mut retry = auth.retry_login(pending).unwrap();
    let after = params(&retry);
    assert_eq!(after["client_id"], "oaiapp_test");
    assert!(!after.contains_key("agent_name_hint"));
    for name in ["state", "nonce", "code_challenge"] {
        assert_ne!(before[name], after[name]);
    }
    mock.set(|c| {
        c.error = None;
        c.nonce = after["nonce"].clone();
    });
    let cb = callback(&retry, None);
    assert_eq!(
        auth.complete_login(&mut retry, &cb).await.unwrap().state,
        crate::AccountState::Authenticated
    );
    assert_eq!(
        auth.complete_login(&mut retry, &cb).await.unwrap_err().category().clone(),
        AuthError::CodeExpired
    );
}

#[tokio::test]
async fn invalid_completion_is_single_use_and_cannot_be_retried() {
    let mock = Mock::new().await;
    let temp = tempfile::tempdir().unwrap();
    let auth = mock.auth(temp.path());
    let mut pending = mock
        .pending(&auth, None, "http://127.0.0.1:1455/auth/callback")
        .await;
    let cb = callback(&pending, Some("oaiapp_test"));
    let invalid = cb.replace(&params(&pending)["state"], "wrong");
    assert_eq!(
        auth.complete_login(&mut pending, &invalid)
            .await
            .unwrap_err().category().clone(),
        AuthError::Callback
    );
    assert_eq!(
        auth.complete_login(&mut pending, &cb).await.unwrap_err().category().clone(),
        AuthError::CodeExpired
    );
    assert!(matches!(
        auth.retry_login(pending),
        Err(AuthError::CodeExpired)
    ));
    assert!(mock.shared.forms.lock().unwrap().is_empty());
}

#[tokio::test]
async fn earliest_refresh_timing_is_honored_and_refresh_omitted_id_retains_identity_hint() {
    let mock = Mock::new().await;
    let temp = tempfile::tempdir().unwrap();
    let auth = mock.auth(temp.path());
    let status = mock.login(&auth).await;
    {
        let mut locked = auth.store.lock().await.unwrap();
        let mut account = locked.account(&status.account_id).unwrap().clone();
        let token = account.tokens.as_mut().unwrap();
        token.expires_at = now().unwrap() + 30;
        token.earliest_refresh_at = Some(now().unwrap() + 20);
        locked.replace(account).unwrap();
    }
    assert_eq!(
        auth.usable_credentials(&status.account_id)
            .await
            .unwrap()
            .access_token(),
        "test-access-0"
    );
    assert_eq!(mock.shared.refreshes.load(Ordering::SeqCst), 0);
    {
        let mut locked = auth.store.lock().await.unwrap();
        let mut account = locked.account(&status.account_id).unwrap().clone();
        account.tokens.as_mut().unwrap().earliest_refresh_at = None;
        locked.replace(account).unwrap();
    }
    mock.set(|c| c.missing_id = true);
    assert_eq!(
        auth.usable_credentials(&status.account_id)
            .await
            .unwrap()
            .access_token(),
        "test-access-1"
    );
    let locked = auth.store.lock().await.unwrap();
    assert!(
        !locked
            .account(&status.account_id)
            .unwrap()
            .tokens
            .as_ref()
            .unwrap()
            .id_token
            .expose()
            .is_empty()
    );
}

#[tokio::test]
async fn incomplete_first_registration_preserves_existing_account_and_does_not_exchange() {
    let mock = Mock::new().await;
    let temp = tempfile::tempdir().unwrap();
    let auth = mock.auth(temp.path());
    let saved = mock.login(&auth).await;
    let count = mock.shared.forms.lock().unwrap().len();
    let mut pending = mock
        .pending(&auth, None, "http://127.0.0.1:1455/auth/callback")
        .await;
    let cb = callback(&pending, None);
    assert_eq!(
        auth.complete_login(&mut pending, &cb).await.unwrap_err().category().clone(),
        AuthError::RegistrationIncomplete
    );
    assert_eq!(mock.shared.forms.lock().unwrap().len(), count);
    assert_eq!(
        auth.usable_credentials(&saved.account_id)
            .await
            .unwrap()
            .access_token(),
        "test-access-0"
    );
    assert_eq!(auth.status().await.unwrap().len(), 1);
}

#[tokio::test]
async fn cancellation_during_rotation_retains_intent_and_does_not_replay() {
    let mock = Mock::new().await;
    let temp = tempfile::tempdir().unwrap();
    let auth = mock.auth(temp.path());
    let status = mock.login(&auth).await;
    expire(&auth, &status.account_id).await;
    mock.set(|config| config.refresh_delay = true);
    let cancel = async {
        while mock.shared.refreshes.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        auth.request_cancel();
    };
    let (result, ()) = tokio::join!(auth.usable_credentials(&status.account_id), cancel);
    assert_eq!(result.unwrap_err().category().clone(), AuthError::RefreshUncertain);
    let reopened = mock.auth(temp.path());
    assert!(reopened.store.lock().await.unwrap().account(&status.account_id).unwrap().refresh_pending);
    assert_eq!(reopened.usable_credentials(&status.account_id).await.unwrap_err().category().clone(), AuthError::RefreshUncertain);
    assert_eq!(mock.shared.refreshes.load(Ordering::SeqCst), 1);
}
#[tokio::test]
async fn cancellation_joins_lock_owner_and_completed_credentials_keep_outcome() {
    let mock = Mock::new().await;
    let temp = tempfile::tempdir().unwrap();
    let auth = mock.auth(temp.path());
    let status = mock.login(&auth).await;
    let credentials = auth.usable_credentials(&status.account_id).await.unwrap();
    let locked = auth.store.lock().await.unwrap();
    let cancel = async {
        tokio::time::sleep(Duration::from_millis(40)).await;
        auth.request_cancel();
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(1), async {
        tokio::join!(auth.status(), cancel)
    }).await.unwrap();
    assert_eq!(result.unwrap_err().category().clone(), AuthError::Cancelled);
    assert_eq!(credentials.access_token(), "test-access-0");
    drop(locked);
    assert!(mock.auth(temp.path()).status().await.is_ok());
}

#[tokio::test]
async fn exhausted_revisions_fail_before_logout_refresh_or_install_effects() {
    let mock = Mock::new().await;
    let temp = tempfile::tempdir().unwrap();
    let auth = mock.auth(temp.path());
    let status = mock.login(&auth).await;
    expire(&auth, &status.account_id).await;
    for revision in [u64::MAX - 1, u64::MAX] {
        let mut locked = auth.store.lock().await.unwrap();
        let mut account = locked.account(&status.account_id).unwrap().clone();
        account.revision = revision;
        locked.replace(account).unwrap();
        drop(locked);
        let before = std::fs::read(temp.path().join("credentials.json")).unwrap();
        assert!(matches!(auth.usable_credentials(&status.account_id).await, Err(AuthError::Storage)));
        assert_eq!(mock.shared.refreshes.load(Ordering::SeqCst), 0);
        assert_eq!(std::fs::read(temp.path().join("credentials.json")).unwrap(), before);
        if revision == u64::MAX {
            assert!(matches!(auth.logout(&status.account_id).await, Err(AuthError::Storage)));
            assert_eq!(mock.shared.revocations.load(Ordering::SeqCst), 0);
            let pending = mock.pending(&auth, Some(&status.account_id), "http://127.0.0.1:1455/auth/callback").await;
            let mut locked = auth.store.lock().await.unwrap();
            let account = locked.account(&status.account_id).unwrap().clone();
            assert!(matches!(locked.install(&pending, account), Err(AuthError::Storage)));
            assert_eq!(std::fs::read(temp.path().join("credentials.json")).unwrap(), before);
        }
    }
}

#[tokio::test]
async fn profile_names_persist_clear_and_survive_reauthorization() {
    let mock = Mock::new().await;
    let temp = tempfile::tempdir().unwrap();
    let auth = mock.auth(temp.path());
    let original = mock.login(&auth).await;
    assert!(original.name.is_none());
    let before = std::fs::read(temp.path().join("credentials.json")).unwrap();
    let named = auth.rename(&original.account_id, Some("Personal".into())).await.unwrap();
    assert_eq!(named.account_id, original.account_id);
    assert_eq!(mock.auth(temp.path()).status().await.unwrap()[0].name.as_deref(), Some("Personal"));
    let after = std::fs::read(temp.path().join("credentials.json")).unwrap();
    let before: Value = serde_json::from_slice(&before).unwrap();
    let after: Value = serde_json::from_slice(&after).unwrap();
    assert_eq!(before["accounts"][0]["tokens"], after["accounts"][0]["tokens"]);
    for name in ["", "  ", "bad\nname", &"a".repeat(129)] {
        assert_eq!(auth.rename(&original.account_id, Some(name.into())).await.unwrap_err().category().clone(), AuthError::InvalidRequest);
    }
    assert_eq!(auth.rename("missing", Some("Name".into())).await.unwrap_err().category().clone(), AuthError::AccountMissing);
    let mut pending = mock.pending(&auth, Some(&original.account_id), "http://127.0.0.1:1455/auth/callback").await;
    let url = callback(&pending, Some("oaiapp_test"));
    assert_eq!(auth.complete_login(&mut pending, &url).await.unwrap().name.as_deref(), Some("Personal"));
    assert!(auth.rename(&original.account_id, None).await.unwrap().name.is_none());
    assert!(mock.auth(temp.path()).status().await.unwrap()[0].name.is_none());
}

#[tokio::test]
async fn default_account_is_explicit_persistent_and_rejects_unknown_accounts() {
    let server = Mock::new().await;
    let dir = tempfile::tempdir().unwrap();
    let auth = server.auth(dir.path());
    assert_eq!(auth.default_account().await.unwrap(), None);
    let saved = server.login(&auth).await;
    assert_eq!(auth.default_account().await.unwrap(), None); // Login is not selection.
    assert_eq!(auth.set_default_account(Some(saved.account_id.clone())).await.unwrap(), Some(saved.account_id.clone()));
    let reopened = server.auth(dir.path());
    assert_eq!(reopened.default_account().await.unwrap(), Some(saved.account_id.clone()));
    assert!(matches!(reopened.set_default_account(Some("missing".into())).await, Err(AuthError::AccountMissing)));
    assert_eq!(auth.default_account().await.unwrap(), Some(saved.account_id.clone()));
    auth.rename(&saved.account_id, Some("Work".into())).await.unwrap();
    assert_eq!(auth.default_account().await.unwrap(), Some(saved.account_id));
    assert_eq!(auth.set_default_account(None).await.unwrap(), None);
    assert_eq!(reopened.default_account().await.unwrap(), None);
}

#[tokio::test]
async fn account_identity_is_explicit_local_metadata_without_credentials_or_mutations() {
    use mrc_wire_provider::auth::{AccountQuery,AccountQueryInput};
    let mock=Mock::new().await;let dir=tempfile::tempdir().unwrap();let auth=mock.auth(dir.path());
    let first=mock.login(&auth).await;
    let before=std::fs::read(dir.path().join("credentials.json")).unwrap();
    let identity=auth.account_query(AccountQueryInput{account_id:Some(first.account_id.clone()),query:AccountQuery::Identity}).await.unwrap();
    assert_eq!(identity.payload["identity"]["account_id"],first.account_id);
    assert_eq!(identity.payload["provenance"],"local_authenticated_metadata");
    let bytes=serde_json::to_string(&identity).unwrap();assert!(!bytes.contains("access_token"));assert!(!bytes.contains("refresh_token"));
    let after=std::fs::read(dir.path().join("credentials.json")).unwrap();assert_eq!(before,after);
    assert!(matches!(auth.account_query(AccountQueryInput{account_id:Some("missing".into()),query:AccountQuery::Identity}).await,Err(AuthError::AccountMissing)));
}

#[tokio::test]
async fn account_queries_audit_grant_without_credentials_or_refresh() {
    use mrc_wire_provider::auth::{AccountOutcome, AccountQuery, AccountQueryInput, AnalyticsReport};
    use mrc_discovery_protocol::validation::Validate;
    let mock = Mock::new().await;
    let dir = tempfile::tempdir().unwrap();
    let auth = mock.auth(dir.path());
    let account = mock.login(&auth).await;
    auth.logout(&account.account_id).await.unwrap();
    let before = std::fs::read(dir.path().join("credentials.json")).unwrap();
    let mut queries = vec![
        AccountQuery::Usage, AccountQuery::ResetCredits, AccountQuery::Profile,
        AccountQuery::ThreadUsage { thread_id: "explicit-provider-thread".into() },
        AccountQuery::Workspaces, AccountQuery::Settings, AccountQuery::Notices,
        AccountQuery::PlanHistory, AccountQuery::CreditEvents,
    ];
    for report in [AnalyticsReport::Tokens, AnalyticsReport::WorkspaceTokens,
        AnalyticsReport::WorkspaceCredits, AnalyticsReport::Messages,
        AnalyticsReport::Plugins, AnalyticsReport::Skills] {
        queries.push(AccountQuery::Analytics { report,
            start_date: "2026-01-01".into(), end_date: "2026-01-07".into() });
    }
    for query in queries {
        let result = auth.account_query(AccountQueryInput {
            account_id: Some(account.account_id.clone()), query: query.clone(),
        }).await.unwrap();
        result.validate().unwrap();
        assert_eq!(result.query, query);
        assert_eq!(result.outcome, AccountOutcome::Unsupported);
        assert_eq!(result.http_status, None);
        assert_eq!(result.provider_request_id, None);
        assert_eq!(result.payload["code"], "account_query_not_established_for_grant");
        assert!(result.payload.get("used_percent").is_none());
    }
    let identity = auth.account_query(AccountQueryInput {
        account_id: Some(account.account_id.clone()), query: AccountQuery::Identity,
    }).await.unwrap();
    assert_eq!(identity.payload["identity"]["state"], "authentication_required");
    assert_eq!(std::fs::read(dir.path().join("credentials.json")).unwrap(), before);
    assert_eq!(mock.shared.refreshes.load(Ordering::SeqCst), 0);
    assert!(matches!(auth.account_query(AccountQueryInput {
        account_id: Some("missing".into()), query: AccountQuery::Usage,
    }).await, Err(AuthError::AccountMissing)));
}


#[tokio::test]
async fn codex_method_is_isolated_native_pkce_login_and_refresh() {
    use crate::LoginMethod::{Codex, Dynamic};
    let mock = Mock::new().await;
    let dir = tempfile::tempdir().unwrap();
    let auth = mock.auth(dir.path());
    let model = mock.login(&auth).await;
    auth.set_default_account(Some(model.account_id.clone())).await.unwrap();
    let before = std::fs::read(dir.path().join("credentials.json")).unwrap();
    let mut pending = auth.begin_login_with_method(None, "http://localhost:1455/auth/callback", false, Some(Codex)).await.unwrap();
    let params = params(&pending);
    assert_eq!(Url::parse(pending.authorization_url()).unwrap().path(), "/oauth/authorize");
    assert_eq!(params["client_id"], crate::protocol::CODEX_CLIENT);
    assert_eq!(params["scope"], "openid profile email offline_access");
    assert_eq!(params["code_challenge_method"], "S256");
    assert!(!params.contains_key("resource") && !params.contains_key("ext_agent_host_id"));
    assert_eq!(std::fs::read(dir.path().join("credentials.json")).unwrap(), before);
    mock.set(|c| { c.nonce = params["nonce"].clone(); c.omit_scope = true; });
    let callback = format!("{}?code=test-code&state={}", pending.redirect_uri(), params["state"]);
    let account = auth.complete_login(&mut pending, &callback).await.unwrap();
    assert_eq!(account.method, Codex);
    assert_ne!(account.account_id, model.account_id);
    assert_eq!(auth.default_account().await.unwrap().as_deref(), Some(model.account_id.as_str()));
    assert_eq!(auth.account_data_default().await.unwrap(), None);
    assert_eq!(auth.status().await.unwrap().len(), 2);
    assert!(matches!(auth.begin_login_with_method(Some(&account.account_id), "http://localhost:1455/auth/callback", false, Some(Dynamic)).await, Err(AuthError::Conflict)));
    // Reauthorize with the saved method, not a CLI-selected fallback.
    let again = auth.begin_login(Some(&account.account_id), "http://localhost:1455/auth/callback", false).await.unwrap();
    assert_eq!(Url::parse(again.authorization_url()).unwrap().path(), "/oauth/authorize");
    // Force local synthetic credentials to expire, then exercise native refresh.
    {
        let mut locked = auth.store.lock().await.unwrap();
        let mut saved = locked.account(&account.account_id).unwrap().clone();
        saved.tokens.as_mut().unwrap().expires_at = now().unwrap();
        saved.tokens.as_mut().unwrap().received_at = now().unwrap() - 3600;
        locked.replace(saved).unwrap();
    }
    mock.set(|c| { c.missing_id = true; c.missing_refresh = true; });
    auth.usable_credentials(&account.account_id).await.unwrap();
    let forms = mock.shared.forms.lock().unwrap();
    let form = forms.last().unwrap();
    assert_eq!(form["grant_type"], "refresh_token");
    assert_eq!(form["client_id"], crate::protocol::CODEX_CLIENT);
    assert!(!form.contains_key("resource"));
    assert!(mock.shared.paths.lock().unwrap().iter().filter(|p| p.as_str() == "/oauth/token").count() >= 2);
    drop(forms);
    assert_eq!(auth.store.lock().await.unwrap().account(&model.account_id).unwrap().method, Dynamic);
    // Multiple independent profiles may legitimately share the fixed client registration.
    mock.set(|c| { c.missing_id = false; c.missing_refresh = false; });
    let mut pending = auth.begin_login_with_method(None, "http://localhost:1455/auth/callback", false, Some(Codex)).await.unwrap();
    let params = params_for_test(&pending);
    mock.set(|c| c.nonce = params["nonce"].clone());
    let callback = format!("{}?code=another-code&state={}", pending.redirect_uri(), params["state"]);
    auth.complete_login(&mut pending, &callback).await.unwrap();
    assert_eq!(auth.status().await.unwrap().len(), 3);
}
fn params_for_test(pending: &PendingLogin) -> HashMap<String, String> { params(pending) }

#[tokio::test]
async fn domain_defaults_are_independent_explicit_and_old_records_remain_dynamic() {
    use mrc_wire_provider::auth::{AccountQuery, AccountQueryInput};
    let mock = Mock::new().await;
    let dir = tempfile::tempdir().unwrap();
    let auth = mock.auth(dir.path());
    let model = mock.login(&auth).await;
    auth.set_default_account(Some(model.account_id.clone())).await.unwrap();
    assert!(matches!(auth.account_query(AccountQueryInput { account_id: None, query: AccountQuery::Identity }).await, Err(AuthError::AccountDefaultMissing)));
    assert!(matches!(auth.set_account_data_default(Some("missing".into())).await, Err(AuthError::AccountMissing)));
    auth.set_account_data_default(Some(model.account_id.clone())).await.unwrap();
    let result = auth.account_query(AccountQueryInput { account_id: None, query: AccountQuery::Identity }).await.unwrap();
    assert_eq!(result.account_id, model.account_id);
    auth.set_account_data_default(None).await.unwrap();
    assert_eq!(auth.default_account().await.unwrap(), Some(model.account_id.clone()));
    // Load the original storage shape without new fields, without a rewrite on read.
    let path = dir.path().join("credentials.json");
    let mut old: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    old.as_object_mut().unwrap().remove("account_data_default");
    for account in old["accounts"].as_array_mut().unwrap() { account.as_object_mut().unwrap().remove("method"); }
    std::fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();
    let before = std::fs::read(&path).unwrap();
    assert_eq!(auth.status().await.unwrap()[0].method, crate::LoginMethod::Dynamic);
    assert_eq!(auth.account_data_default().await.unwrap(), None);
    assert_eq!(auth.default_account().await.unwrap(), Some(model.account_id));
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

#[tokio::test]
async fn quota_uses_account_domain_preserves_rejections_and_does_not_mutate_login_on_401() {
    use mrc_wire_provider::auth::{AccountQuery, AccountQueryInput, AccountOutcome};
    let mock = Mock::new().await;
    let dir = tempfile::tempdir().unwrap();
    let auth = mock.auth(dir.path());
    let model = mock.login(&auth).await;
    auth.set_default_account(Some(model.account_id.clone())).await.unwrap();
    let mut pending = auth.begin_login_with_method(None, "http://localhost:1455/auth/callback", false, Some(LoginMethod::Codex)).await.unwrap();
    let params = params(&pending);
    mock.set(|c| { c.nonce = params["nonce"].clone(); c.claim_overrides = Some(json!({"https://api.openai.com/auth":{"chatgpt_account_id":"test-workspace"}})); });
    let callback = format!("{}?code=quota-code&state={}", pending.redirect_uri(), params["state"]);
    let account = auth.complete_login(&mut pending, &callback).await.unwrap();
    auth.set_account_data_default(Some(account.account_id.clone())).await.unwrap();
    let before = std::fs::read(dir.path().join("credentials.json")).unwrap();
    for (status, payload) in [
        (200, json!({"plan_type":"test", "rate_limit":{"primary_window":{"used_percent":8,"limit_window_seconds":604800,"reset_at":2000000000}},"unknown":null})),
        (401, json!({"error":{"code":"no_matching_rule","message":"Unauthorized","type":"rejected_by_access_enforcement"},"status":401})),
        (403, json!({"error":"forbidden"})),
        (429, json!({"error":"rate_limited"})),
    ] {
        mock.set(|c| c.quota_reply = Some((status, payload.to_string())));
        let data = auth.account_query(AccountQueryInput { account_id: None, query: AccountQuery::Usage }).await.unwrap();
        assert_eq!(data.account_id, account.account_id);
        assert_eq!(data.identity.as_ref().unwrap().account_id, account.account_id);
        assert_eq!(data.provider_account_id.as_deref(), Some("test-workspace"));
        assert_eq!(data.http_status, Some(status));
        assert_eq!(data.outcome, if status == 200 { AccountOutcome::Success } else { AccountOutcome::Rejected });
        assert_eq!(data.payload, payload);
        data.validate().unwrap();
        assert_eq!(std::fs::read(dir.path().join("credentials.json")).unwrap(), before);
    }
    let headers = mock.shared.quota_headers.lock().unwrap();
    assert_eq!(headers.len(), 4);
    assert!(headers.iter().all(|h| h.to_ascii_lowercase().contains("chatgpt-account-id: test-workspace") && h.to_ascii_lowercase().contains("authorization: bearer test-access-0")));
    drop(headers);
    assert_eq!(mock.shared.refreshes.load(Ordering::SeqCst), 0);
    let data = auth.account_query(AccountQueryInput { account_id: Some(model.account_id.clone()), query: AccountQuery::Usage }).await.unwrap();
    assert_eq!(data.outcome, AccountOutcome::Unsupported);
    let data = auth.account_query(AccountQueryInput { account_id: None, query: AccountQuery::Settings }).await.unwrap();
    assert_eq!(data.outcome, AccountOutcome::Unsupported);
    assert!(data.payload["resource"].is_null());
    assert_eq!(data.identity.as_ref().unwrap().method, LoginMethod::Codex);
    assert_eq!(data.provider_account_id.as_deref(), Some("test-workspace"));
    assert_eq!(mock.shared.quota_headers.lock().unwrap().len(), 4);
    assert_eq!(auth.default_account().await.unwrap(), Some(model.account_id));
    // Malformed success and credential-echoing payloads are never published.
    for body in ["not-json", "{\"access_token\":\"secret\"}", "{\"echo\":\"test-access-0\"}"] {
        mock.set(|c| c.quota_reply = Some((200, body.into())));
        assert!(matches!(auth.account_query(AccountQueryInput { account_id: None, query: AccountQuery::Usage }).await.map_err(|error|error.category().clone()), Err(AuthError::ProviderResponse)));
    }
    mock.set(|c| c.quota_reply = Some((200, "x".repeat(2 * 1024 * 1024))));
    assert!(matches!(auth.account_query(AccountQueryInput { account_id: None, query: AccountQuery::Usage }).await, Err(AuthError::ResponseLimit)));
    mock.set(|c| c.quota_reply = Some((401, "Unauthorized".into())));
    let data = auth.account_query(AccountQueryInput { account_id: None, query: AccountQuery::Usage }).await.unwrap();
    assert_eq!(data.outcome, AccountOutcome::Rejected);
    assert_eq!(data.payload, json!("Unauthorized"));
}
