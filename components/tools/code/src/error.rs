//! Entry failure vocabulary, not a child-process implementation.
use protocol::message::ErrorCode;
#[derive(Debug)]
pub struct Error {
    pub code: ErrorCode,
    pub uncertain: bool,
}
impl Error {
    pub fn new(code: ErrorCode) -> Self {
        Self {
            code,
            uncertain: false,
        }
    }
}
pub type Result<T> = std::result::Result<T, Error>;
