//! Exercise real Run, Turn and provider requests using an isolated loopback provider.
//! The operator test uses Mailbox. Model control requires no Mailbox or Host.
use protocol::{TraceId, interfaces::mailbox as wire};
use mrc_wire_provider::turn::Effort;
use serde_json::{Value, json};
use std::{process::Stdio, sync::{Arc, Mutex}, time::Duration};
use tokio::{io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader}, net::{TcpListener, UnixListener}, process::Command};
mod support;
fn id(n: u8) -> TraceId {
    format!("00000000-0000-4000-8000-{n:012}").parse().unwrap()
}
fn effort(owner:&mrc_mailbox::client::Client,mailbox_id:wire::Reference,n:u8,effort:Effort){
    assert!(matches!(owner.command(id(1),wire::Command::Submit{mailbox_id,interface:"run".into(),version:1,instance_id:id(1),submission_id:id(n),command:json!({"type":"set_reasoning_effort","effort":effort})}).unwrap(),wire::Reply::Accepted));
}
fn acknowledged(owner:&mrc_mailbox::client::Client,mailbox_id:wire::Reference,submission:TraceId)->bool{
    matches!(owner.command(id(1),wire::Command::Inspect{mailbox_id,instance_id:id(1)}).unwrap(),wire::Reply::Snapshot{acknowledged,..} if acknowledged.contains(&submission))
}
async fn request_body(provider: &TcpListener) -> (BufReader<tokio::net::TcpStream>, Value) {
    let (stream,_) = provider.accept().await.unwrap();
    let mut reader = BufReader::new(stream);
    let mut length = None;
    loop {
        let mut line = String::new();reader.read_line(&mut line).await.unwrap();
        assert!(!line.is_empty(),"HTTP request ended in headers");
        if line=="\r\n" {break;}
        if let Some((name,value))=line.split_once(':') && name.eq_ignore_ascii_case("content-length") {
            length=Some(value.trim().parse::<usize>().unwrap());
        }
    }
    let mut body=vec![0;length.unwrap()];reader.read_exact(&mut body).await.unwrap();
    let body:Value=serde_json::from_slice(&body).unwrap();
    (reader, body)
}
fn check_effort(body: &Value, initial: &str, expected: &[&str]) {
    assert_eq!(body["reasoning"]["effort"], initial);
    let updates: Vec<_> = body["input"].as_array().unwrap().iter()
        .filter(|item| item["type"] == "configuration_update")
        .map(|item| item["reasoning"]["effort"].as_str().unwrap()).collect();
    assert_eq!(updates, expected);
    assert_eq!(body["context_management"], json!([{"type":"compaction","compact_threshold":100_000}]));
}
async fn answer(reader: &mut BufReader<tokio::net::TcpStream>, item: Value) {
    let event=json!({"type":"response.completed","response":{"status":"completed","output":[item]}});
    let event=format!("data: {event}\n\n");
    let response=format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{event}",event.len());
    reader.get_mut().write_all(response.as_bytes()).await.unwrap();
}

