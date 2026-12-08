use std::sync::atomic::AtomicBool;
static CANCEL: AtomicBool = AtomicBool::new(false);
use base64::{Engine, engine::general_purpose::STANDARD};
use mrc_artifact::{
    index::{self, Preview, PreviewOptions},
    path::{PathValue, RelativePath},
    protocol,
    storage::{Store, read_bounded},
};
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, Read},
    os::unix::{ffi::OsStrExt, fs::symlink},
};
use tempfile::tempdir;

fn path(s: &str) -> PathValue {
    PathValue::Text(s.into())
}
fn relative(s: &str) -> RelativePath {
    RelativePath::from_bytes(s.as_bytes().to_vec()).unwrap()
}

#[test]
fn allocation_nested_index_bounded_retrieve_and_refresh() {
    let temp = tempdir().unwrap();
    let store = Store::open(&temp.path().join("store"), true).unwrap();
    let a = store.allocate(&CANCEL).unwrap();
    let b = store.allocate(&CANCEL).unwrap();
    assert_ne!(a.artifact_id, b.artifact_id);
    assert!(a.directory.is_absolute() && a.directory.is_dir());
    assert_eq!(fs::read_dir(&a.directory).unwrap().count(), 0);
    fs::create_dir_all(a.directory.join("a/b/empty")).unwrap();
    fs::write(a.directory.join("a/b/file"), b"abcdef").unwrap();
    let artifact = store.artifact(&a.artifact_id).unwrap();
    let first = index::generate(&artifact, None, &CANCEL).unwrap();
    assert!(first.index.complete);
    assert_eq!(first.index.entries.len(), 4);
    assert!(first.index.entries.iter().all(|e| e.preview.is_none()));
    let read = artifact.read(&relative("a/b/file"), 2, 2, &CANCEL).unwrap();
    assert_eq!(read.bytes, b"cd");
    assert!(read.truncated);
    assert_eq!(read.eof, Some(false));
    assert_eq!(
        artifact.read(&relative("a/b/file"), 4, 2, &CANCEL).unwrap().eof,
        Some(true)
    );
    assert!(
        artifact
            .read(&relative("a/b/file"), 100, 2, &CANCEL)
            .unwrap()
            .bytes
            .is_empty()
    );
    fs::write(a.directory.join("a/b/file"), b"late writer").unwrap();
    fs::write(a.directory.join("new"), b"added").unwrap();
    let fresh = index::generate(&artifact, None, &CANCEL).unwrap();
    assert_eq!(fresh.index.entries.len(), 5);
    assert_eq!(
        fresh
            .index
            .entries
            .iter()
            .find(|e| e.path == path("a/b/file"))
            .unwrap()
            .size_bytes,
        11
    );
    assert_eq!(
        artifact.read(&relative("a/b/file"), 0, 100, &CANCEL).unwrap().bytes,
        b"late writer"
    );
    let saved: Value = serde_json::from_slice(
        &fs::read(a.directory.parent().unwrap().join("index.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(saved["entries"].as_array().unwrap().len(), 5);
}

#[test]
fn bounded_unicode_preview_exclusion_and_nontext_metadata() {
    let temp = tempdir().unwrap();
    let store = Store::open(temp.path(), false).unwrap();
    let a = store.allocate(&CANCEL).unwrap();
    fs::create_dir(a.directory.join("private")).unwrap();
    fs::write(a.directory.join("text"), "é".repeat(101)).unwrap();
    fs::write(a.directory.join("boundary"), "é".repeat(100)).unwrap();
    fs::write(a.directory.join("private/secret"), "still stored").unwrap();
    fs::write(a.directory.join("private-not-prefix"), "visible").unwrap();
    fs::write(a.directory.join("binary"), [0xff, 0, 1]).unwrap();
    let artifact = store.artifact(&a.artifact_id).unwrap();
    let indexed = index::generate(
        &artifact,
        Some(PreviewOptions {
            exclude_paths: vec![relative("private")],
        }),
     &CANCEL)
    .unwrap();
    assert!(indexed.index.complete);
    let entry = |p: &str| {
        indexed
            .index
            .entries
            .iter()
            .find(|e| e.path == path(p))
            .unwrap()
    };
    match entry("text").preview.as_ref().unwrap() {
        Preview::TextPrefix { text, truncated } => {
            assert_eq!(text.chars().count(), 100);
            assert!(*truncated);
        }
        p => panic!("unexpected {p:?}"),
    }
    assert!(matches!(
        entry("boundary").preview,
        Some(Preview::TextPrefix {
            truncated: false,
            ..
        })
    ));
    assert!(matches!(
        entry("private/secret").preview,
        Some(Preview::Excluded)
    ));
    assert!(matches!(
        entry("private-not-prefix").preview,
        Some(Preview::TextPrefix { .. })
    ));
    assert!(matches!(
        entry("binary").preview,
        Some(Preview::NontextPrefix)
    ));
    assert_eq!(entry("binary").size_bytes, 3);
    assert_eq!(
        artifact
            .read(&relative("private/secret"), 0, 100, &CANCEL)
            .unwrap()
            .bytes,
        b"still stored"
    );
    assert_eq!(
        artifact.read(&relative("binary"), 0, 100, &CANCEL).unwrap().bytes,
        [0xff, 0, 1]
    );
    assert!(matches!(
        index::mechanical_preview(&[b'a', 0xc3], true),
        Preview::TextPrefix {
            truncated: true,
            ..
        }
    ));
    assert!(matches!(
        index::mechanical_preview(&[b'a', 0xc3], false),
        Preview::NontextPrefix
    ));
}

#[test]
fn symlinks_remain_in_place_with_exact_targets_and_no_dereferencing() {
    let temp = tempdir().unwrap();
    let outside = temp.path().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("secret"), b"must not read").unwrap();
    let store = Store::open(&temp.path().join("store"), true).unwrap();
    let a = store.allocate(&CANCEL).unwrap();
    fs::create_dir(a.directory.join("nested")).unwrap();
    symlink(&outside, a.directory.join("dir-link")).unwrap();
    symlink("../../outside/secret", a.directory.join("nested/file-link")).unwrap();
    let raw_target = std::ffi::OsStr::from_bytes(b"../nonutf8-\xff");
    symlink(raw_target, a.directory.join("raw-link")).unwrap();
    let artifact = store.artifact(&a.artifact_id).unwrap();
    assert!(artifact.read(&relative("dir-link/secret"), 0, 100, &CANCEL).is_err());
    assert!(artifact.read(&relative("nested/file-link"), 0, 100, &CANCEL).is_err());
    let indexed = index::generate(
        &artifact,
        Some(PreviewOptions {
            exclude_paths: vec![],
        }),
     &CANCEL)
    .unwrap();
    assert!(indexed.index.complete);
    assert_eq!(indexed.index.entries.len(), 4); // directory and three links
    assert_eq!(indexed.index.entries.iter().filter(|e| matches!(e.kind, mrc_artifact::storage::NodeKind::Symlink)).count(), 3);
    assert_eq!(indexed.symlinks.links.len(), 3);
    for link in &indexed.symlinks.links {
        assert!(!link.removal_confirmed);
    }
    assert_eq!(
        indexed
            .symlinks
            .links
            .iter()
            .find(|l| l.path == path("nested/file-link"))
            .unwrap()
            .target,
        path("../../outside/secret")
    );
    assert_eq!(
        indexed
            .symlinks
            .links
            .iter()
            .find(|l| l.path == path("raw-link"))
            .unwrap()
            .target
            .bytes()
            .unwrap(),
        b"../nonutf8-\xff"
    );
    assert!(fs::symlink_metadata(a.directory.join("dir-link")).unwrap().file_type().is_symlink());
    assert!(artifact.read(&relative("nested/file-link"), 0, 100, &CANCEL).is_err());
    assert_eq!(fs::read(outside.join("secret")).unwrap(), b"must not read");
    let refreshed = index::generate(&artifact, None, &CANCEL).unwrap();
    assert_eq!(refreshed.symlinks.links.len(), 3);
    fs::remove_file(a.directory.join("raw-link")).unwrap();
    symlink("new-target", a.directory.join("raw-link")).unwrap();
    let refreshed = index::generate(&artifact, None, &CANCEL).unwrap();
    assert_eq!(refreshed.symlinks.links.len(), 3);
    assert_eq!(
        refreshed
            .symlinks
            .links
            .iter()
            .find(|l| l.path == path("raw-link"))
            .unwrap()
            .target,
        path("new-target")
    );
}

#[test]
fn nonutf8_content_paths_round_trip() {
    let temp = tempdir().unwrap();
    let store = Store::open(temp.path(), false).unwrap();
    let a = store.allocate(&CANCEL).unwrap();
    fs::write(
        a.directory.join(std::ffi::OsStr::from_bytes(b"name-\xff")),
        b"bytes",
    )
    .unwrap();
    let artifact = store.artifact(&a.artifact_id).unwrap();
    let indexed = index::generate(&artifact, None, &CANCEL).unwrap();
    let path = &indexed.index.entries[0].path;
    assert_eq!(path.bytes().unwrap(), b"name-\xff");
    assert_eq!(artifact.read(&RelativePath::from_bytes(path.bytes().unwrap()).unwrap(), 0, 100, &CANCEL).unwrap().bytes, b"bytes");
}

#[test]
fn invalid_requests_paths_ids_and_metadata_failure_do_not_follow_or_detach() {
    let temp = tempdir().unwrap();
    let root = temp.path().join("not-created");
    let base = json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"allocate","input":{},"config":{"store_root":root}});
    for change in [
        json!({"version":2}),
        json!({"junk":1}),
        json!({"operation":"unknown"}),
        json!({"config":{"store_root":"relative"}}),
    ] {
        let mut input = base.clone();
        for (k, v) in change.as_object().unwrap() {
            input[k] = v.clone();
        }
        let result = protocol::handle(&serde_json::to_vec(&input).unwrap());
        assert_eq!(result.status, protocol::Status::Failed, "{input}");
        assert!(!root.exists());
    }
    let store = Store::open(temp.path(), false).unwrap();
    let a = store.allocate(&CANCEL).unwrap();
    let artifact = store.artifact(&a.artifact_id).unwrap();
    for p in [
        "",
        "/etc/passwd",
        "../outside",
        "a/../b",
        "a//b",
        "./a",
        "a/",
        "nul\0",
    ] {
        let request = json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"retrieve","input":{"artifact_id":a.artifact_id,"relative_path":p,"offset":0,"max_bytes":100},"config":{"store_root":temp.path()}});
        assert!(protocol::Invocation::parse(&serde_json::to_vec(&request).unwrap()).is_err(), "{p:?}");
    }
    for (offset, max_bytes) in [(0, 0), (0, 1_048_577), (u64::MAX, 1)] {
        let request = json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"retrieve","input":{"artifact_id":a.artifact_id,"relative_path":"missing","offset":offset,"max_bytes":max_bytes},"config":{"store_root":temp.path()}});
        assert!(protocol::Invocation::parse(&serde_json::to_vec(&request).unwrap()).is_err());
    }
    assert!(artifact.read(&relative("missing"), 0, 100, &CANCEL).is_err());
    symlink("original-target", a.directory.join("link")).unwrap();
    let external_metadata = temp.path().join("external-metadata");
    fs::write(&external_metadata, b"do not overwrite").unwrap();
    symlink(
        &external_metadata,
        a.directory.parent().unwrap().join("symlinks.json"),
    )
    .unwrap();
    assert!(index::generate(&artifact, None, &CANCEL).is_err());
    assert_eq!(
        fs::read_link(a.directory.join("link")).unwrap().as_os_str(),
        "original-target"
    );
    assert_eq!(fs::read(external_metadata).unwrap(), b"do not overwrite");
    let request = json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"index","input":{"artifact_id":a.artifact_id},"config":{"store_root":temp.path(),"preview":{"exclude_paths":["../bad"]}}});
    assert!(protocol::Invocation::parse(&serde_json::to_vec(&request).unwrap()).is_err());
}

