//! Cron clients use public contracts. Only the daemon owns entry storage/timers.
pub mod client;
pub mod service;
mod store;
pub fn fresh() -> protocol::TraceId { uuid::Uuid::new_v4().to_string().parse().expect("UUID") }
pub fn native(error: impl std::error::Error + Send + Sync + 'static) -> std::io::Error { std::io::Error::other(error) }
pub mod entry;

mod gate;