#[tokio::test]
async fn effort_reaches_next_provider_request_and_only_prepared_changes_reach_output() {
    tokio::time::timeout(Duration::from_secs(25), check()).await.expect("bounded transport check");
}
async fn check() {
    let dir = tempfile::tempdir().unwrap();
    let mut mailbox=mrc_mailbox::client::Process::start(std::path::Path::new(&support::binary("mailbox/target/debug/mrc-mailbox"))).unwrap();
    let mailbox_socket=mailbox.consumer.clone();
    let wire::Reply::Created{mailbox_id,..}=mailbox.owner.command(id(1),wire::Command::Create{instance_id:id(1),component:"run".into(),set_id:None}).unwrap()else{panic!("allocation")};
    let output_socket = dir.path().join("output.sock");
    let output_listener = UnixListener::bind(&output_socket).unwrap();
    let records = Arc::new(Mutex::new(Vec::<protocol::output::Record>::new()));
    let received = records.clone();
    let output = tokio::spawn(async move {
        let (stream,_) = output_listener.accept().await.unwrap();
        let mut lines = BufReader::new(stream).lines();
        while let Some(line) = lines.next_line().await.unwrap() {
            received.lock().unwrap().push(serde_json::from_str(&line).unwrap());
        }
    });
    let provider = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/responses",provider.local_addr().unwrap());
    let cwd = dir.path().to_owned();
    let provider_state = mailbox.owner.clone();
    let provider_records = records.clone();
    let provider = tokio::spawn(async move {
        let mut sent = Vec::new();
        for turn in 1..=3 {
            let (mut reader, body) = request_body(&provider).await;
            assert!(body["tools"][0]["tools"].as_array().unwrap().iter()
                .all(|tool| tool["name"] != "set_reasoning_effort"));
            check_effort(&body, "low", &["high", "low"][..turn-1]);
            assert_eq!(body["reasoning"]["summary"],"detailed");
            assert_eq!(body["model"],"synthetic");
            assert_eq!(body["instructions"],"preserve instructions");
            // Updates arrive while this provider invocation is still in flight.
            // Coalesce at the next boundary; don't mutate the request above.
            {
                let state=&provider_state;
                match turn {
                    1 => {effort(state,mailbox_id,2,Effort::Max);effort(state,mailbox_id,3,Effort::High);},
                    2 => {assert!(acknowledged(state,mailbox_id,id(3)));effort(state,mailbox_id,4,Effort::Low);},
                    _ => {assert!(acknowledged(state,mailbox_id,id(4)));effort(state,mailbox_id,5,Effort::High);},
                }
            }
            if turn==1 {assert!(provider_records.lock().unwrap().is_empty());}
            sent.push(body);
            let item=if turn<3 {
                json!({"type":"function_call","id":format!("wire-{turn}"),"call_id":format!("call-{turn}"),
                    "namespace":"mrc","name":"exec","status":"completed",
                    "arguments":json!({"command":"true","cwd":cwd,"max_output_bytes":1024,"timeout_seconds":3}).to_string()})
            } else {
                json!({"type":"message","id":"answer","role":"assistant","status":"completed",
                    "content":[{"type":"output_text","text":"finished","annotations":[]}]})
            };
            answer(&mut reader, item).await;
        }
        sent
    });
    let request=json!({"protocol":"mrc-component","version":1,"trace_id":id(1),"operation":"run",
        "input":{"history":[],"items":[{"type":"message","message":{"role":"user","content":"synthetic test"}}]},
        "output_targets":[{"id":"confirmation","socket_path":output_socket,"select":{"kinds":["data"],
            "components":["mrc-run"],"surfaces":["run.control.applied"]}}],
        "mailbox":{"mailbox_id":mailbox_id,"socket_path":mailbox_socket,"invocation_id":id(1)},"config":{"include_evidence":true,"dynamic_reasoning":false,
            "credentials":{"type":"snapshot","access_token":"synthetic","expires_at":2100000000u64},
            "settings":{"model":"synthetic","instructions":"preserve instructions","reasoning_effort":"low",
                "reasoning_summary":"detailed","reasoning_context":"current_turn"},"response_url":url,
            "turn_endpoint":{"command":support::binary("turn/target/debug/mrc-turn"),"args":["invoke"]},
            "execute_endpoint":{"command":support::binary("execute/target/debug/mrc-execute"),"args":["invoke"]},
            "tool_binaries":[support::binary("tools/exec/target/debug/mrc-tool-exec")],"max_turns":4}});
    let mut child=Command::new(env!("CARGO_BIN_EXE_mrc-run")).arg("invoke")
        .env_remove("MRC_ERROR_SOCKET").env("XDG_STATE_HOME",dir.path().join("state"))
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true).spawn().unwrap();
    child.stdin.take().unwrap().write_all(format!("{request}\n").as_bytes()).await.unwrap();
    let result=child.wait_with_output().await.unwrap();
    assert!(result.status.success(),"{}",String::from_utf8_lossy(&result.stderr));
    let result:Value=serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(result["result"]["turns"],3);
    assert_eq!(result["result"]["tool_calls_completed"],2);
    assert_eq!(result["result"]["texts"].as_array().unwrap().last().unwrap(),"finished");
    let sent=provider.await.unwrap();assert_eq!(sent.len(),3);
    output.await.unwrap();
    let wire::Reply::Snapshot{closed,pending,acknowledged,..}=mailbox.owner.command(id(1),wire::Command::Inspect{mailbox_id,instance_id:id(1)}).unwrap()else{panic!()};
    assert!(closed);assert!(pending.is_empty());assert_eq!(acknowledged,vec![id(2),id(3),id(4),id(5)]);
    mailbox.stop().unwrap();
    // Final-boundary setting 5 was consumed, but did not fabricate an invocation
    // or an application confirmation. Intermediate setting 2 was superseded.
    let records=records.lock().unwrap();assert_eq!(records.len(),2,"{records:?}");
    for (record,submission,invocation,previous,effort) in [
        (&records[0],id(3),2,"low","high"),(&records[1],id(4),3,"high","low")
    ] {
        assert_eq!(record.trace_id,id(1));
        assert_eq!(record.surface,"run.control.applied");
        let applied:mrc_wire_session::run::ControlApplied=serde_json::from_value(record.values[""].clone()).unwrap();
        assert_eq!(applied.submission_id,submission);
        assert_eq!(applied.invocation,invocation);
        assert_eq!(serde_json::to_value(applied.change).unwrap(),json!({"type":"reasoning_effort","previous":previous,"effort":effort}));
    }
}

