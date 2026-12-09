//! Queue-owned protocol dispatch, without Host, Submit, or a live Run.
use mrc_discovery_protocol::TraceId;
use mrc_wire_host::queue::{QueuedSubmission, SubmissionCommand as Command, SubmissionResult as Reply};
use mrc_queue::submissions::Store;
use serde_json::json;
fn id(n:u8)->TraceId { format!("00000000-0000-4000-8000-{n:012}").parse().unwrap() }
fn package(n:u8,queue:&str)->QueuedSubmission {
    serde_json::from_value(json!({"queue_id":queue,"text":format!("task {n}"),"mailbox":false,"origin_id":id(90),
        "invocation":{"endpoint":{"command":"/bin/false","args":[]},"payload":{"protocol":"mrc-component","version":1,
            "trace_id":id(n),"operation":"submit","input":{},"config":{}}}})).unwrap()
}
fn execute(store:&mut Store, command:Command)->Reply {
    let reply=store.submission_command(command.clone()).unwrap();
    command.validate_result(&reply).unwrap();
    reply
}
#[test]
fn item_reads_mutations_and_reservations_use_the_owner_contract() {
    struct Directory(std::path::PathBuf);
    impl Drop for Directory {fn drop(&mut self){let _=std::fs::remove_dir_all(&self.0);}}
    let root=Directory(std::env::temp_dir().join(format!("mrc-queue-command-{}",uuid::Uuid::new_v4())));
    std::fs::create_dir(&root.0).unwrap();
    let mut store=Store::open(&root.0.join("queue.sqlite")).unwrap();
    let Reply::Created{queue_id:q}=execute(&mut store,Command::QueueCreate{name:None}) else{panic!("collection")};
    for n in [1,2] {store.append(id(n),&package(n,&q)).unwrap();}
    let Reply::Bytes{bytes,..}=execute(&mut store,Command::QueueRead{queue_id:q.clone(),invocation_id:id(1),offset:0,max_bytes:65536}) else{panic!("bytes")};
    assert_eq!(serde_json::from_slice::<QueuedSubmission>(&bytes).unwrap().trace().unwrap(),id(1));
    execute(&mut store,Command::QueueDelete{queue_id:q.clone(),number:1});
    execute(&mut store,Command::QueueRestore{queue_id:q.clone(),number:1});
    let mut replacement=package(1,&q);replacement.text="edited".into();
    execute(&mut store,Command::QueueReplace{queue_id:q.clone(),number:1,expected_trace_id:id(1),expected_text:"task 1".into(),submission:replacement});
    assert_eq!(store.snapshot(&q).unwrap().items[0].prompt_prefix,"edited");
    execute(&mut store,Command::QueueReserve{queue_id:q.clone(),owner_id:id(80),items:vec![id(1),id(2)]});
    execute(&mut store,Command::QueueCheckReservations{queue_id:q.clone(),owner_id:id(80),items:vec![id(1),id(2)]});
    execute(&mut store,Command::QueueActivate{queue_id:q.clone(),owner_id:id(80),item_id:id(1)});
    let conflict=store.submission_command(Command::QueueDelete{queue_id:q.clone(),number:1}).unwrap_err();
    assert_eq!(conflict.kind(),std::io::ErrorKind::AlreadyExists);
    execute(&mut store,Command::QueueComplete{queue_id:q.clone(),owner_id:id(80),item_id:id(1)});
    execute(&mut store,Command::QueueRelease{queue_id:q.clone(),owner_id:id(80)});
    assert!(matches!(execute(&mut store,Command::QueueContainsOrigin{queue_id:q.clone(),origin_id:id(90)}),Reply::Origin{present:true,..}));
    assert_eq!(store.snapshot(&q).unwrap().count,1);
}
#[test]
fn receipts_are_bounded_and_correlated_by_queue_item_and_offset() {
    use mrc_discovery_protocol::validation::Validate;
    let command=Command::QueueRead{queue_id:"queue".into(),invocation_id:id(1),offset:2,max_bytes:2};
    let good=||Reply::Bytes{queue_id:"queue".into(),invocation_id:id(1),offset:2,total_bytes:4,bytes:vec![1,2],handoff:false};
    command.validate_result(&good()).unwrap();
    let mut wrong=good();if let Reply::Bytes{queue_id,..}=&mut wrong {*queue_id="other".into();}
    assert!(command.validate_result(&wrong).is_err());
    let mut wrong=good();if let Reply::Bytes{invocation_id,..}=&mut wrong {*invocation_id=id(2);}
    assert!(command.validate_result(&wrong).is_err());
    let mut wrong=good();if let Reply::Bytes{offset,..}=&mut wrong {*offset=1;}
    assert!(command.validate_result(&wrong).is_err());
    assert!(Reply::Bytes{queue_id:"queue".into(),invocation_id:id(1),offset:0,total_bytes:4,bytes:vec![],handoff:false}.validate().is_err());
    assert!(!command.is_write());
    let mutation=Command::QueueDelete{queue_id:"queue".into(),number:1};
    assert!(mutation.is_write());
    assert!(mutation.validate_result(&Reply::Accepted{queue_id:"other".into()}).is_err());
}
