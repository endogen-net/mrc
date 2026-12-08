//! Real executable composition; no imports from Execute implementation.
use serde_json::{Value,json};
use std::{io::Write,process::{Command,Stdio}};
const TOOL:&str=env!("CARGO_BIN_EXE_mrc-tool-files");
fn invoke(binary:&str,request:Value)->(i32,Value,Vec<u8>) {
    let mut child=Command::new(binary).arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    writeln!(child.stdin.take().unwrap(),"{request}").unwrap();
    let out=child.wait_with_output().unwrap();
    let value=serde_json::from_slice(&out.stdout).unwrap_or_else(|_|panic!("{}",String::from_utf8_lossy(&out.stderr)));
    (out.status.code().unwrap(),value,out.stderr)
}
#[test]
#[ignore = "requires explicit MRC_FILES_TEST_EXECUTE selecting a freshly built Execute executable"]
fn real_execute_discovers_and_calls_all_nine_file_tools() {
    let execute=std::env::var("MRC_FILES_TEST_EXECUTE").expect("explicit Execute executable");
    let d=tempfile::tempdir().unwrap();
    let tool=std::fs::canonicalize(TOOL).unwrap();
    let config=json!({"paths":[tool],"tool_config":{tool.to_str().unwrap():{"cwd":d.path()}}});
    let request=|operation:&str,input:Value|json!({"protocol":"mrc-component","version":1,"trace_id":"00000000-0000-0000-0000-000000000001","operation":operation,"input":input,"config":config});
    let (code,described,errors)=invoke(&execute,request("describe",json!({})));
    assert_eq!(code,0,"{described} {}",String::from_utf8_lossy(&errors));
    assert_eq!(described["result"]["discovery"]["descriptions"].as_array().unwrap().len(),9);
    let calls=json!([
        {"id":"1","name":"write","arguments":{"path":"one.txt","content":"before\n"}},
        {"id":"2","name":"read","arguments":{"path":"one.txt"}},
        {"id":"3","name":"edit","arguments":{"path":"one.txt","old_text":"before","new_text":"middle"}},
        {"id":"4","name":"apply_patch","arguments":{"input":"*** Begin Patch\n*** Update File: one.txt\n@@\n-middle\n+after\n*** End Patch"}},
        {"id":"5","name":"list_dir","arguments":{"path":"."}},
        {"id":"6","name":"find_files","arguments":{"path":".","pattern":"*.txt"}},
        {"id":"7","name":"search_text","arguments":{"paths":["one.txt","."],"query":"^after$","mode":"regex","before_context":1}},
        {"id":"8","name":"file_info","arguments":{"path":"one.txt"}},
        {"id":"tail","name":"read_tail","arguments":{"path":"one.txt","limit":1}}
    ]);
    let (code,result,errors)=invoke(&execute,request("execute",json!({"calls":calls})));
    assert_eq!(code,0,"{result} {}",String::from_utf8_lossy(&errors));
    let results=result["result"]["batch"]["results"].as_array().unwrap();assert_eq!(results.len(),9);
    for result in results {assert_eq!(result["status"],"completed","{result}");}
    assert_eq!(std::fs::read_to_string(d.path().join("one.txt")).unwrap(),"after\n");
    assert_eq!(results[6]["response"]["result"]["matches"][0]["column"],1);
    // A rejected mutation is delivered to the model; the sequential batch continues.
    let (code,failed,_)=invoke(&execute,request("execute",json!({"calls":[
        {"id":"9","name":"write","arguments":{"path":"one.txt","content":"collision"}},
        {"id":"10","name":"write","arguments":{"path":"following","content":"after rejection"}}
    ]})));
    assert_eq!(code,0,"{failed}");
    assert_eq!(std::fs::read_to_string(d.path().join("following")).unwrap(),"after rejection");
    let results=failed["result"]["batch"]["results"].as_array().unwrap();
    assert_eq!(results.len(),2);
    assert_eq!(results[0]["status"],"completed");
    assert_eq!(results[0]["response"]["result"]["is_error"],true);
    assert_eq!(results[0]["response"]["result"]["error"]["code"],"file_exists");
    assert_eq!(std::fs::read_to_string(d.path().join("one.txt")).unwrap(),"after\n");
}

#[test]
#[ignore = "requires explicit MRC_FILES_TEST_EXECUTE selecting a freshly built Execute executable"]
fn invalid_arguments_are_delivered_and_do_not_stop_the_sequential_batch() {
    let execute=std::env::var("MRC_FILES_TEST_EXECUTE").expect("explicit Execute executable");
    let d=tempfile::tempdir().unwrap();std::fs::write(d.path().join("kept"),"original").unwrap();
    let tool=std::fs::canonicalize(TOOL).unwrap();
    let request=json!({"protocol":"mrc-component","version":1,"trace_id":"00000000-0000-0000-0000-000000000001",
        "operation":"execute","input":{"calls":[
            {"id":"bad-hash","name":"write","arguments":{"path":"kept","content":"bad","mode":"replace","expected_sha256":"a".repeat(66)}},
            {"id":"following","name":"read","arguments":{"path":"kept"}}
        ]},"config":{"paths":[tool],"tool_config":{tool.to_str().unwrap():{"cwd":d.path()}}}});
    let (code,result,errors)=invoke(&execute,request);assert_eq!(code,0,"{result} {}",String::from_utf8_lossy(&errors));
    let results=result["result"]["batch"]["results"].as_array().unwrap();assert_eq!(results.len(),2);
    for r in results {assert_eq!(r["status"],"completed","{r}");assert!(r["failure"].is_null());}
    assert_eq!(results[0]["response"]["result"]["is_error"],true);
    assert_eq!(results[0]["response"]["result"]["error"]["code"],"invalid_request");
    assert_eq!(results[0]["exchange"]["process"]["exit_code"],0);
    assert_eq!(results[1]["response"]["result"]["content"],"original");
    assert_eq!(std::fs::read_to_string(d.path().join("kept")).unwrap(),"original");
}
