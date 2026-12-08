//! Provider-boundary tests: deliberately no MRC dependency or process fixture.
use mrc_model_simulator::{engine::Engine, evidence::Evidence, scenario::Scenario, service::{self, Outcome}};
use serde_json::{Value, json};
use std::{future::pending, net::SocketAddr, os::unix::fs::PermissionsExt, time::Duration};
use tokio::{io::{AsyncReadExt, AsyncWriteExt}, net::{TcpListener, TcpStream}};

async fn request(address: SocketAddr, body: &[u8], chunked: bool) -> String {
    let mut stream = TcpStream::connect(address).await.unwrap();
    let framing = if chunked { "Transfer-Encoding: chunked".into() }
        else { format!("Content-Length: {}", body.len()) };
    stream.write_all(format!("POST /v1/responses HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer never-record-this\r\nContent-Type: application/json\r\n{framing}\r\n\r\n").as_bytes()).await.unwrap();
    if chunked {
        for chunk in body.chunks(7) {
            stream.write_all(format!("{:x}\r\n",chunk.len()).as_bytes()).await.unwrap();
            stream.write_all(chunk).await.unwrap(); stream.write_all(b"\r\n").await.unwrap();
        }
        stream.write_all(b"0\r\n\r\n").await.unwrap();
    } else { stream.write_all(body).await.unwrap(); }
    let mut response = String::new();
    tokio::time::timeout(Duration::from_secs(3), stream.read_to_string(&mut response)).await.unwrap().unwrap();
    response
}

fn terminal(response: &str) -> Value {
    response.lines().filter_map(|line| line.strip_prefix("data: "))
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .find(|event| event["type"] == "response.completed").unwrap()["response"].clone()
}

#[tokio::test]
async fn serves_tool_round_trip_and_records_independent_evidence() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("evidence.jsonl");
    let engine = Engine::new(Scenario::decode(include_bytes!("../scenarios/tool-round-trip.json")).unwrap());
    let evidence = Evidence::create(&path, engine.name(), true).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let client = async {
        let mut body = json!({"stream":true,"store":false,"model":"simulated","input":[],"tools":[{
            "type":"namespace","name":"mrc","tools":[{"type":"function","name":"known_value","parameters":{"type":"object"}}]
        }]});
        let response = request(address, &serde_json::to_vec(&body).unwrap(), true).await;
        assert!(response.starts_with("HTTP/1.1 200"));
        let call = terminal(&response)["output"][0].clone();
        assert_eq!(call["call_id"], "call_known_37");
        assert_eq!(call["arguments"], "{\"key\":\"answer\"}");
        body["input"] = json!([call,{"type":"function_call_output","call_id":"call_known_37","output":"{\"value\":37}"}]);
        let response = request(address, &serde_json::to_vec(&body).unwrap(), false).await;
        assert!(response.starts_with("HTTP/1.1 200"));
        assert_eq!(terminal(&response)["output"][0]["content"][0]["text"], "The tool returned the expected value.");
    };
    let (summary, ()) = tokio::join!(service::run(listener,engine,evidence,Duration::from_secs(3),pending()),client);
    let summary = summary.unwrap();
    assert_eq!(summary.outcome, Outcome::Finished);
    assert_eq!(summary.completed_exchanges, 2);
    let log = std::fs::read_to_string(&path).unwrap();
    assert!(!log.contains("never-record-this"));
    let events: Vec<Value> = log.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert_eq!(events.iter().filter(|event| event["event"] == "expectations_matched").count(), 2);
    assert_eq!(events.last().unwrap()["details"]["outcome"], "finished");
    for (index,event) in events.iter().enumerate() { assert_eq!(event["sequence"], index); }
    assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    assert!(Evidence::create(&path,"other",false).is_err());
}

fn simple() -> Engine {
    Engine::new(Scenario::decode(br#"{"version":1,"name":"simple","exchanges":[{
        "name":"one","expect":[{"check":"equals","path":"/value","value":37}],
        "reply":{"kind":"text","text":"done"}}]}"#).unwrap())
}

#[tokio::test]
async fn mismatch_or_invalid_body_rejects_without_advancing_or_capturing_context() {
    for body in [br#"{"stream":true,"value":38,"context":"private"}"#.as_slice(),
        br#"{"stream":true,"value":37,"value":37}"#, br#"{"stream":false,"value":37}"#] {
        let directory = tempfile::tempdir().unwrap(); let path = directory.path().join("log");
        let evidence = Evidence::create(&path,"simple",false).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap(); let address = listener.local_addr().unwrap();
        let (summary,response) = tokio::join!(
            service::run(listener,simple(),evidence,Duration::from_secs(3),pending()),
            request(address,body,false));
        let summary = summary.unwrap();
        assert_eq!(summary.outcome,Outcome::Rejected); assert_eq!(summary.completed_exchanges,0);
        assert!(response.starts_with("HTTP/1.1 400"));
        assert!(!response.contains("response.completed"));
        let log = std::fs::read_to_string(path).unwrap();
        assert!(!log.contains("private")); assert!(!log.contains("never-record-this"));
        assert!(!log.contains("response_prepared"));
    }
}

#[tokio::test]
async fn deadline_and_shutdown_are_incomplete_not_success() {
    for shutdown in [false,true] {
        let directory = tempfile::tempdir().unwrap(); let path = directory.path().join("log");
        let evidence = Evidence::create(&path,"simple",false).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let signal = async move { if shutdown { Ok(()) } else { pending().await } };
        let summary = service::run(listener,simple(),evidence,Duration::from_millis(30),signal).await.unwrap();
        assert_eq!(summary.outcome,Outcome::Incomplete); assert_eq!(summary.completed_exchanges,0);
        assert!(std::fs::read_to_string(path).unwrap().contains("scenario_ended"));
    }
}

#[tokio::test]
async fn client_eof_does_not_complete_an_exchange() {
    let directory = tempfile::tempdir().unwrap(); let path = directory.path().join("log");
    let evidence = Evidence::create(&path,"simple",false).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap(); let address = listener.local_addr().unwrap();
    let client = async { drop(TcpStream::connect(address).await.unwrap()); };
    let (summary,()) = tokio::join!(service::run(listener,simple(),evidence,Duration::from_secs(3),pending()),client);
    let summary = summary.unwrap();
    assert_eq!(summary.outcome,Outcome::Incomplete); assert_eq!(summary.completed_exchanges,0);
}