#[test]
fn traversal_depth_limit_is_reported_as_partial_not_complete() {
    let temp = tempdir().unwrap();
    let store = Store::open(temp.path(), false).unwrap();
    let a = store.allocate(&CANCEL).unwrap();
    let mut dir = a.directory.clone();
    for _ in 0..258 {
        dir.push("d");
        fs::create_dir(&dir).unwrap();
    }
    fs::write(dir.join("too-deep"), b"retained").unwrap();
    let artifact = store.artifact(&a.artifact_id).unwrap();
    let result = index::generate(&artifact, None, &CANCEL).unwrap();
    assert!(!result.index.complete);
    assert!(
        result
            .index
            .issues
            .iter()
            .any(|i| i.message.contains("depth limit"))
    );
    assert_eq!(fs::read(dir.join("too-deep")).unwrap(), b"retained");
}

#[test]
fn failed_read_preserves_partial_bytes_and_unknown_eof() {
    struct FailAfterData {
        sent: bool,
    }
    impl Read for FailAfterData {
        fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
            if self.sent {
                return Err(io::Error::other("injected failure"));
            }
            self.sent = true;
            b[..3].copy_from_slice(b"abc");
            Ok(3)
        }
    }
    let result = read_bounded(&mut FailAfterData { sent: false }, 0, 10, &CANCEL);
    assert_eq!(STANDARD.decode(result.base64()).unwrap(), b"abc");
    assert_eq!(result.eof, None);
    assert_eq!(result.error.as_deref(), Some("injected failure"));
    assert!(!result.truncated);
}

