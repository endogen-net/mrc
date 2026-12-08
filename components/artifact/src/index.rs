//! Observed recursive indexes and mechanical previews. No domain interpretation.
use crate::{
    error::{Result, check_cancel},
    path::{PathValue, RelativePath},
    storage::{Artifact, Issue, NodeKind, SymlinkIndex},
};
use serde::{Deserialize, Serialize};
use std::sync::atomic::AtomicBool;
use serde_json::json;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviewOptions {
    /// Input-normalized exact relative paths; omission defaults belong to contracts.
    pub exclude_paths: Vec<RelativePath>,
}
impl PreviewOptions {
    fn excludes(&self, path: &RelativePath) -> bool {
        let bytes = path.as_bytes();
        self.exclude_paths.iter().any(|p| {
            let prefix = p.as_bytes();
            bytes == prefix
                || (bytes.starts_with(prefix) && bytes.get(prefix.len()) == Some(&b'/'))
        })
    }
}
pub use mrc_discovery_protocol::interfaces::artifact::EntryPreview as Preview;
#[derive(Debug, Serialize)]
pub struct Entry {
    pub path: PathValue,
    pub kind: NodeKind,
    pub size_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview: Option<Preview>,
}
#[derive(Debug, Serialize)]
pub struct FileIndex {
    pub version: u32,
    pub complete: bool,
    pub preview_options: Option<PreviewOptions>,
    pub entries: Vec<Entry>,
    pub issues: Vec<Issue>,
}
#[derive(Debug, Serialize)]
pub struct IndexResult {
    pub index: FileIndex,
    pub symlinks: SymlinkIndex,
}

/// Re-indexing is refresh: both operations replace index.json with a new
/// observation. Content and active links stay in place; targets are never followed.
pub fn generate(artifact: &Artifact, options: Option<PreviewOptions>, cancel: &AtomicBool) -> Result<IndexResult> {
    generate_with_budget(artifact, options, cancel, &mut crate::resources::Budget::new())
}
fn generate_with_budget(artifact: &Artifact, options: Option<PreviewOptions>, cancel: &AtomicBool, budget: &mut crate::resources::Budget) -> Result<IndexResult> {
    let mut effects = json!({"index_published":false, "symlink_operations_completed":0,
        "symlink_metadata_published":false, "entries_observed":0});
    let result = (|| -> Result<IndexResult> {
    check_cancel(cancel)?;
    let mut links = artifact.symlinks(cancel)?;
    for link in &links.document().links { budget.charge_record(link)?; }
    let scan = artifact.scan_with_budget(cancel, budget)?;
    let mut entries = Vec::new();
    let mut issues = scan.issues;
    effects["entries_observed"] = json!(scan.nodes.len());
    for node in scan.nodes {
        check_cancel(cancel)?;
        let prior_issues = issues.len();
        if matches!(node.kind, NodeKind::Symlink) {
            match links.observe(&node.path, cancel) {
                Err(e) => {
                    if e.uncertain || e.code == "cancelled" || e.code == "metadata_limit" { return Err(e); }
                    issues.push(Issue {
                        code: e.code,
                        path: Some(PathValue::from_bytes(node.path.as_bytes())),
                        message: format!("symlink observation failed: {e}"),
                    });
                }
                Ok(record) => {
                    budget.charge_record(record)?;
                    effects["symlink_operations_completed"] = json!(effects["symlink_operations_completed"].as_u64().unwrap() + 1);
                }
            }
        }
        let preview = if matches!(node.kind, NodeKind::File) {
            options.as_ref().map(|options| {
                if options.excludes(&node.path) {
                    return Preview::Excluded;
                }
                match artifact.read(&node.path, 0, crate::contracts::PREVIEW_SAMPLE_BYTES, cancel) {
                    Ok(read) if read.error.is_none() => {
                        mechanical_preview(&read.bytes, read.truncated)
                    }
                    Ok(read) => {
                        let message = read.error.expect("guard ruled out successful read");
                        issues.push(Issue {
                            code: "read_failed",
                            path: Some(PathValue::from_bytes(node.path.as_bytes())),
                            message: message.clone(),
                        });
                        Preview::Unreadable { message }
                    }
                    Err(e) => {
                        let message = e.to_string();
                        issues.push(Issue {
                            code: "read_failed",
                            path: Some(PathValue::from_bytes(node.path.as_bytes())),
                            message: message.clone(),
                        });
                        Preview::Unreadable { message }
                    }
                }
            })
        } else {
            None
        };
        let entry = Entry {
            path: PathValue::from_bytes(node.path.as_bytes()),
            kind: node.kind,
            size_bytes: node.size_bytes,
            preview,
        };
        budget.charge_record(&entry)?;
        for issue in &issues[prior_issues..] { budget.charge_record(issue)?; }
        entries.push(entry);
    }
    check_cancel(cancel)?;
    links.save(cancel)?;
    effects["symlink_metadata_published"] = json!(true);
    let index = FileIndex {
        version: 1,
        complete: issues.is_empty(),
        preview_options: options,
        entries,
        issues,
    };
    artifact.save_index(&index, cancel)?;
    // Move a serialized public document across the storage boundary, not private state.
    let symlinks = SymlinkIndex {
        version: 1,
        links: links.document().links.clone(),
    };
    Ok(IndexResult { index, symlinks })
    })();
    result.map_err(|mut e| {
        let detail = e.effects.get_or_insert_with(|| json!({}));
        if detail["metadata_name"] == "index.json" && detail["metadata_published"] == true {
            effects["index_published"] = json!(true);
        }
        if detail["metadata_name"] == "symlinks.json" && detail["metadata_published"] == true {
            effects["symlink_metadata_published"] = json!(true);
        }
        for (key, value) in effects.as_object().unwrap() {
            detail.as_object_mut().unwrap().entry(key.clone()).or_insert_with(|| value.clone());
        }
        e
    })
}

