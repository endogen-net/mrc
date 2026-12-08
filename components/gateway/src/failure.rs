//! Startup/control errors contain only source-defined safe codes.
#[derive(Debug)]
pub struct Failure {
    pub code: String,
}
