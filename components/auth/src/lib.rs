//! OpenAI-specific authentication owner. No model execution lives here.
//! Credential-bearing types deliberately redact Debug and have no public Serialize.
#![cfg(unix)]
pub(crate) mod clock;
mod callback;
pub mod input;
pub mod output;
#[doc(hidden)]
pub mod records;
#[doc(hidden)]
pub mod definitions;
mod protocol;
mod account_data;
mod errors;
mod store;

pub use callback::Loopback;
pub use mrc_discovery_protocol::interfaces::auth::LoginMethod;
pub use protocol::{PendingLogin, RESOURCE};

use serde::{Deserialize, Serialize};
use std::{
    fmt,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};
use thiserror::Error;
use zeroize::{Zeroize, ZeroizeOnDrop};

#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum AuthError {
    #[error("{category}")]
    Evidence { category: Box<AuthError>, facts: serde_json::Map<String, serde_json::Value>, prior: Vec<AuthError> },
    #[error("invalid auth request")]
    InvalidRequest,
    #[error("provider account response is invalid or contains credential material")]
    ProviderResponse,
    #[error("provider account response exceeds the required product limit")]
    ResponseLimit,
    #[error("authorization declined")]
    Declined,
    #[error("authorization failed; restart sign-in")]
    AuthorizationFailed,
    #[error("invalid callback or state")]
    Callback,
    #[error("registration did not return an issued client ID")]
    RegistrationIncomplete,
    #[error("produced result violates the public product shape")]
    InvalidProduct,
    #[error("invalid token response")]
    TokenResponse,
    #[error("ID token validation failed")]
    Identity,
    #[error("ChatGPT plan permission is missing; enable it by reauthorizing this account")]
    MissingScope,
    #[error("authentication network/server failure")]
    Network,
    #[error("authentication client configuration was rejected")]
    ClientConfiguration,
    #[error("authorization code expired or was consumed; restart sign-in")]
    CodeExpired,
    #[error("interactive authentication is required")]
    ReauthenticationRequired,
    #[error("refresh outcome is uncertain; reauthorize the saved account")]
    RefreshUncertain,
    #[error("protected authentication storage is unavailable or invalid")]
    Storage,
    #[error("credential publication durability is uncertain")]
    PersistenceUncertain,
    #[error("authorization exchange settlement is uncertain")]
    AuthorizationUncertain,
    #[error("terminal restoration failed")]
    CleanupFailed,
    #[error("local credentials removed, but remote revocation is unconfirmed")]
    RevocationUnconfirmed,
    #[error("logout local publication is unconfirmed")]
    LogoutUncertain { remote_revocation_confirmed: bool },
    #[error("credentials require private non-terminal stdout")]
    UnsafeOutput,
    #[error("authentication storage lock timed out")]
    Busy,
    #[error("account-data default is not configured")]
    AccountDefaultMissing,
    #[error("account not found")]
    AccountMissing,
    #[error("saved registration changed during sign-in; restart sign-in")]
    Conflict,
    #[error("authorization attempt expired")]
    Expired,
    #[error("authorization cancelled")]
    Cancelled,
    #[error("loopback callback listener is unavailable")]
    Listener,
}
pub type Result<T> = std::result::Result<T, AuthError>;

#[derive(Clone, Default, Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
#[serde(transparent)]
pub(crate) struct Secret(String);
impl Secret {
    pub(crate) fn new(s: String) -> Self {
        Self(s)
    }
    pub(crate) fn expose(&self) -> &str {
        &self.0
    }
}
impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

/// Explicit credential access for trusted execution components, never model/tool output.
/// Debug is safe; tokens are available only through deliberate `access_token()` access.
pub struct UsableCredentials {
    pub account_id: String,
    pub client_id: String,
    pub subject: String,
    pub expires_at: u64,
    access_token: Secret,
}
impl UsableCredentials {
    pub fn access_token(&self) -> &str {
        self.access_token.expose()
    }
}
impl fmt::Debug for UsableCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("UsableCredentials([REDACTED])")
    }
}

pub use mrc_discovery_protocol::interfaces::auth::{AccountState, AccountStatus};
#[derive(Debug, Serialize)]
pub struct LogoutResult {
    pub local_tokens_cleared: bool,
    pub remote_revocation_confirmed: bool,
}

