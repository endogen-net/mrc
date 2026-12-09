use mrc_discovery_protocol::{error_code::ErrorCode,message};
use serde_json::json;
use std::collections::HashSet;

#[test]
fn vocabulary_has_unique_spellings_meanings_and_round_trips() {
    let mut names = HashSet::new();
    for &code in ErrorCode::ALL {
        assert!(names.insert(code.as_str()));
        assert!(!code.meaning().is_empty());
        assert_eq!(code.as_str().parse::<ErrorCode>().unwrap(), code);
        assert_eq!(serde_json::to_value(code).unwrap(), json!(code.as_str()));
        assert_eq!(serde_json::from_value::<ErrorCode>(json!(code.as_str())).unwrap(), code);
        assert!(code.as_str().len() <= message::MAX_CODE_BYTES);
    }
}

#[test]
fn functional_code_vocabulary_is_closed_but_reporting_accepts_owner_additions() {
 for code in ["invented_failure","output_write_failed","SECRET_SENTINEL",""] {assert!(code.parse::<ErrorCode>().is_err());}
 let schema=mrc_discovery_protocol::schemas::generated::<ErrorCode>();assert_eq!(schema["enum"],json!(ErrorCode::ALL));
 let schema=mrc_discovery_protocol::report::header_schema();assert!(schema["properties"]["code"].get("enum").is_none());
 assert_ne!(ErrorCode::OutputEncodeFailed,ErrorCode::OutputDeliveryFailed);
 assert_ne!(ErrorCode::ToolLimit,ErrorCode::ToolCallLimit);
}
