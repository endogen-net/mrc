//! Authenticated, named transport routes. Native requests and replies stay opaque.
use crate::{client, failure::Failure, network::Rejection};
use serde::Deserialize;
use std::{collections::BTreeMap, path::PathBuf};
use tokio::io::{AsyncBufRead, AsyncWrite};
use tokio_util::sync::CancellationToken;

pub const TRANSPORT: &str = "mrc-session";
pub const TRANSPORT_VERSION: u8 = 2;
pub const FRAME_LIMIT: usize = 40 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub bind: String,
    pub key_phrase_file: PathBuf,
    pub routes: BTreeMap<String, PathBuf>,
    #[serde(default)] pub state_directory: Option<PathBuf>,
    /// Opt in to output journaling and offline replay. Prompt receipts are independent.
    #[serde(default)] pub output_replay: bool,
}
impl Config {
    pub fn validate(&self) -> Result<(), Failure> {
        if self.bind.parse::<std::net::SocketAddr>().is_err() || !self.key_phrase_file.is_absolute()
            || self.state_directory.as_ref().is_some_and(|path|!path.is_absolute())
            || self.routes.is_empty() || self.routes.len() > 128 {
            return Err(client::failure("invalid_config"));
        }
        for (name, path) in &self.routes {
            if !protocol::interfaces::runtime_gate::target(name)
                || protocol::interfaces::runtime_gate::socket(path).is_err() {
                return Err(client::failure("invalid_route"));
            }
        }
        Ok(())
    }
}

pub struct Gateway {
    pub config: Config,
    pub epoch: String,
    pub recovery: std::sync::Arc<crate::recovery::Recovery>,
}
impl Gateway {
    pub fn new(config: Config) -> Result<Self, Failure> {
        config.validate()?;
        let directory=config.state_directory.clone().unwrap_or_else(||config.key_phrase_file.with_extension("gateway-state"));
        let recovery=crate::recovery::Recovery::open(directory).map_err(|_|client::failure("recovery_storage_unavailable"))?;
        Ok(Self { config, epoch: uuid::Uuid::new_v4().to_string(), recovery })
    }

    /// One authenticated session carries independent native calls and streams.
    pub async fn connect<R: AsyncBufRead + Unpin, W: AsyncWrite + Unpin>(
        &self, reader: &mut R, writer: &mut W, stop: &CancellationToken,
    ) -> Result<(), Rejection> {
        crate::session::serve(self, reader, writer, stop).await
    }

    #[cfg(test)]
    pub fn fixture() -> Self {
        Self { recovery: crate::recovery::Recovery::open(std::env::temp_dir().join(format!("mrc-gateway-test-{}",uuid::Uuid::new_v4()))).unwrap(), epoch: "test-epoch".into(), config: Config { bind: "127.0.0.1:0".into(),
            key_phrase_file: "/unused".into(), routes: BTreeMap::new(), state_directory: None, output_replay: false } }
    }
}