/// One canonical store, independent of MRC project data. Cloneable for concurrent callers.
#[derive(Clone)]
pub struct Auth {
    store: store::Store,
    provider: protocol::Provider,
}
impl Auth {
    pub fn with_reporting_context(mut self, context: mrc_reporting::Context) -> Self { self.provider.reporting = context; self }
    pub fn new(directory: input::Directory) -> Result<Self> {
        Ok(Self {
            store: store::Store::new(directory)?,
            provider: protocol::Provider::production()?,
        })
    }
    /// Request cancellation; active resource owners settle before returning.
    pub fn request_cancel(&self) { self.store.request_cancel(); }
    pub async fn cancelled(&self) { self.store.cancelled().await; }
    pub fn default_directory() -> Result<PathBuf> {
        definitions::default_directory()
    }
    pub async fn begin_login(
        &self,
        account_id: Option<&str>,
        redirect_uri: &str,
        enable_plan: bool,
    ) -> Result<PendingLogin> {
        self.begin_login_with_method(account_id, redirect_uri, enable_plan, None).await
    }
    pub async fn begin_login_with_method(
        &self, account_id: Option<&str>, redirect_uri: &str, enable_plan: bool,
        method: Option<LoginMethod>,
    ) -> Result<PendingLogin> {
        let mut locked = self.store.lock().await?;
        let host_id = locked.host_id()?;
        let account = account_id
            .map(|id| locked.account(id).cloned())
            .transpose()?;
        let saved_method = account.as_ref().map(|a| a.method);
        if saved_method.zip(method).is_some_and(|(saved, requested)| saved != requested) { return Err(AuthError::Conflict); }
        PendingLogin::new_with_method(&self.provider, host_id, account, redirect_uri, enable_plan, saved_method.or(method).unwrap_or_default())
    }
    /// Redeems an attempt at most once. Bad callbacks never reach the token endpoint.
    /// Only a code-expired result permits `retry_login` with a fresh attempt.
    pub async fn complete_login(
        &self,
        pending: &mut PendingLogin,
        callback_url: &str,
    ) -> Result<AccountStatus> {
        let callback = pending.validate_callback(callback_url);
        pending.consumed = true;
        let callback = callback?;
        let issued_id = callback.client_id.clone();
        let account = match tokio::select! { biased;
            result = self.provider.exchange(pending, callback) => result,
            _ = self.cancelled() => Err(AuthError::AuthorizationUncertain),
        } {
            Err(error) if error.category() == &AuthError::CodeExpired => {
                pending.retry_client_id = Some(issued_id);
                return Err(error);
            }
            result => result?,
        };
        let mut locked = self.store.lock().await?;
        let saved = locked.install(pending, account)?;
        Ok(saved.status())
    }
    /// Cancel the local pending attempt, discarding authorization material only.
    /// Does not remove saved credentials or claim to revoke browser authorization.
    pub fn cancel_login(&self, pending: PendingLogin) {
        drop(pending);
    }
    /// Restarts a consumed/expired code with fresh state/nonce/PKCE and the issued ID.
    /// The provisional ID is held only in memory until identity validation succeeds.
    pub fn retry_login(&self, pending: PendingLogin) -> Result<PendingLogin> {
        pending.retry(&self.provider)
    }
    pub async fn rename(&self, account_id: &str, name: Option<String>) -> Result<AccountStatus> {
        if !input::valid_account_id(account_id) || name.as_deref().is_some_and(|n| !mrc_discovery_protocol::interfaces::auth::valid_name(n)) { return Err(AuthError::InvalidRequest); }
        let mut locked = self.store.lock().await?;
        let mut account = locked.account(account_id)?.clone();
        account.name = name;
        account.revision = account.revision.checked_add(1).ok_or(AuthError::Storage)?;
        locked.replace(account.clone())?;
        Ok(account.status())
    }
    pub async fn default_account(&self) -> Result<Option<String>> { Ok(self.store.lock().await?.default_account()) }
    pub async fn set_default_account(&self, id: Option<String>) -> Result<Option<String>> {
        if id.as_deref().is_some_and(|id| !input::valid_account_id(id)) { return Err(AuthError::InvalidRequest); }
        let mut locked = self.store.lock().await?;
        locked.set_default_account(id)?;
        Ok(locked.default_account())
    }
    pub async fn account_data_default(&self) -> Result<Option<String>> { Ok(self.store.lock().await?.account_data_default()) }
    pub async fn set_account_data_default(&self, id: Option<String>) -> Result<Option<String>> {
        if id.as_deref().is_some_and(|id| !input::valid_account_id(id)) { return Err(AuthError::InvalidRequest); }
        let mut locked = self.store.lock().await?;
        locked.set_account_data_default(id)?;
        Ok(locked.account_data_default())
    }
    pub async fn status(&self) -> Result<Vec<AccountStatus>> {
        let locked = self.store.lock().await?;
        Ok(locked.accounts().iter().map(|a| a.status()).collect())
    }
    pub async fn usable_credentials(&self, account_id: &str) -> Result<UsableCredentials> {
        let mut locked = self.store.lock().await?;
        let mut account = locked.account(account_id)?.clone();
        let tokens = account
            .tokens
            .as_ref()
            .ok_or(AuthError::ReauthenticationRequired)?;
        protocol::require_method_scopes(account.method, &tokens.scopes)?;
        let now = now()?;
        if account.refresh_pending {
            // Uncertain refresh does not make a still-unexpired access token unusable.
            // Do not clear the intent or replay the possibly rotated refresh token.
            return if tokens.expires_at > now {
                account.usable()
            } else {
                Err(AuthError::RefreshUncertain)
            };
        }
        if tokens.expires_at > now.saturating_add(definitions::REFRESH_MARGIN_SECONDS) {
            return account.usable();
        }
        if tokens.expires_at > now && tokens.earliest_refresh_at.is_some_and(|t| t > now) {
            return account.usable();
        }
        if tokens.earliest_refresh_at.is_some_and(|t| t > now) {
            return Err(AuthError::TokenResponse);
        }
        // Reserve both revision transitions before any refresh effect.
        account.revision.checked_add(2).ok_or(AuthError::Storage)?;
        // Durable intent precedes the rotating-token request. On interruption, never replay blindly.
        account.refresh_pending = true;
        account.revision = account.revision.checked_add(1).ok_or(AuthError::Storage)?;
        locked.replace(account.clone())?;
        match tokio::select! { biased;
            result = self.provider.refresh(&account) => result,
            _ = self.cancelled() => Err(AuthError::RefreshUncertain.into()),
        } {
            Ok(tokens) => {
                account.tokens = Some(tokens);
                account.refresh_pending = false;
                account.revision = account.revision.checked_add(1).ok_or(AuthError::Storage)?;
                locked.replace(account.clone()).map_err(|error| {
                    if error.category() == &AuthError::PersistenceUncertain { error } else { AuthError::RefreshUncertain.caused_by(error) }
                })?;
                account.usable()
            }
            Err(protocol::TokenFailure { error, uncertain: false }) if error.category() == &AuthError::ReauthenticationRequired => {
                account.tokens = None;
                account.refresh_pending = false;
                account.revision = account.revision.checked_add(1).ok_or(AuthError::Storage)?;
                locked.replace(account).map_err(|cleanup| cleanup.caused_by(error.clone()))?;
                Err(error)
            }
            Err(protocol::TokenFailure { error, uncertain: false }) => {
                account.refresh_pending = false;
                account.revision = account.revision.checked_add(1).ok_or(AuthError::Storage)?;
                locked.replace(account).map_err(|cleanup| cleanup.caused_by(error.clone()))?;
                Err(error)
            }
            // Timeout, cancellation, malformed success, etc. may follow server rotation.
            // Preserve the old set and account/client mapping; never replay this refresh.
            Err(failure) => Err(AuthError::RefreshUncertain.caused_by(failure.error)),
        }
    }
    /// Revokes with bounded backoff, then clears local tokens even if revocation is unconfirmed.
    /// Retains the registration and host identity for returning authorization.
    pub async fn logout(&self, account_id: &str) -> Result<LogoutResult> {
        let mut locked = self.store.lock().await?;
        let mut account = locked.account(account_id)?.clone();
        let next_revision = account.revision.checked_add(1).ok_or(AuthError::Storage)?;
        let confirmed = if let Some(tokens) = account.tokens.as_ref() {
            tokio::select! { biased;
                confirmed = self.provider.revoke(&account.client_id, &tokens.refresh_token) => confirmed,
                _ = self.cancelled() => false,
            }
        } else {
            false
        };
        account.tokens = None;
        account.refresh_pending = false;
        account.revision = next_revision;
        locked.replace(account).map_err(|error| AuthError::LogoutUncertain { remote_revocation_confirmed: confirmed }.caused_by(error))?;
        Ok(LogoutResult {
            local_tokens_cleared: true,
            remote_revocation_confirmed: confirmed,
        })
    }
}

pub(crate) fn now() -> Result<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .map_err(|error| AuthError::TokenResponse.safe_native(&error,"system_time"))
}

#[cfg(test)]
mod tests;

pub mod publication;
