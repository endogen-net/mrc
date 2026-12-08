use mrc_emergency::{Entry, Journal, Phase, Record, state_home};
use serde_json::json;
use std::{fs, os::unix::fs::{PermissionsExt, symlink}, path::Path};

fn files(state: &Path) -> Vec<std::path::PathBuf> {
    fs::read_dir(state.join("mrc/emergency")).unwrap().map(|p| p.unwrap().path()).collect()
}

#[test]
fn location_is_xdg_or_home_and_never_relative() {
    assert_eq!(state_home(Some("/state".into()), Some("/home/u".into())).unwrap(), Path::new("/state"));
    assert_eq!(state_home(Some("".into()), Some("/home/u".into())).unwrap(), Path::new("/home/u/.local/state"));
    assert!(state_home(Some("relative".into()), Some("/home/u".into())).is_err());
    assert!(state_home(None, Some("relative".into())).is_err());
    assert!(state_home(None, None).is_err());
}

#[test]
fn healthy_entry_creates_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("absent");
    let _journal = Journal::at_state_home(Entry::MrcCli, "test", state.clone());
    assert!(!state.exists());
}

#[test]
fn records_are_private_complete_json_lines_with_stable_instance() {
    let dir = tempfile::tempdir().unwrap();
    let mut journal = Journal::at_state_home(Entry::MrcCli, "test", dir.path().into());
    for code in ["configuration_failed", "preparation_failed"] {
        journal.record(Phase::Preparation, code, Some("known-trace"),
            json!({"native_error":"line one\nline two", "os_error":2}).as_object().unwrap().clone()).unwrap();
    }
    let paths = files(dir.path());
    assert_eq!(paths.len(), 1);
    assert!(paths[0].file_name().unwrap().to_str().unwrap().starts_with("mrc-cli-"));
    for path in [dir.path().join("mrc"), dir.path().join("mrc/emergency")] {
        assert_eq!(fs::metadata(path).unwrap().permissions().mode() & 0o777, 0o700);
    }
    assert_eq!(fs::metadata(&paths[0]).unwrap().permissions().mode() & 0o777, 0o600);
    let bytes = fs::read_to_string(&paths[0]).unwrap();
    assert!(bytes.ends_with('\n'));
    let records: Vec<Record> = bytes.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert_eq!(records.len(), 2);
    assert_eq!(records[0].protocol, "mrc-emergency");
    assert_eq!(records[0].version, 1);
    assert_eq!(records[0].instance_id, records[1].instance_id);
    assert_ne!(records[0].record_id, records[1].record_id);
    assert_eq!(records[0].pid, std::process::id());
    assert_eq!(records[0].trace_id.as_deref(), Some("known-trace"));
    assert_eq!(records[0].facts["native_error"], "line one\nline two");
}

#[test]
fn independent_writers_use_independent_files() {
    let dir = tempfile::tempdir().unwrap();
    std::thread::scope(|scope| {
        for _ in 0..8 {
            let state = dir.path();
            scope.spawn(move || {
                let mut journal = Journal::at_state_home(Entry::Mrcd, "test", state.into());
                journal.record(Phase::ErrorVerification, "error_ping_failed", None, Default::default()).unwrap();
            });
        }
    });
    assert_eq!(files(dir.path()).len(), 8);
}

#[test]
fn supports_symlinked_mrc_root_with_private_destination() {
    let state = tempfile::tempdir().unwrap();
    let relocated = tempfile::tempdir().unwrap();
    symlink(relocated.path(), state.path().join("mrc")).unwrap();
    let mut journal = Journal::at_state_home(Entry::MrcCli, "test", state.path().into());
    journal.record(Phase::Startup, "startup_failed", None, Default::default()).unwrap();
    let paths = files(state.path());
    assert_eq!(paths.len(), 1);
    let record: Record = serde_json::from_slice(&fs::read(&paths[0]).unwrap()).unwrap();
    assert_eq!(record.code, "startup_failed");
    assert!(state.path().join("mrc").symlink_metadata().unwrap().file_type().is_symlink());
    assert_eq!(fs::read_dir(relocated.path().join("emergency")).unwrap().count(), 1);
    assert_eq!(fs::metadata(&paths[0]).unwrap().permissions().mode() & 0o777, 0o600);
}

#[test]
fn rejects_public_symlink_destination_without_permission_repair() {
    let state = tempfile::tempdir().unwrap();
    let relocated = tempfile::tempdir().unwrap();
    fs::set_permissions(relocated.path(), fs::Permissions::from_mode(0o755)).unwrap();
    symlink(relocated.path(), state.path().join("mrc")).unwrap();
    let mut journal = Journal::at_state_home(Entry::MrcCli, "test", state.path().into());
    assert!(journal.record(Phase::Startup, "startup_failed", None, Default::default()).is_err());
    assert_eq!(fs::metadata(relocated.path()).unwrap().permissions().mode() & 0o777, 0o755);
    assert_eq!(fs::read_dir(relocated.path()).unwrap().count(), 0);
}

#[test]
fn rejects_symlinked_emergency_directory_without_writing_through_it() {
    let state = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    fs::create_dir(state.path().join("mrc")).unwrap();
    fs::set_permissions(state.path().join("mrc"), fs::Permissions::from_mode(0o700)).unwrap();
    symlink(elsewhere.path(), state.path().join("mrc/emergency")).unwrap();
    let mut journal = Journal::at_state_home(Entry::MrcCli, "test", state.path().into());
    assert!(journal.record(Phase::Startup, "startup_failed", None, Default::default()).is_err());
    assert_eq!(fs::read_dir(elsewhere.path()).unwrap().count(), 0);
}