/// Conservative bounded prefix heuristic: UTF-8 with no controls other than
/// tab/newline/CR. An incomplete final code point in a bounded sample is omitted.
pub fn mechanical_preview(bytes: &[u8], more: bool) -> Preview {
    let text = match std::str::from_utf8(bytes) {
        Ok(text) => text,
        Err(e) if more && e.error_len().is_none() => {
            std::str::from_utf8(&bytes[..e.valid_up_to()]).expect("valid_up_to is UTF-8 boundary")
        }
        Err(_) => return Preview::NontextPrefix,
    };
    if text
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\t' | '\n' | '\r'))
    {
        return Preview::NontextPrefix;
    }
    Preview::TextPrefix {
        text: text
            .chars()
            .take(crate::contracts::PREVIEW_CHAR_LIMIT)
            .collect(),
        truncated: more || text.chars().count() > crate::contracts::PREVIEW_CHAR_LIMIT,
    }
}

#[cfg(test)]
mod accumulation_tests {
    use super::*;
    use crate::{resources::Budget, storage::Store};
    #[test]
    fn index_budget_includes_preview_and_preserves_previous_metadata() {
        let temp = tempfile::tempdir().unwrap();
        let cancel = AtomicBool::new(false);
        let store = Store::open(temp.path(), false).unwrap();
        let a = store.allocate(&cancel).unwrap();
        std::fs::write(a.directory.join("file"), "é".repeat(100)).unwrap();
        let artifact = store.artifact(&a.artifact_id).unwrap();
        generate(&artifact, None, &cancel).unwrap();
        let metadata = a.directory.parent().unwrap().join("index.json");
        let previous = std::fs::read(&metadata).unwrap();
        // Scan fits; entry construction, including its preview, does not.
        let error = generate_with_budget(&artifact, Some(PreviewOptions { exclude_paths: vec![] }),
            &cancel, &mut Budget::with_limit(800)).unwrap_err();
        assert_eq!(error.code, "metadata_limit");
        assert_eq!(error.effects.unwrap()["index_published"], false);
        assert_eq!(std::fs::read(metadata).unwrap(), previous);
    }
}
