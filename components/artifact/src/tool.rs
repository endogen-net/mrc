//! Model-callable retrieval Input/Output. Definitions own validation; Core receives owned values.
use mrc_artifact::contracts;
use mrc_discovery_protocol::tools::Description;

pub fn describe() -> Description {
    Description {
        version: 1,
        capture_directory: false, working_directory_config: None, host_session_config: None, runtime_target: None,
        name: "artifact_retrieve".into(),
        description: contracts::TOOL_DESCRIPTION.into(),
        parameters: contracts::retrieval_arguments(true).schema(),
    }
}
