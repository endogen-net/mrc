//! Real Run executable, synthetic public Turn and host mailbox protocol. No live provider.
use protocol::{
    TraceId,
    interfaces::{mailbox as wire, run},
};
use serde_json::json;
use std::{os::unix::fs::PermissionsExt, process::Stdio};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::UnixListener,
    process::Command,
};
mod support;
#[tokio::test]
async fn input_after_readiness_reaches_real_run_and_replays_in_order() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut service=mrc_mailbox::client::Process::start(std::path::Path::new(&support::binary("mailbox/target/debug/mrc-mailbox"))).unwrap();
    let socket=service.consumer.clone();
    let id: TraceId = "00000000-0000-4000-8000-000000000001".parse().unwrap();
    let first: TraceId = "00000000-0000-4000-8000-000000000002".parse().unwrap();
    let second: TraceId = "00000000-0000-4000-8000-000000000003".parse().unwrap();
    let wire::Reply::Created{mailbox_id,..}=service.owner.command(id,wire::Command::Create{instance_id:id,component:"run".into(),set_id:None}).unwrap()else{panic!("allocation")};
    assert!(matches!(service.owner.command(id,wire::Command::Submit{mailbox_id,interface:"run".into(),version:1,instance_id:id,submission_id:first,command:json!({"type":"steering","text":"preparation steering"})}).unwrap(),wire::Reply::Error{code,uncertain:false} if code.as_str()=="conflict"));
    let output_socket = dir.path().join("output.sock");
    let output_listener = UnixListener::bind(&output_socket).unwrap();
    let output_reader = tokio::spawn(async move {
        let (socket, _) = output_listener.accept().await.unwrap();
        let mut lines = BufReader::new(socket).lines();
        let mut records = Vec::new();
        while let Some(line) = lines.next_line().await.unwrap() {
            records.push(serde_json::from_str::<protocol::output::Record>(&line).unwrap());
        }
        records
    });
    let provider = dir.path().join("turn.py");
    std::fs::write(&provider,r#"import sys,json,os,socket
r=json.loads(sys.stdin.readline())
# Request IDs are opaque correlation identities, not invocation counters.
n=1+sum(e['type']=='continuation' for e in r['input']['context'])
users=[e['message']['content'] for e in r['input']['context'] if e['type']=='message' and e['message']['role']=='user']
if n==1:
 assert r['config']['settings']['reasoning_effort']=='none'
 assert users==['original'],users
 ident=r['trace_id'];s=socket.socket(socket.AF_UNIX);s.connect(sys.argv[1])
 s.sendall((json.dumps(dict(protocol='mrc-mailbox',version=int(sys.argv[2]),request_id='00000000-0000-4000-8000-000000000007',trace_id=ident,command=dict(type='submit',mailbox_id=json.loads(sys.argv[3]),interface='run',version=1,instance_id=ident,submission_id='00000000-0000-4000-8000-000000000002',command=dict(type='steering',text='preparation steering'))))+'\n').encode())
 assert json.loads(s.makefile().readline())['reply']['type']=='accepted';s.close()
 ident=r['trace_id'];s=socket.socket(socket.AF_UNIX);s.connect(sys.argv[1])
 s.sendall((json.dumps(dict(protocol='mrc-mailbox',version=int(sys.argv[2]),request_id='00000000-0000-4000-8000-000000000005',trace_id=ident,command=dict(type='submit',mailbox_id=json.loads(sys.argv[3]),interface='run',version=1,instance_id=ident,submission_id='00000000-0000-4000-8000-000000000003',command=dict(type='steering',text='live steering'))))+'\n').encode())
 json.loads(s.makefile().readline());s.close()
 s=socket.socket(socket.AF_UNIX);s.connect(sys.argv[1])
 s.sendall((json.dumps(dict(protocol='mrc-mailbox',version=int(sys.argv[2]),request_id='00000000-0000-4000-8000-000000000006',trace_id=ident,command=dict(type='submit',mailbox_id=json.loads(sys.argv[3]),interface='run',version=1,instance_id=ident,submission_id='00000000-0000-4000-8000-000000000004',command=dict(type='set_reasoning_effort',effort='high'))))+'\n').encode())
 json.loads(s.makefile().readline());s.close()
else:
 assert r['config']['settings']['reasoning_effort']=='high'
 assert n==2 and users==['original','preparation steering','live steering'],users
text='answer '+str(n)
output=[dict(type='message',id='msg-'+str(n),status='completed',role='assistant',content=[dict(type='output_text',text=text,annotations=[])])]
result=dict(result_complete=True,turn=dict(text=text,calls=[],continuation=dict(version=1,provider='openai_responses',output=output)))
print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r['request_id'],result=result)))
"#).unwrap();
    let mut request = json!({"protocol":"mrc-component","version":1,"trace_id":id,"operation":"run",
  "input":{"history":[],"items":[{"type":"message","message":{"role":"user","content":"original"}}]},
  "mailbox":{"mailbox_id":mailbox_id,"socket_path":socket,"invocation_id":id},"config":{"include_evidence":true,"credentials":{"type":"snapshot","access_token":"synthetic","expires_at":2100000000},
   "settings":{"model":"fixture","instructions":"","reasoning_effort":"none","reasoning_summary":"none","reasoning_context":"current_turn"},
   "turn_endpoint":{"command":"python3","args":[provider,service.owner.socket,wire::VERSION.to_string(),serde_json::to_string(&mailbox_id).unwrap()]},
   "execute_endpoint":{"command":support::binary("execute/target/debug/mrc-execute"),"args":["invoke"]},
   "tool_binaries":[support::binary("tools/exec/target/debug/mrc-tool-exec")],"max_turns":3}});
    request["output_targets"] = json!([{"id":"transcript","socket_path":output_socket,
        "select":{"kinds":["data"],"components":["mrc-run"],"surfaces":["conversation.input","conversation.steering","run.control.applied"]}}]);
    let mut child = Command::new(env!("CARGO_BIN_EXE_mrc-run"))
        .arg("invoke")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(format!("{request}\n").as_bytes())
        .await
        .unwrap();
    let out = tokio::time::timeout(std::time::Duration::from_secs(10), child.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let records = tokio::time::timeout(std::time::Duration::from_secs(2), output_reader)
        .await.unwrap().unwrap();
    assert_eq!(records.iter().map(|r|r.surface.as_str()).collect::<Vec<_>>(),
        ["conversation.input", "conversation.steering", "run.control.applied"]);
    assert_eq!(records[..2].iter().map(|r|r.values[""]["messages"].clone()).collect::<Vec<_>>(), vec![
        json!([{"role":"user","content":"original"}]),
        json!([{"role":"user","content":"preparation steering"},{"role":"user","content":"live steering"}]),
    ]);
    let applied:run::ControlApplied=serde_json::from_value(records[2].values[""].clone()).unwrap();
    assert_eq!(applied.invocation,2);
    assert_eq!(applied.submission_id.to_string(),"00000000-0000-4000-8000-000000000004");
    assert_eq!(applied.change,run::RuntimeChange::ReasoningEffort{previous:protocol::interfaces::turn::Effort::None,effort:protocol::interfaces::turn::Effort::High});
    let product: run::Product = protocol::codec::decode(&out.stdout, run::OUTPUT_LIMIT).unwrap();
    let run::ResponseResult::Complete(result) = product.result else {
        panic!()
    };
    assert!(result.result_complete);
    assert_eq!(result.turns, 2);
    let users: Vec<_> = result
        .evidence.as_ref().unwrap().history
        .iter()
        .filter_map(|e| match e {
            protocol::interfaces::turn::Entry::Message { message }
                if matches!(message.role, protocol::interfaces::turn::Role::User) =>
            {
                Some(message.content.as_str())
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        users,
        vec!["original", "preparation steering", "live steering"]
    );
    let wire::Reply::Snapshot{closed,pending,acknowledged,..}=service.owner.command(id,wire::Command::Inspect{mailbox_id,instance_id:id}).unwrap()else{panic!()};
    assert!(closed);assert!(pending.is_empty());assert_eq!(acknowledged,vec![first,second,"00000000-0000-4000-8000-000000000004".parse().unwrap()]);
    service.stop().unwrap();
}
