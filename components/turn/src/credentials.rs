//! Sensitive caller-supplied provider input, never an observation or outcome.
use crate::contract::Failure;
use serde::Deserialize;
use zeroize::Zeroize;
pub struct Credentials {
    access_token: String,
    expires_at: u64,
}
impl Drop for Credentials {
    fn drop(&mut self) {
        self.access_token.zeroize();
    }
}
impl Credentials {
    /// Admit transient credentials for an in-process caller. Never serializes the token.
    pub fn new(access_token: String, expires_at: u64) -> Result<Self, Failure> {
        let credentials = Self { access_token, expires_at };
        credentials.validate()?;
        Ok(credentials)
    }

    fn validate(&self) -> Result<(), Failure> {
        crate::definitions::validate_credentials(&self.access_token, self.expires_at)
    }
    // Structural invariants are established by decoding; only time can change.
    pub(crate) fn recheck_expiry(&self) -> Result<(), Failure> {
        if crate::definitions::valid_expiry(self.expires_at) {
            Ok(())
        } else {
            Err(Failure::new("credentials_expired"))
        }
    }
    pub(crate) fn bearer(&self) -> &str {
        &self.access_token
    }
    pub(crate) fn expires_at(&self) -> u64 { self.expires_at }
}

pub(crate) use protocol::interfaces::turn::Credentials as WireCredentials;
pub(crate) trait NormalizeCredentials { fn normalize(self) -> Credentials; }
impl NormalizeCredentials for WireCredentials {
    fn normalize(self) -> Credentials {
        Credentials {
            access_token: self.access_token.clone(),
            expires_at: self.expires_at,
        }
    }
}
impl<'de> Deserialize<'de> for Credentials {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let credentials = WireCredentials::deserialize(d)?.normalize();
        credentials
            .validate()
            .map_err(|e| serde::de::Error::custom(e.code))?;
        Ok(credentials)
    }
}
