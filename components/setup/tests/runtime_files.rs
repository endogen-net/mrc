use std::path::Path;
use serde_json::json;
#[test]
fn file_loader_rejects_missing_malformed_unknown_and_traversing_references(){
 let d=tempfile::tempdir().unwrap();
 assert!(mrc_setup::runtime::load(d.path(),"missing").is_err());
 for reference in ["../escape","/absolute","a.json","a/b","..",""]{assert!(mrc_setup::runtime::load(d.path(),reference).is_err());}
 assert!(mrc_setup::runtime::load(Path::new("relative"),"frontend").is_err());
 let file=d.path().join("frontend.json");std::fs::write(&file,"{bad").unwrap();assert!(mrc_setup::runtime::load(d.path(),"frontend").is_err());
 let mut value:serde_json::Value=serde_json::from_str(include_str!("../examples/runtime.json")).unwrap();value["credentials"]=json!({"token":"must-not-be-a-runtime-field"});std::fs::write(&file,serde_json::to_vec(&value).unwrap()).unwrap();assert!(mrc_setup::runtime::load(d.path(),"frontend").is_err());
}

#[test]
fn tool_references_belong_to_the_resolved_runtime() {
    let mut value:serde_json::Value=serde_json::from_str(include_str!("../examples/runtime.json")).unwrap();
    value.as_object_mut().unwrap().remove("tool_profiles");
    let resolve=|value|mrc_setup::runtime::from_document(value,"personal",None,None);
    assert!(resolve(value.clone()).unwrap().tool_profiles.is_empty());
    value["tool_profiles"]=json!([{"name":"files"},{"name":"programming"}]);
    let runtime=resolve(value.clone()).unwrap();
    assert_eq!(runtime.tool_profiles.iter().map(|r|r.name.as_str()).collect::<Vec<_>>(),["files","programming"]);
    value["tool_profiles"]=json!([{"name":"files"},{"name":"files"}]);
    assert!(resolve(value).is_err());
}
