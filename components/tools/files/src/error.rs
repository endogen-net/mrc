use protocol::{message::ErrorCode, interfaces::tool_files::MutationResult};
#[derive(Debug)]
pub struct Error {
    pub facts:serde_json::Map<String,serde_json::Value>,
    pub prior:Vec<Error>,
    pub code: ErrorCode,
    pub uncertain: bool,
    pub effects: MutationResult,
}
pub type Result<T> = std::result::Result<T, Error>;
impl Error {
    /// Only expected operation rejections with confirmed absence of applied or
    /// uncertain effects may be delivered as ordinary tool outcomes.
    pub fn operation_message(&self) -> Option<String> {
        if self.uncertain || !self.effects.applied.is_empty()
            || !self.effects.durability_unconfirmed.is_empty() || !self.effects.cleanup_pending.is_empty() {
            return None;
        }
        let message=match self.code {
            ErrorCode::FileNotFound => "The requested target or its parent directory was not found. Check the path before trying again.",
            ErrorCode::FileExists => "The target already exists. Creation did not overwrite it.",
            ErrorCode::FileChanged => "The target changed or its expected hash did not match. Read the current file before editing.",
            ErrorCode::UnsupportedFileType => "The target type is not supported by this operation.",
            ErrorCode::InvalidText => "The target is not valid UTF-8 text.",
            ErrorCode::InvalidPatch => "The patch is invalid or does not match the current files. No changes were applied.",
            ErrorCode::EditNotFound => "The text to replace was not found. Read the current file and correct the edit.",
            ErrorCode::EditAmbiguous => "The text to replace matches more than once. Supply a unique match.",
            ErrorCode::Limit | ErrorCode::OutputLimit => "The operation exceeded its file or output bound. Request a smaller range or narrower search.",
            _ => return None,
        };
        if self.code==ErrorCode::InvalidPatch {
            if let Some(reason)=self.facts.get("patch_reason").and_then(serde_json::Value::as_str) {
                // Only owner-authored reasons and location metadata, never patch/source bodies.
                let mut location=String::new();
                if let Some(path)=self.facts.get("path").and_then(serde_json::Value::as_str) {
                    let shown:String=path.chars().take(256).collect();
                    location.push_str(&format!(" in {shown:?}{}",if shown.len()<path.len(){"…"}else{""}));
                }
                if let Some(hunk)=self.facts.get("hunk").and_then(serde_json::Value::as_u64) {location.push_str(&format!(", hunk {hunk}"));}
                if let Some(line)=self.facts.get("patch_line").and_then(serde_json::Value::as_u64) {location.push_str(&format!(", patch line {line}"));}
                return Some(format!("{reason}{location}. No changes were applied."));
            }
        }
        Some(message.to_owned())
    }

    pub fn new(code: ErrorCode) -> Self { Self { facts:Default::default(),prior:Vec::new(),code, uncertain: false, effects: MutationResult::default() } }
}
impl Error {
 pub fn at(mut self,path:&std::path::Path,phase:&str)->Self {self.facts.insert("path".into(),serde_json::json!(path));self.facts.insert("phase".into(),phase.into());self}
 pub fn native(mut self,error:std::io::Error)->Self {self.facts.extend(mrc_reporting::io_facts(&error));self}
 pub fn evidence(&self)->serde_json::Map<String,serde_json::Value>{let mut facts=self.facts.clone();facts.insert("effects".into(),serde_json::to_value(&self.effects).expect("owned effects"));facts}
}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::new(match e.kind() {
            std::io::ErrorKind::NotFound => ErrorCode::FileNotFound,
            std::io::ErrorKind::AlreadyExists => ErrorCode::FileExists,
            _ => ErrorCode::FilesystemIoFailed,
        }).native(e)
    }
}
pub fn check(stop: &dyn Fn() -> bool) -> Result<()> {
    if stop() { Err(Error::new(ErrorCode::Cancelled)) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn patch_message_bounds_and_escapes_path_but_keeps_full_location_evidence() {
        let mut error=Error::new(ErrorCode::InvalidPatch);
        let path="\n\"é".repeat(1000);
        error.facts.insert("patch_reason".into(),"Exact hunk matches multiple locations".into());
        error.facts.insert("path".into(),path.clone().into());
        error.facts.insert("hunk".into(),2.into());error.facts.insert("patch_line".into(),14.into());
        let message=error.operation_message().unwrap();
        assert!(message.len()<4096);assert!(!message.contains('\n'));
        assert!(message.contains("hunk 2, patch line 14"));assert!(message.contains('…'));
        assert_eq!(error.facts["path"],path);
    }
    #[test]
    fn expected_rejections_are_model_visible_but_runtime_failures_are_not() {
        for code in [ErrorCode::FileNotFound, ErrorCode::FileExists, ErrorCode::FileChanged,
            ErrorCode::UnsupportedFileType, ErrorCode::InvalidText, ErrorCode::InvalidPatch,
            ErrorCode::EditNotFound, ErrorCode::EditAmbiguous, ErrorCode::Limit, ErrorCode::OutputLimit] {
            assert!(Error::new(code).operation_message().is_some(), "{code:?}");
        }
        for code in [ErrorCode::Cancelled, ErrorCode::FilesystemIoFailed, ErrorCode::InvalidRequest,
            ErrorCode::CleanupFailed, ErrorCode::FilesystemDurabilityUncertain] {
            assert!(Error::new(code).operation_message().is_none(), "{code:?}");
        }
    }
    #[test]
    fn partial_or_uncertain_effects_never_become_recoverable_rejections() {
        let mut e=Error::new(ErrorCode::FileChanged);
        e.uncertain=true;assert!(e.operation_message().is_none());e.uncertain=false;
        e.effects.applied.push(protocol::interfaces::tool_files::Effect {
            path:"changed".into(),operation:protocol::interfaces::tool_files::EffectKind::Replaced,
            previous_sha256:None,sha256:None,bytes:None,
        });
        assert!(e.operation_message().is_none());e.effects.applied.clear();
        e.effects.durability_unconfirmed.push("changed".into());assert!(e.operation_message().is_none());
        e.effects.durability_unconfirmed.clear();e.effects.cleanup_pending.push("staged".into());
        assert!(e.operation_message().is_none());
    }
}