#[test]
fn persisted_metadata_is_a_new_validation_boundary() {
    let temp = tempdir().unwrap();
    let store = Store::open(temp.path(), false).unwrap();
    let allocation = store.allocate(&CANCEL).unwrap();
    let artifact = store.artifact(&allocation.artifact_id).unwrap();
    symlink("retained-target", allocation.directory.join("link")).unwrap();
    let metadata = json!({"version":1,"links":[{"path":"../escape",
        "target":"retained-target","removal_confirmed":false}]});
    fs::write(allocation.directory.parent().unwrap().join("symlinks.json"),
        serde_json::to_vec(&metadata).unwrap()).unwrap();
    assert!(index::generate(&artifact, None, &CANCEL).is_err());
    assert_eq!(fs::read_link(allocation.directory.join("link")).unwrap(),
        std::path::Path::new("retained-target"));
}

#[test]
fn cancellation_preserves_previous_index_and_partial_read_bytes() {
    let temp = tempdir().unwrap();
    let store = Store::open(temp.path(), false).unwrap();
    let allocation = store.allocate(&CANCEL).unwrap();
    let artifact = store.artifact(&allocation.artifact_id).unwrap();
    artifact.save_index(&json!({"retained":"previous"}), &CANCEL).unwrap();
    let cancel = AtomicBool::new(true);
    let error = index::generate(&artifact, None, &cancel).unwrap_err();
    let response = protocol::Outcome::error(error);
    assert_eq!(response.status, protocol::Status::Cancelled);
    assert!(response.settlement.is_none());
    assert_eq!(response.result.unwrap()["index_published"], false);
    let saved: Value = serde_json::from_slice(&fs::read(allocation.directory.parent().unwrap()
        .join("index.json")).unwrap()).unwrap();
    assert_eq!(saved, json!({"retained":"previous"}));
    assert!(store.allocate(&cancel).is_err());
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);

    struct CancelAfterData<'a>(&'a AtomicBool);
    impl Read for CancelAfterData<'_> {
        fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
            bytes[..3].copy_from_slice(b"abc");
            self.0.store(true, std::sync::atomic::Ordering::Relaxed);
            Ok(3)
        }
    }
    cancel.store(false, std::sync::atomic::Ordering::Relaxed);
    let result = read_bounded(&mut CancelAfterData(&cancel), 4, 10, &cancel);
    assert_eq!(result.bytes, b"abc");
    assert_eq!(result.offset, 4);
    assert_eq!(result.eof, None);
    assert!(result.cancelled);
}

