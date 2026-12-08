//! Terminal-independent presentation shared by transcript and pager adapters.
//! No protocol, config-file, terminal ownership, or escape-sequence dependencies.
pub mod content;
pub mod format;
pub mod json;
pub mod labelled;
pub mod markdown;
pub mod model;
pub mod style;
pub mod theme;

/// Host-supplied values; this library never reads personal configuration.
#[derive(Clone, Debug, Default)]
pub struct Options {
    pub context: model::Context,
    pub format: format::Format,
    pub theme: theme::Theme,
}
