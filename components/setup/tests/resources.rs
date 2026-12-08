use mrc_setup::{profiles,tool_profiles};
use protocol::interfaces::setup::{self as api,Input,ResultData};
use serde_json::{json,Value};
fn config(path:&std::path::Path)->api::Config{api::Config{resources:json!({"state":{"database_path":path}}).as_object().unwrap().clone(),environment:Some("fixture".into()),..Default::default()}}
fn document()->Value{json!({"account":"fixture","auth_endpoint":{"command":"/bin/true","args":[]},"run_endpoint":{"command":"/bin/true","args":[]},"recording":{"state_endpoint":{"command":"/bin/true","args":[]},"database_path":{"resource":"state.database_path"},"timeout_seconds":10},"execution":{"settings":{"model":"fixture","instructions":"literal ${not-expanded}","reasoning_effort":"low","reasoning_summary":"detailed","reasoning_context":"current_turn"},"turn_endpoint":{"command":"/bin/true","args":[]},"execute_endpoint":{"command":"/bin/true","args":[]}}})}
#[test]fn raw_document_and_revision_stay_stable_when_bindings_change(){
 let d=tempfile::tempdir().unwrap();let dir=d.path().join("profiles");std::fs::create_dir_all(&dir).unwrap();let a=config(&d.path().join("a.sqlite"));let b=config(&d.path().join("b.sqlite"));
 let ResultData::Profile(created)=profiles::operate_configured("profile_create",Input::Create{directory:dir.clone(),name:"fixture".into(),document:document()},&a).unwrap() else{panic!()};
 assert_eq!(created.document["recording"]["database_path"],json!({"resource":"state.database_path"}));assert_eq!(created.runtime.recording.unwrap().database_path,d.path().join("a.sqlite").to_str().unwrap());
 let bytes=std::fs::read(dir.join("fixture.json")).unwrap();
 let ResultData::Profile(read)=profiles::operate_configured("profile_get",Input::Resolve(api::ResolveInput{directory:dir.clone(),name:"fixture".into(),account:None}),&b).unwrap() else{panic!()};
 assert_eq!(read.revision,created.revision);assert_eq!(read.runtime.recording.unwrap().database_path,d.path().join("b.sqlite").to_str().unwrap());assert_eq!(std::fs::read(dir.join("fixture.json")).unwrap(),bytes);
 let mut bad=document();bad["recording"]["database_path"]=json!({"resource":"missing"});assert!(profiles::operate_configured("profile_create",Input::Create{directory:dir.clone(),name:"bad".into(),document:bad},&a).is_err());assert!(!dir.join("bad.json").exists());assert!(!d.path().join("a.sqlite").exists());
}
#[test]fn tool_paths_and_explicit_third_party_slots_are_not_generic_interpolation(){
 let d=tempfile::tempdir().unwrap();let dir=d.path().join("tools");let cfg=config(&d.path().join("history.sqlite"));
 let raw=json!({"tool_binaries":["/bin/true"],"tool_config":{"/bin/true":{"vendor":{"database":{"resource":"state.database_path"},"opaque":{"resource":"leave-alone"}},"state":{"database_path":{"resource":"state.database_path"}}}},"resource_bindings":["/tool_config/~1bin~1true/vendor/database"]});
 let ResultData::ToolProfile(created)=tool_profiles::operate_environment("tool_profile_create",Input::Create{directory:dir,name:"fixture".into(),document:raw.clone()},&cfg).unwrap() else{panic!()};
 assert_eq!(created.document,raw);assert_eq!(created.definition.tool_config["/bin/true"]["vendor"]["opaque"],json!({"resource":"leave-alone"}));assert_eq!(created.definition.tool_config["/bin/true"]["vendor"]["database"],d.path().join("history.sqlite").to_str().unwrap());
}

#[test]
fn operator_terminal_preserves_the_working_profile_and_refuses_a_binary_collision() {
    let tmp=tempfile::tempdir().unwrap();
    let runtimes=tmp.path().join("profiles");
    let tools=tmp.path().join("tools");
    let mut config=config(&tmp.path().join("state.sqlite"));
    config.runtime_directory=Some(runtimes.clone());
    config.tool_directory=Some(tools.clone());
    std::fs::create_dir_all(&runtimes).unwrap();
    let ResultData::Profile(created)=profiles::operate_configured("profile_create",Input::Create{
        directory:runtimes.clone(),name:"default-custom".into(),document:document()
    },&config).unwrap() else {panic!()};
    let original=created.document;
    let binary=std::path::Path::new("/test/bin/mrc-tool-terminal");
    let enable=|binary:&std::path::Path|mrc_setup::operator_terminal::enable(&config,binary);
    assert_eq!(enable(binary).unwrap()["runtime_updated"],true);
    let path=runtimes.join("default-custom.json");
    let bytes=std::fs::read(&path).unwrap();
    let mut stored:Value=serde_json::from_slice(&bytes).unwrap();
    assert_eq!(stored.as_object_mut().unwrap().remove("tool_directory"),Some(json!(tools)));
    assert_eq!(stored.as_object_mut().unwrap().remove("tool_profiles"),Some(json!([{"name":"operator-terminal"}])));
    assert_eq!(stored,original);
    assert_eq!(enable(binary).unwrap()["runtime_updated"],false);
    assert!(enable(std::path::Path::new("/different/tool")).is_err());
    assert_eq!(std::fs::read(path).unwrap(),bytes);
}
