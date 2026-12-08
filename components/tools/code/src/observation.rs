//! Tool-owned lifecycle payloads, no dependency record relay.
use protocol::output::{Kind, Target};
pub struct Publisher {
    publisher: crate::publication::Publisher,
    instance: String,
}
impl Publisher {
    pub fn instance_id(&self) -> &str {
        &self.instance
    }
    pub fn connect(targets: &[Target], trace: protocol::TraceId) -> Self {
        let instance = mrc_reporting::instance_id().to_owned();
        Self {
            publisher: crate::publication::Publisher::new(
                targets,
                trace,
                "mrc-tool-code",
                &instance,
            ),
            instance,
        }
    }
    pub fn event(&mut self, event: &str) {
        self.publisher
            .emit(Kind::Diagnostic, &serde_json::json!({"event":event}));
    }
}
