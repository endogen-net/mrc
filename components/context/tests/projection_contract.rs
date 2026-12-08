mod support;
use support::*;
use serde_json::json;

#[test]
fn history_transfer_must_match_requested_projection_in_both_directions() {
    let directory=Directory::new();
    let script=directory.script("state.py", r#"
import json, sys
r=json.loads(sys.stdin.readline())
assert r['operation']=='history_read'
assert r['input'].get('projection','full')==sys.argv[2]
result=dict(scope_id='scope',entries=[],through_ordinal=0,next_after_ordinal=None)
if sys.argv[1]!='omitted': result['projection']=sys.argv[1]
print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r['request_id'],result=result)))
"#);
    for (projection,expected) in [("conversation_v1","conversation_v1"),("execution_replay_v1","full")] {
        for actual in ["omitted","full","conversation_v1"] {
            let selected=source("/usr/bin/python3",vec![script.to_string_lossy().into_owned(),actual.into(),expected.into()],
                &directory.0.join("unused.sqlite"));
            let mut build=request(&selected);
            build["config"].as_object_mut().unwrap().remove("understanding");
            build["config"].as_object_mut().unwrap().remove("policy");
            build["config"]["history_projection"]=json!(projection);
            let result=context(&build);
            let matches=actual==expected || (actual=="omitted" && expected=="full");
            if matches {assert!(result.get("result").is_some(),"{projection}/{actual}: {result}");}
            else {assert_eq!(result["code"],"source_protocol_invalid","{projection}/{actual}: {result}");}
        }
    }
}