#[tokio::test]
async fn model_changes_effort_without_mailbox_or_external_tools() {
    tokio::time::timeout(Duration::from_secs(25), async {
        let dir = tempfile::tempdir().unwrap();
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/responses", server.local_addr().unwrap());
        let provider = tokio::spawn(async move {
            for (index, effort) in ["medium", "high", "medium"].into_iter().enumerate() {
                let (mut stream, body) = request_body(&server).await;
                check_effort(&body, "medium", &["high", "medium"][..index]);
                let tools = body["tools"][0]["tools"].as_array().unwrap();
                assert_eq!(tools.len(), 1);
                assert_eq!(tools[0]["name"], "set_reasoning_effort");
                assert_eq!(tools[0]["parameters"]["required"], json!(["effort"]));
                if index > 0 {
                    let id = format!("call-{index}");
                    let pair = body["input"].as_array().unwrap().iter().find(|item|
                        item["type"] == "function_call_output" && item["call_id"] == id).unwrap();
                    let receipt: Value = serde_json::from_str(pair["output"].as_str().unwrap()).unwrap();
                    assert_eq!(receipt["type"], "reasoning_requested");
                    assert_eq!(receipt["effort"], effort);
                    assert!(receipt["submission_id"].is_string());
                }
                let item = if index < 2 {
                    let next = if index == 0 { "high" } else { "medium" };
                    json!({"type":"function_call","id":format!("wire-{index}"),
                        "call_id":format!("call-{}",index+1),"namespace":"mrc",
                        "name":"set_reasoning_effort","status":"completed",
                        "arguments":json!({"effort":next}).to_string()})
                } else {
                    json!({"type":"message","id":"answer","role":"assistant","status":"completed",
                        "content":[{"type":"output_text","text":"finished","annotations":[]}]})
                };
                answer(&mut stream, item).await;
            }
        });
        let request = json!({"protocol":"mrc-component","version":1,"trace_id":id(1),"operation":"run",
            "input":{"history":[],"items":[{"type":"message","message":{"role":"user","content":"fixture"}}]},
            "config":{"include_evidence":true,
                "credentials":{"type":"snapshot","access_token":"synthetic","expires_at":4102444800u64},
                "settings":{"model":"synthetic","instructions":"","reasoning_effort":"medium",
                    "reasoning_summary":"none","reasoning_context":"current_turn"},"response_url":url,
                "turn_endpoint":{"command":support::binary("turn/target/debug/mrc-turn"),"args":["invoke"]},
                "execute_endpoint":{"command":"/must-not-run","args":[]},
                "tool_binaries":[],"max_turns":3}});
        let mut child = Command::new(env!("CARGO_BIN_EXE_mrc-run")).arg("invoke")
            .env_remove("MRC_ERROR_SOCKET").env("XDG_STATE_HOME",dir.path().join("state"))
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true).spawn().unwrap();
        child.stdin.take().unwrap().write_all(format!("{request}\n").as_bytes()).await.unwrap();
        let out = child.wait_with_output().await.unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        provider.await.unwrap();
        let product: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(product["result"]["turns"], 3);
        assert_eq!(product["result"]["tool_calls_completed"], 2);
        assert_eq!(product["result"]["texts"].as_array().unwrap().last().unwrap(), "finished");
    }).await.expect("bounded local transport check");
}
