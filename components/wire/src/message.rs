//! Functional outcome classifications shared with mrc-message/2.
//! Report and evidence envelopes are defined only in report.
use serde::{Deserialize, Serialize};
pub use crate::error_code::ErrorCode;


pub const MAX_REQUEST_ID_BYTES: usize = 256;
pub const MAX_CODE_BYTES: usize = 256;
pub const MAX_MESSAGE_BYTES: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ErrorOutcome { Rejected, Failed, Cancelled, Limit, DeliveryFailed }

/// A terminal record and the dependency process exit must describe the same class.
/// Missing or unsupported exits never establish completion or settlement.
pub fn outcome_matches_exit(exit: Option<i32>, outcome: Option<ErrorOutcome>) -> bool {
    use crate::component::{EXIT_SUCCESS, EXIT_PRODUCTION_FAILURE, EXIT_INPUT_REJECTION, EXIT_DELIVERY_FAILURE};
    matches!((exit, outcome),
        (Some(EXIT_SUCCESS), None) |
        (Some(EXIT_PRODUCTION_FAILURE), Some(ErrorOutcome::Failed | ErrorOutcome::Cancelled | ErrorOutcome::Limit)) |
        (Some(EXIT_INPUT_REJECTION), Some(ErrorOutcome::Rejected)) |
        (Some(EXIT_DELIVERY_FAILURE), Some(ErrorOutcome::DeliveryFailed)))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Settlement { Uncertain }