#[test]
fn rejects_public_directories_without_permission_repair() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("mrc")).unwrap();
    fs::set_permissions(dir.path().join("mrc"), fs::Permissions::from_mode(0o755)).unwrap();
    let mut journal = Journal::at_state_home(Entry::Mrcd, "test", dir.path().into());
    assert!(journal.record(Phase::Startup, "startup_failed", None, Default::default()).is_err());
    assert_eq!(fs::metadata(dir.path().join("mrc")).unwrap().permissions().mode() & 0o777, 0o755);
    assert!(!dir.path().join("mrc/emergency").exists());
}

#[test]
fn write_failure_is_explicit_and_not_retried() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("not-a-directory");
    fs::write(&state, b"preserve").unwrap();
    let mut journal = Journal::at_state_home(Entry::MrcCli, "test", state.clone());
    assert!(journal.record(Phase::Startup, "startup_failed", None, Default::default()).is_err());
    assert!(journal.record(Phase::Startup, "startup_failed", None, Default::default())
        .unwrap_err().to_string().contains("previously failed"));
    assert_eq!(fs::read(state).unwrap(), b"preserve");
}

#[test]
fn retention_escalation_preserves_binary_evidence_with_linked_chunks_and_digest() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use sha2::{Digest, Sha256};
    let dir = tempfile::tempdir().unwrap();
    let mut journal = Journal::at_state_home(Entry::Mrcd, "test", dir.path().into());
    let original: Vec<u8> = (0..100_000).map(|i| (i % 256) as u8).collect();
    journal.retention_failure(Some("known-trace"), json!({"retention":"unconfirmed","eof":false,
        "failure":{"native":{"errno":111}},"observed_bytes":150_000}),
        &mut std::io::Cursor::new(&original)).unwrap();
    let text = fs::read_to_string(&files(dir.path())[0]).unwrap();
    let records: Vec<Record> = text.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert_eq!(records[0].code, "error_path_failed");
    assert_eq!(records[0].facts["failure"]["native"]["errno"],111);
    assert_eq!(records[0].facts["eof"],false);
    let group = &records[0].facts["evidence_id"];
    let mut recovered = Vec::new();
    for record in &records[1..records.len()-1] {
        assert_eq!(record.code,"error_evidence_chunk");
        assert_eq!(&record.facts["evidence_id"],group);
        assert_eq!(record.facts["offset"],recovered.len() as u64);
        recovered.extend(STANDARD.decode(record.facts["data_base64"].as_str().unwrap()).unwrap());
    }
    assert_eq!(recovered,original);
    let end = records.last().unwrap();
    assert_eq!(end.code,"error_evidence_end");
    assert_eq!(end.facts["bytes"],original.len() as u64);
    assert_eq!(end.facts["sha256"],format!("{:x}",Sha256::digest(&original)));
    // Complete available transfer is deliberately separate from the source's missing EOF.
    assert_eq!(end.facts["complete"],true);
}

#[test]
fn failed_evidence_reader_records_incomplete_transfer_without_discarding_first_error() {
    struct Broken;
    impl std::io::Read for Broken {
        fn read(&mut self,_:&mut [u8])->std::io::Result<usize>{Err(std::io::Error::from_raw_os_error(5))}
    }
    let dir = tempfile::tempdir().unwrap();
    let mut journal = Journal::at_state_home(Entry::Mrcd, "test", dir.path().into());
    assert!(journal.retention_failure(None,json!({"failure":{"phase":"archive_exchange"}}),&mut Broken).is_err());
    let text = fs::read_to_string(&files(dir.path())[0]).unwrap();
    let records: Vec<Record> = text.lines().map(|line|serde_json::from_str(line).unwrap()).collect();
    assert_eq!(records.len(),2);
    assert_eq!(records[0].facts["failure"]["phase"],"archive_exchange");
    assert_eq!(records[1].facts["complete"],false);
    assert_eq!(records[1].facts["bytes"],0);
}

#[test]
fn explicit_boundaries_are_lazy_irreversible_and_record_only_once() {
    use mrc_emergency::Boundary;
    for entry in [Entry::MrcRuntimeGate,Entry::MrcBroker,Entry::MrcError,Entry::MrcWizard,Entry::MrcMonitor] {
        let dir=tempfile::tempdir().unwrap();
        let mut healthy=Boundary::new(Journal::at_state_home(entry,"test",dir.path().into()));
        healthy.finish();healthy.operating();healthy.failure("late_failure",Default::default());
        assert!(!dir.path().join("mrc").exists());
        let mut failed=Boundary::new(Journal::at_state_home(entry,"test",dir.path().into()));
        failed.failure("startup_failed",json!({"native":{"errno":28}}).as_object().unwrap().clone());
        failed.failure("duplicate",Default::default());
        let paths=files(dir.path());assert_eq!(paths.len(),1);
        let bytes=fs::read_to_string(&paths[0]).unwrap();assert_eq!(bytes.lines().count(),1);
        let record:Record=serde_json::from_str(bytes.trim()).unwrap();
        assert_eq!(serde_json::to_value(record.component).unwrap(),serde_json::to_value(entry).unwrap());
        assert_eq!(record.facts["native"]["errno"],28);
        assert_eq!(serde_json::to_value(record.phase).unwrap(),"startup");
    }
}

#[test]
fn wizard_owned_operation_is_not_labelled_startup() {
    let dir=tempfile::tempdir().unwrap();
    let mut boundary=mrc_emergency::Boundary::new(Journal::at_state_home(Entry::MrcWizard,"test",dir.path().into()));
    boundary.operating();boundary.failure("wizard_failed",Default::default());
    let record:Record=serde_json::from_str(fs::read_to_string(&files(dir.path())[0]).unwrap().trim()).unwrap();
    assert_eq!(serde_json::to_value(record.phase).unwrap(),"operation");
}