#[test]
fn failed_metadata_rename_reports_effects_and_removes_only_owned_temp() {
    let temp = tempdir().unwrap();
    let store = Store::open(temp.path(), false).unwrap();
    let allocation = store.allocate(&CANCEL).unwrap();
    let artifact = store.artifact(&allocation.artifact_id).unwrap();
    let metadata = allocation.directory.parent().unwrap();
    fs::create_dir(metadata.join("index.json")).unwrap();
    fs::write(metadata.join("index.json/retained"), b"unrelated").unwrap();
    let error = artifact.save_index(&json!({"new":"observation"}), &CANCEL).unwrap_err();
    assert!(!error.uncertain);
    let effects = error.effects.unwrap();
    assert_eq!(effects["metadata_published"], false);
    assert_eq!(effects["temporary_removed"], true);
    assert_eq!(fs::read(metadata.join("index.json/retained")).unwrap(), b"unrelated");
    assert!(!fs::read_dir(metadata).unwrap().any(|e|
        e.unwrap().file_name().as_bytes().starts_with(b".tmp-")));
}

#[test]
fn retained_detach_evidence_is_not_deleted_or_materialized_by_refresh() {
    let temp = tempdir().unwrap();
    let store = Store::open(temp.path(), false).unwrap();
    let allocation = store.allocate(&CANCEL).unwrap();
    let artifact = store.artifact(&allocation.artifact_id).unwrap();
    let metadata = allocation.directory.parent().unwrap().join("symlinks.json");
    let detached = json!({"path":"old-link","target":"../outside","removal_confirmed":true});
    fs::write(&metadata, serde_json::to_vec(&json!({"version":1,"links":[detached]})).unwrap()).unwrap();
    symlink("target", allocation.directory.join("active-link")).unwrap();
    let result = index::generate(&artifact, None, &CANCEL).unwrap();
    assert!(result.index.complete);
    let saved: Value = serde_json::from_slice(&fs::read(&metadata).unwrap()).unwrap();
    assert!(saved["links"].as_array().unwrap().contains(&detached));
    assert!(!allocation.directory.join("old-link").exists());
    assert_eq!(fs::read_link(allocation.directory.join("active-link")).unwrap(), std::path::Path::new("target"));
    assert!(saved["links"].as_array().unwrap().contains(&json!({
        "path":"active-link","target":"target","removal_confirmed":false})));
}

