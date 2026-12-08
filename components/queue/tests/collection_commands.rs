use mrc_discovery_protocol::interfaces::queue::{SubmissionCommand as C, SubmissionResult as R};
use mrc_queue::submissions::Store;

#[test]
fn owner_dispatches_collection_operations_without_host() {
    let root=std::env::temp_dir().join(format!("mrc-queue-contract-{}",uuid::Uuid::new_v4()));
    std::fs::create_dir(&root).unwrap();
    {
        let mut store=Store::open(&root.join("queue.sqlite")).unwrap();
        let create=C::QueueCreate{name:Some("todo".into())};
        let reply=store.submission_command(create.clone()).unwrap();
        create.validate_result(&reply).unwrap();
        let R::Created{queue_id}=reply else{panic!("create result")};
        for command in [C::QueueCollections{queue_ids:vec![queue_id.clone()]},
            C::QueueRename{queue_id:queue_id.clone(),name:Some("later".into()),expected_revision:0},
            C::QueueClear{queue_id}] {
            let reply=store.submission_command(command.clone()).unwrap();
            command.validate_result(&reply).unwrap();
        }
        assert_eq!(store.submission_command(C::QueueCollections{queue_ids:vec![]}).unwrap_err().kind(),std::io::ErrorKind::InvalidInput);
    }
    std::fs::remove_dir_all(root).unwrap();
}
