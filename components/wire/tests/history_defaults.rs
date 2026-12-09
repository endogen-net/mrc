use mrc_wire_context::context::HistoryPolicy;
use serde_json::json;

#[test]
fn history_defaults_keep_sixteen_recent_and_sixty_four_notes() {
    let expected = json!({"mode":"windowed","recent":16,"notes":64});
    assert_eq!(serde_json::to_value(HistoryPolicy::default()).unwrap(), expected);
    let omitted: HistoryPolicy = serde_json::from_value(json!({"mode":"windowed"})).unwrap();
    assert_eq!(serde_json::to_value(omitted).unwrap(), expected);
}

#[test]
fn explicit_history_windows_remain_authoritative() {
    let explicit = json!({"mode":"windowed","recent":16,"notes":128});
    let policy: HistoryPolicy = serde_json::from_value(explicit.clone()).unwrap();
    assert_eq!(serde_json::to_value(policy).unwrap(), explicit);
}