#[test]
fn stored_path_encodings_share_identity_and_preserve_unrelated_history() {
    let temp = tempdir().unwrap();
    let store = Store::open(temp.path(), false).unwrap();
    let a = store.allocate(&CANCEL).unwrap();
    let metadata = a.directory.parent().unwrap().join("symlinks.json");
    fs::write(&metadata, serde_json::to_vec(&json!({"version":1,"links":[
        {"path":{"base64":STANDARD.encode(b"link")},"target":"old","removal_confirmed":true},
        {"path":"historical","target":"retained","removal_confirmed":true}
    ]})).unwrap()).unwrap();
    symlink("new", a.directory.join("link")).unwrap();
    let artifact = store.artifact(&a.artifact_id).unwrap();
    let result = index::generate(&artifact, None, &CANCEL).unwrap();
    assert_eq!(result.symlinks.links.len(), 2);
    assert_eq!(result.symlinks.links[0].path, path("link"));
    assert_eq!(result.symlinks.links[0].target, path("new"));
    assert!(!result.symlinks.links[0].removal_confirmed);
    assert_eq!(result.symlinks.links[1].target, path("retained"));
    assert!(result.symlinks.links[1].removal_confirmed);
    let saved: Value = serde_json::from_slice(&fs::read(metadata).unwrap()).unwrap();
    assert_eq!(saved["links"][0]["path"], "link");
}

#[test]
fn duplicate_decoded_stored_paths_fail_without_publication_or_content_changes() {
    let temp = tempdir().unwrap();
    let store = Store::open(temp.path(), false).unwrap();
    let a = store.allocate(&CANCEL).unwrap();
    let metadata = a.directory.parent().unwrap().join("symlinks.json");
    symlink("current", a.directory.join("link")).unwrap();
    for bytes in [b"link".as_slice(), b"raw-\xff".as_slice()] {
        let value = PathValue::from_bytes(bytes);
        let original = serde_json::to_vec(&json!({"version":1,"links":[
            {"path":value,"target":"old","removal_confirmed":true},
            {"path":{"base64":STANDARD.encode(bytes)},"target":"conflict","removal_confirmed":false}
        ]})).unwrap();
        fs::write(&metadata, &original).unwrap();
        let artifact = store.artifact(&a.artifact_id).unwrap();
        assert_eq!(index::generate(&artifact, None, &CANCEL).unwrap_err().code, "metadata_invalid");
        assert_eq!(fs::read(&metadata).unwrap(), original);
        assert!(!a.directory.parent().unwrap().join("index.json").exists());
        assert_eq!(fs::read_link(a.directory.join("link")).unwrap().as_os_str(), "current");
    }
}
