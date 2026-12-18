use protocol as error_test_wire;
#[path="../../support/reports.rs"]
#[allow(dead_code)] mod error_test;
// Built executable boundary, not a client implementation import.
use std::{io::Write, process::{Command,Stdio}};
use serde_json::{Value,json};
const TRACE:&str="550e8400-e29b-41d4-a716-446655440000";
fn invoke(value:&Value)->std::process::Output {
 let mut child=Command::new(env!("CARGO_BIN_EXE_mrc-setup")).arg("invoke").env("PATH",format!("{}:{}",std::path::Path::new(env!("CARGO_BIN_EXE_mrc-setup")).parent().unwrap().display(),std::env::var("PATH").unwrap_or_default())).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
 writeln!(child.stdin.take().unwrap(),"{value}").unwrap();child.wait_with_output().unwrap()
}
#[test]
fn discovery_and_resolution_are_side_effect_free() {
 let out=Command::new(env!("CARGO_BIN_EXE_mrc-setup")).args(["describe","--json"]).output().unwrap();assert!(out.status.success());
 let _:protocol::Discovery=protocol::codec::decode(&out.stdout,4*1024*1024).unwrap();
 let d=tempfile::tempdir().unwrap();let value:Value=serde_json::from_str(include_str!("fixtures/runtime.json")).unwrap();
 let bytes=serde_json::to_vec(&value).unwrap();std::fs::write(d.path().join("personal.json"),&bytes).unwrap();
 let request=json!({"protocol":"mrc-component","version":1,"trace_id":TRACE,"request_id":"resolve-test","operation":"resolve","input":{"directory":d.path(),"name":"personal","account":"chosen"},"config":{}});
 let out=invoke(&request);assert!(out.status.success(),"{}",String::from_utf8_lossy(&out.stderr));assert!(out.stderr.is_empty());
 let product:protocol::component::Product<mrc_wire_session::submit::RuntimeDefinition>=protocol::codec::decode(&out.stdout,mrc_wire_session::setup::MAX_RESPONSE).unwrap();
 assert_eq!(product.trace_id.to_string(),TRACE);assert_eq!(product.request_id.as_deref(),Some("resolve-test"));assert_eq!(product.result.account,"chosen");
 assert_eq!(std::fs::read(d.path().join("personal.json")).unwrap(),bytes);assert_eq!(std::fs::read_dir(d.path()).unwrap().count(),1);
 let mut bad=request.clone();bad["input"]["name"]=json!("../escape");let out=invoke(&bad);assert_eq!(out.status.code(),Some(2));assert!(out.stdout.is_empty());
 let mut bad=request.clone();bad["operation"]=json!("unknown");assert_eq!(invoke(&bad).status.code(),Some(2));
 let mut bad=request.clone();bad["input"]["unexpected"]=json!(true);assert_eq!(invoke(&bad).status.code(),Some(2));
 let mut missing=request;missing["input"]["name"]=json!("absent");let out=invoke(&missing);assert_eq!(out.status.code(),Some(1));assert!(out.stdout.is_empty());
 let error:Value=error_test::terminal(&out.stderr).unwrap();assert_eq!(error["trace_id"],TRACE);assert_eq!(error["request_id"],"resolve-test");
}
#[test]
fn cli_and_setup_names_are_not_legacy_aliases() {
 let out=Command::new(env!("CARGO_BIN_EXE_mrc-setup")).args(["setup","--help"]).output().unwrap();assert!(!out.status.success());
}
#[test]
fn omitted_input_directory_uses_explicit_request_binding() {
 let d=tempfile::tempdir().unwrap();let directory=d.path().join("mrc/runtimes");std::fs::create_dir_all(&directory).unwrap();
 let bytes=include_bytes!("fixtures/runtime.json");std::fs::write(directory.join("personal.json"),bytes).unwrap();
 let request=json!({"protocol":"mrc-component","version":1,"trace_id":TRACE,"operation":"resolve","input":{"name":"personal","account":"chosen"},"config":{"runtime_directory":directory}});
 let mut child=Command::new(env!("CARGO_BIN_EXE_mrc-setup")).arg("invoke").env("XDG_CONFIG_HOME",d.path()).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
 writeln!(child.stdin.take().unwrap(),"{request}").unwrap();let out=child.wait_with_output().unwrap();
 assert!(out.status.success(),"{}",String::from_utf8_lossy(&out.stderr));
 let value:Value=serde_json::from_slice(&out.stdout).unwrap();assert_eq!(value["result"]["account"],"chosen");
 assert_eq!(std::fs::read(directory.join("personal.json")).unwrap(),bytes);
 assert_eq!(std::fs::read_dir(directory).unwrap().count(),1);
}
#[test]
fn public_profile_edit_is_guarded_and_builtin_is_read_only(){
 let dir=tempfile::tempdir().unwrap();let original=include_bytes!("fixtures/runtime.json");std::fs::write(dir.path().join("personal.json"),original).unwrap();
 let request=json!({"protocol":"mrc-component","version":1,"trace_id":TRACE,"operation":"profile_get","input":{"directory":dir.path(),"name":"personal"},"config":{}});
 let result=invoke(&request);assert!(result.status.success(),"{}",String::from_utf8_lossy(&result.stderr));let product:Value=serde_json::from_slice(&result.stdout).unwrap();
 assert_eq!(product["result"]["runtime"]["execution"]["compact_threshold"],100_000);
 let mut document=product["result"]["document"].clone();document["execution"]["settings"]["model"]=json!("edited-model");
 document["execution"]["compact_threshold"]=json!(75_000);
 let replace=json!({"protocol":"mrc-component","version":1,"trace_id":TRACE,"operation":"profile_replace","input":{"directory":dir.path(),"name":"personal","expected_revision":product["result"]["revision"],"document":document},"config":{}});
 let result=invoke(&replace);assert!(result.status.success(),"{}",String::from_utf8_lossy(&result.stderr));let updated:Value=serde_json::from_slice(&result.stdout).unwrap();assert_eq!(updated["result"]["runtime"]["execution"]["settings"]["model"],"edited-model");assert_ne!(updated["result"]["revision"],product["result"]["revision"]);
 assert_eq!(updated["result"]["runtime"]["execution"]["compact_threshold"],75_000);
 let stale=invoke(&replace);assert_eq!(stale.status.code(),Some(1));assert_eq!(error_test::terminal(&stale.stderr).unwrap()["code"],"conflict");
 let mut invalid=replace.clone();invalid["input"]["expected_revision"]=updated["result"]["revision"].clone();invalid["input"]["document"]["execution"]["settings"]["unknown"]=json!(true);assert_eq!(invoke(&invalid).status.code(),Some(2));
 std::fs::write(dir.path().join("default.json"),br#"{"builtin":"default","runtime_settings":"compiled-in","description":"synthetic immutable reference"}"#).unwrap();let mut builtin=request;builtin["input"]["name"]=json!("default");builtin["input"]["account"]=json!("synthetic");let result=invoke(&builtin);assert!(result.status.success(),"{}",String::from_utf8_lossy(&result.stderr));let builtin:Value=serde_json::from_slice(&result.stdout).unwrap();assert_eq!(builtin["result"]["writable"],false);
 let mut replace=replace;replace["input"]["name"]=json!("default");replace["input"]["expected_revision"]=builtin["result"]["revision"].clone();assert_eq!(invoke(&replace).status.code(),Some(2));
}

#[test]
fn provider_address_round_trips_through_saved_profile_without_contacting_provider() {
 let d=tempfile::tempdir().unwrap();
 let mut value:Value=serde_json::from_str(include_str!("fixtures/runtime.json")).unwrap();
 value["execution"]["response_url"]=json!("http://127.0.0.1:8089/v1/responses");
 let bytes=serde_json::to_vec(&value).unwrap();
 std::fs::write(d.path().join("personal.json"),&bytes).unwrap();
 let result=succeeded(&profile_request("profile_get",d.path(),json!({"name":"personal"})));
 assert_eq!(result["document"]["execution"]["response_url"],value["execution"]["response_url"]);
 assert_eq!(result["runtime"]["execution"]["response_url"],value["execution"]["response_url"]);
 assert_eq!(std::fs::read(d.path().join("personal.json")).unwrap(),bytes);
 assert_eq!(std::fs::read_dir(d.path()).unwrap().count(),1);
}

fn profile_request(op:&str,dir:&std::path::Path,input:Value)->Value {
 let mut input=input;input["directory"]=json!(dir);
 json!({"protocol":"mrc-component","version":1,"trace_id":TRACE,"request_id":"crud-test","operation":op,"input":input,"config":{}})
}
fn succeeded(request:&Value)->Value{
 let out=invoke(request);assert!(out.status.success(),"{}",String::from_utf8_lossy(&out.stderr));
 assert!(out.stderr.is_empty());let product:Value=serde_json::from_slice(&out.stdout).unwrap();
 assert_eq!(product["request_id"],"crud-test");product["result"].clone()
}
#[test]
fn create_validates_and_never_overwrites_then_delete_archives_exact_bytes(){
 let dir=tempfile::tempdir().unwrap();
 let mut document:Value=serde_json::from_slice(include_bytes!("fixtures/runtime.json")).unwrap();
 document["metadata"]=json!({"description":"test","created_at_ms":1});
 let create=profile_request("profile_create",dir.path(),json!({"name":"personal","document":document}));
 let profile=succeeded(&create);assert!(profile["metadata"]["created_at_ms"].as_u64().unwrap()>1);
 let path=dir.path().join("personal.json");let bytes=std::fs::read(&path).unwrap();
 let duplicate=invoke(&create);assert_eq!(duplicate.status.code(),Some(1));
 assert_eq!(error_test::terminal(&duplicate.stderr).unwrap()["code"],"file_exists");assert_eq!(std::fs::read(&path).unwrap(),bytes);
 let mut invalid=create.clone();invalid["input"]["name"]=json!("invalid");invalid["input"]["document"]["execution"]["settings"]["unknown"]=json!(true);
 assert_eq!(invoke(&invalid).status.code(),Some(2));assert!(!dir.path().join("invalid.json").exists());
 let removed=succeeded(&profile_request("profile_delete",dir.path(),json!({"name":"personal"})));
 let archive=std::path::PathBuf::from(removed["archived_path"].as_str().unwrap());
 assert_eq!(archive.parent(),Some(dir.path().join("removed").as_path()));
 assert!(archive.file_name().unwrap().to_str().unwrap().starts_with(&format!("personal-{}-",removed["removed_at_ms"])));
 assert_eq!(std::fs::read(&archive).unwrap(),bytes);assert!(!path.exists());
 assert_eq!(succeeded(&profile_request("profile_list",dir.path(),json!({})))["profiles"],json!([]));
 assert!(!invoke(&profile_request("profile_get",dir.path(),json!({"name":"personal"}))).status.success());
 succeeded(&create);let second=succeeded(&profile_request("profile_delete",dir.path(),json!({"name":"personal"})));
 assert_ne!(second["archived_path"],removed["archived_path"]);assert_eq!(std::fs::read(archive).unwrap(),bytes);
 assert!(!std::fs::read_dir(dir.path()).unwrap().any(|e|e.unwrap().path().extension().is_some_and(|e|e=="tmp")));
}
#[test]
fn mutations_reject_reserved_builtin_traversal_and_archive_symlink(){
 use std::os::unix::fs::symlink;
 let dir=tempfile::tempdir().unwrap();let outside=tempfile::tempdir().unwrap();
 let document:Value=serde_json::from_slice(include_bytes!("fixtures/runtime.json")).unwrap();
 for name in ["default","../escape"] {
  assert_eq!(invoke(&profile_request("profile_create",dir.path(),json!({"name":name,"document":document}))).status.code(),Some(2));
  assert_eq!(invoke(&profile_request("profile_delete",dir.path(),json!({"name":name}))).status.code(),Some(2));
 }
 assert_eq!(invoke(&profile_request("profile_create",dir.path(),json!({"name":"reference","document":{"builtin":"default"}}))).status.code(),Some(2));
 std::fs::write(dir.path().join("reference.json"),br#"{"builtin":"default"}"#).unwrap();
 assert_eq!(invoke(&profile_request("profile_delete",dir.path(),json!({"name":"reference"}))).status.code(),Some(2));
 let create=profile_request("profile_create",dir.path(),json!({"name":"personal","document":document}));succeeded(&create);
 symlink(outside.path(),dir.path().join("removed")).unwrap();
 assert_eq!(invoke(&profile_request("profile_delete",dir.path(),json!({"name":"personal"}))).status.code(),Some(2));
 assert!(dir.path().join("personal.json").is_file());assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(),0);
}

#[test]
fn tool_profiles_have_independent_crud_validation_and_exact_byte_soft_delete(){
 let dir=tempfile::tempdir().unwrap();let collection=dir.path().join("tools");
 let document=json!({"tool_binaries":["/executor/mrc-tool-exec"],"tool_config":{"/executor/mrc-tool-exec":{"default_cwd":"/work"}}});
 let request=profile_request("tool_profile_create",&collection,json!({"name":"development","document":document}));
 let first=succeeded(&request);let path=collection.join("development.json");
 assert_eq!(first["definition"],document);
 assert!(!invoke(&request).status.success());
 let read=succeeded(&profile_request("tool_profile_get",&collection,json!({"name":"development"})));
 assert_eq!(read,first);
 let update=profile_request("tool_profile_replace",&collection,json!({"name":"development","expected_revision":read["revision"],"document":{"tool_binaries":[],"tool_config":{}}}));
 let updated=succeeded(&update);assert_ne!(updated["revision"],first["revision"]);
 assert_eq!(updated["definition"]["tool_binaries"],json!([]));assert!(!invoke(&update).status.success());
 for bad in [json!({"tool_binaries":["/tool"],"tool_config":{"/other":{}}}),json!({"tool_binaries":["/tool"],"tool_config":{"/tool":{"runtime_gate":{}}}}),json!({"tool_binaries":["/tool","/tool"],"tool_config":{}}),json!({"tool_binaries":[],"tool_config":{},"runtime":{}})] {
  assert_eq!(invoke(&profile_request("tool_profile_create",&collection,json!({"name":"bad","document":bad}))).status.code(),Some(2));
  assert!(!collection.join("bad.json").exists());
 }
 let bytes=std::fs::read(&path).unwrap();
 let removed=succeeded(&profile_request("tool_profile_delete",&collection,json!({"name":"development"})));
 let archive=std::path::Path::new(removed["archived_path"].as_str().unwrap());
 assert_eq!(archive.parent(),Some(collection.join("removed").as_path()));assert_eq!(std::fs::read(archive).unwrap(),bytes);
 assert_eq!(succeeded(&profile_request("tool_profile_list",&collection,json!({})))["profiles"],json!([]));
 assert!(!invoke(&profile_request("tool_profile_get",&collection,json!({"name":"development"}))).status.success());
 // No implicit default: 'default' is an ordinary explicitly selected tool name.
 succeeded(&profile_request("tool_profile_create",&collection,json!({"name":"default","document":document})));
 succeeded(&profile_request("tool_profile_delete",&collection,json!({"name":"default"})));
}

#[test]
fn explicit_v1_migration_preserves_settings_and_backup_and_never_overwrites(){
 let dir=tempfile::tempdir().unwrap();let runtime=dir.path().join("personal.json");let tools=dir.path().join("tools");
 let mut legacy:Value=serde_json::from_slice(include_bytes!("fixtures/runtime.json")).unwrap();
 let selection:Value=serde_json::from_slice(include_bytes!("fixtures/tools.json")).unwrap();
 for (key,value) in selection.as_object().unwrap(){legacy["execution"][key]=value.clone();}
 legacy["metadata"]=json!({"description":"Keep this","created_at_ms":7});
 let bytes=serde_json::to_vec(&legacy).unwrap();std::fs::write(&runtime,&bytes).unwrap();
 assert!(!invoke(&profile_request("profile_get",dir.path(),json!({"name":"personal"}))).status.success(),"normal loading must reject embedded tool selections");
 let migrate=||Command::new(env!("CARGO_BIN_EXE_mrc-setup")).arg("migrate-runtime-tools").arg(&runtime).arg("--tool-directory").arg(&tools).args(["--tool-name","development"]).output().unwrap();
 std::fs::create_dir(&tools).unwrap();std::fs::write(tools.join("development.json"),b"existing").unwrap();
 assert!(!migrate().status.success());assert_eq!(std::fs::read(&runtime).unwrap(),bytes);assert_eq!(std::fs::read(tools.join("development.json")).unwrap(),b"existing");
 std::fs::remove_file(tools.join("development.json")).unwrap();
 let out=migrate();assert!(out.status.success(),"{}",String::from_utf8_lossy(&out.stderr));
 let receipt:Value=serde_json::from_slice(&out.stdout).unwrap();assert_eq!(std::fs::read(receipt["backup"].as_str().unwrap()).unwrap(),bytes);
 let actual=succeeded(&profile_request("tool_profile_get",&tools,json!({"name":"development"})));assert_eq!(actual["definition"],selection);
 let saved=succeeded(&profile_request("profile_get",dir.path(),json!({"name":"personal"})));let mut expected=legacy;
 expected["execution"].as_object_mut().unwrap().remove("tool_binaries");expected["execution"].as_object_mut().unwrap().remove("tool_config");
 expected["tool_directory"]=json!(tools);expected["tool_profiles"]=json!([{"name":"development"}]);
 assert_eq!(saved["document"],expected);let saved_bytes=std::fs::read(&runtime).unwrap();assert!(!migrate().status.success());assert_eq!(std::fs::read(&runtime).unwrap(),saved_bytes);
}

#[test]
fn internal_default_tools_resolve_all_suite_executables_and_are_immutable(){
 use std::os::unix::fs::symlink;
 let dir=tempfile::tempdir().unwrap();let binaries=dir.path().join("bin");std::fs::create_dir(&binaries).unwrap();
 let names=["exec","files","git","git-apply","code","artifact","goal","inform","tmux"];
 let expected:Vec<_>=names.iter().map(|n|binaries.join(format!("mrc-tool-{n}"))).chain(
  ["mrc-run-scratch","mrc-goal-scratch","mrc-tool-compare"].map(|name|binaries.join(name))).collect();
 for path in &expected {symlink("/bin/true",path).unwrap();}
 let reference=json!({"builtin":"default-tools","tool_settings":"compiled-in","description":"internal"});
 let path=dir.path().join("default-tools.json");std::fs::write(&path,reference.to_string()).unwrap();let bytes=std::fs::read(&path).unwrap();
 let mut read=profile_request("tool_profile_get",dir.path(),json!({"name":"default-tools"}));
 read["config"]["builtin"]=json!({"host":"/host.sock","broker":"/broker.sock","goal_database":"/goals.sqlite","runtime_directory":dir.path()});
 let run=|request:&Value| {
  let mut child=Command::new(env!("CARGO_BIN_EXE_mrc-setup")).arg("invoke").env("PATH",&binaries).env("XDG_CONFIG_HOME",dir.path()).env("XDG_STATE_HOME",dir.path().join("state")).env("XDG_DATA_HOME",dir.path().join("data")).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
  writeln!(child.stdin.take().unwrap(),"{request}").unwrap();child.wait_with_output().unwrap()
 };
 let out=run(&read);assert!(out.status.success(),"{}",String::from_utf8_lossy(&out.stderr));let profile:Value=serde_json::from_slice(&out.stdout).unwrap();let profile=&profile["result"];
 assert_eq!(profile["document"],reference);
 assert_eq!(profile["definition"]["tool_binaries"],json!(expected));
 assert_eq!(profile["definition"]["tool_config"][binaries.join("mrc-tool-tmux").to_str().unwrap()],json!({"tmux":{}}));
 for name in ["host","broker","setup","runtime","queue"] {
  assert!(profile["definition"]["tool_config"].get(binaries.join(format!("mrc-tool-{name}")).to_str().unwrap()).is_none());
 }
 assert_eq!(std::fs::read(&path).unwrap(),bytes);assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(),2,"read creates no files");
 for request in [profile_request("tool_profile_create",dir.path(),json!({"name":"default-tools","document":{"tool_binaries":[],"tool_config":{}}})),profile_request("tool_profile_replace",dir.path(),json!({"name":"default-tools","expected_revision":profile["revision"],"document":{"tool_binaries":[],"tool_config":{}}})),profile_request("tool_profile_delete",dir.path(),json!({"name":"default-tools"}))] {
  assert_eq!(run(&request).status.code(),Some(2));assert_eq!(std::fs::read(&path).unwrap(),bytes);
 }
 let mut bad=reference.clone();bad["tool_binaries"]=json!([]);std::fs::write(&path,bad.to_string()).unwrap();assert_eq!(run(&read).status.code(),Some(2));
 let mut bad=reference.clone();bad["builtin"]=json!("unknown");std::fs::write(&path,bad.to_string()).unwrap();assert_eq!(run(&read).status.code(),Some(2));
 std::fs::write(&path,reference.to_string()).unwrap();std::fs::remove_file(binaries.join("mrc-tool-artifact")).unwrap();assert!(!run(&read).status.success(),"missing executable must not shrink the default set");
}
