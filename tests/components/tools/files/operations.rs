use protocol as error_test_wire;
#[path="../../../support/reports.rs"]
#[allow(dead_code)] mod error_test;
use serde_json::{Value,json};
use std::{fs,io::Write,os::unix::fs::{symlink,PermissionsExt},path::Path,process::{Command,Stdio}};
use mrc_wire_files::tool_files as wire;
use mrc_tool_files::{filesystem::{Filesystem,hash},patch};
const BIN:&str=env!("CARGO_BIN_EXE_mrc-tool-files");
fn request(root:&Path,op:&str,input:Value)->Value {
    json!({"protocol":"mrc-component","version":1,"trace_id":"00000000-0000-0000-0000-000000000001",
        "request_id":"files-test","operation":op,"input":input,"config":if op=="describe_tools"{json!({})}else{json!({"cwd":root})}})
}
fn call(root:&Path,op:&str,input:Value)->(i32,Value,Value) {
    call_with_home(root,op,input,None)
}
fn call_with_home(root:&Path,op:&str,input:Value,home:Option<&Path>)->(i32,Value,Value) {
    let req=request(root,op,input);
    assert!(jsonschema::validator_for(&wire::request_schema(op)).unwrap().is_valid(&req),"request schema {req}");
    let mut command=Command::new(BIN);
    if let Some(home)=home { command.env("HOME",home); }
    let mut child=command.env_remove("MRC_ERROR_SOCKET").env_remove("MRC_ERROR_UPSTREAM").arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    writeln!(child.stdin.take().unwrap(),"{req}").unwrap();
    let out=child.wait_with_output().unwrap();
    let product:Value=serde_json::from_slice(&out.stdout).unwrap_or_else(|_|panic!("stdout {:?}, stderr {:?}",out.stdout,String::from_utf8_lossy(&out.stderr)));
    let schema=wire::response_schema(op);
    let validator=jsonschema::validator_for(&schema).unwrap();
    assert!(validator.is_valid(&product),"product schema: {:?}\n{product}",validator.iter_errors(&product).map(|e|e.to_string()).collect::<Vec<_>>());
    assert_eq!(product["request_id"],"files-test");
    let error=if out.stderr.is_empty(){Value::Null}else{
        let headers=error_test::headers(&out.stderr);let record=headers.last().unwrap().clone();
        assert!(jsonschema::validator_for(&protocol::report::header_schema()).unwrap().is_valid(&record));record
    };
    (out.status.code().unwrap(),product["result"].clone(),error)
}
fn ok(root:&Path,op:&str,input:Value)->Value {
    let (code,result,error)=call(root,op,input);assert_eq!(code,0,"{error} {result}");assert!(error.is_null());result
}
fn fail(root:&Path,op:&str,input:Value,expected:&str)->Value {
    let (code,result,error)=call(root,op,input);
    assert_eq!(error["level"],"warning","{error}");
    assert_eq!(code,0,"{error} {result}");assert_eq!(error["disposition"],"observation");assert_eq!(error["code"],expected);assert!(error.get("outcome").is_none());
    assert_eq!(result["is_error"],true);assert_eq!(result["error"]["code"],expected);
    assert!(!result["error"]["message"].as_str().unwrap().is_empty());
    assert!(result["effects"]["applied"].as_array().unwrap().is_empty());result
}
#[test]
fn home_shorthand_reads_lists_and_mutates_on_execution_host() {
    let cwd=tempfile::tempdir().unwrap();
    let home=tempfile::tempdir().unwrap();
    fs::create_dir(home.path().join(".config")).unwrap();
    let invoke=|op,input| {
        let (code,result,error)=call_with_home(cwd.path(),op,input,Some(home.path()));
        assert_eq!(code,0,"{error} {result}");assert!(error.is_null(),"{error}");
        assert_ne!(result["is_error"],true,"{result}");result
    };
    invoke("write",json!({"path":"~/.config/note","content":"home contents\n"}));
    let read=invoke("read",json!({"path":"~/.config/note"}));
    assert_eq!(read["content"],"home contents\n");
    assert_eq!(read["path"],home.path().join(".config/note").to_str().unwrap());
    let listing=invoke("list_dir",json!({"path":"~/.config/"}));
    assert_eq!(listing["entries"].as_array().unwrap().len(),1);
    invoke("edit",json!({"path":"~/.config/note","old_text":"home","new_text":"updated"}));
    assert_eq!(fs::read_to_string(home.path().join(".config/note")).unwrap(),"updated contents\n");
    assert!(fs::read_dir(cwd.path()).unwrap().next().is_none());
}
#[test]
fn all_tools_discover_and_read_write_edit_preserve_exact_bytes() {
    let d=tempfile::tempdir().unwrap();let p=d.path();
    let descriptions=ok(p,"describe_tools",json!({}));assert_eq!(descriptions["tools"].as_array().unwrap().len(),9);
    let text="\u{feff}first\r\nsecond\r\nlast";
    let created=ok(p,"write",json!({"path":"note.txt","content":text}));
    assert_eq!(created["applied"][0]["sha256"],hash(text));
    let first=ok(p,"read",json!({"path":"note.txt","limit":1}));
    assert_eq!(first["content"],"\u{feff}first\r\n");assert_eq!(first["sha256"],hash(text));assert_eq!(first["next_offset"],2);
    let last=ok(p,"read",json!({"path":"note.txt","offset":3}));assert_eq!(last["content"],"last");assert_eq!(last["eof"],true);
    let past=ok(p,"read",json!({"path":"note.txt","offset":90}));assert_eq!(past["content"],"");
    fail(p,"write",json!({"path":"note.txt","content":"wrong"}),"file_exists");
    fail(p,"write",json!({"path":"note.txt","content":"wrong","mode":"replace","expected_sha256":hash("stale")}),"file_changed");
    ok(p,"edit",json!({"path":"note.txt","old_text":"second","new_text":"changed","expected_sha256":hash(text)}));
    assert_eq!(fs::read_to_string(p.join("note.txt")).unwrap(),text.replace("second","changed"));
    fail(p,"edit",json!({"path":"note.txt","old_text":"absent","new_text":"x"}),"edit_not_found");
    fs::write(p.join("overlap"),"aaa").unwrap();
    fail(p,"edit",json!({"path":"overlap","old_text":"aa","new_text":"x"}),"edit_ambiguous");
    let receipt=ok(p,"edit",json!({"path":"overlap","old_text":"aaa","new_text":"aaa"}));assert_eq!(receipt["unchanged"].as_array().unwrap().len(),1);
    ok(p,"write",json!({"path":"empty","content":""}));let r=ok(p,"read",json!({"path":"empty"}));assert_eq!(r["total_lines"],0);
}
#[test]
fn mutations_reject_unsafe_targets_and_preserve_modes() {
    let d=tempfile::tempdir().unwrap();let p=d.path();
    fs::write(p.join("source"),"original").unwrap();
    fs::set_permissions(p.join("source"),fs::Permissions::from_mode(0o751)).unwrap();
    ok(p,"write",json!({"path":"source","content":"replacement","mode":"replace","expected_sha256":hash("original")}));
    assert_eq!(fs::metadata(p.join("source")).unwrap().permissions().mode()&0o777,0o751);
    symlink("source",p.join("link")).unwrap();
    assert_eq!(ok(p,"read",json!({"path":"link"}))["content"],"replacement");
    fail(p,"edit",json!({"path":"link","old_text":"replacement","new_text":"bad"}),"unsupported_file_type");
    fs::hard_link(p.join("source"),p.join("hard")).unwrap();
    fail(p,"edit",json!({"path":"source","old_text":"replacement","new_text":"bad"}),"unsupported_file_type");
    fail(p,"write",json!({"path":"missing/child","content":"bad"}),"file_not_found");
    assert!(!p.join("missing").exists());
    fs::remove_file(p.join("hard")).unwrap();
    fs::set_permissions(p.join("source"),fs::Permissions::from_mode(0o4751)).unwrap();
    fail(p,"edit",json!({"path":"source","old_text":"replacement","new_text":"bad"}),"unsupported_file_type");
    fs::write(p.join("binary"),[0xff,0xfe]).unwrap();fail(p,"read",json!({"path":"binary"}),"invalid_text");
    fs::write(p.join("long"),"x".repeat(wire::MAX_READ_BYTES+1)).unwrap();fail(p,"read",json!({"path":"long"}),"output_limit");
    assert!(fs::read_dir(p).unwrap().all(|e|!e.unwrap().file_name().to_string_lossy().starts_with(".mrc-files-")));
}
#[test]
fn patch_preflights_all_targets_and_preserves_bom_newlines() {
    let d=tempfile::tempdir().unwrap();let p=d.path();
    let text="\u{feff}head\r\nold\r\nend\r\n";fs::write(p.join("source"),text).unwrap();
    let bad="*** Begin Patch\n*** Add File: new\n+created\n*** Update File: source\n@@\n-missing\n+changed\n*** End Patch";
    fail(p,"apply_patch",json!({"input":bad}),"invalid_patch");assert!(!p.join("new").exists());assert_eq!(fs::read_to_string(p.join("source")).unwrap(),text);
    let patch="*** Begin Patch\n*** Add File: new\n+created\n*** Update File: source\n*** Move to: moved\n@@\n-old\n+changed\n*** End Patch";
    let receipt=ok(p,"apply_patch",json!({"input":patch,"expected":[{"path":"source","sha256":hash(text)}]}));
    assert_eq!(receipt["moves"],json!([{"from":p.join("source"),"to":p.join("moved")}]));
    assert_eq!(receipt["applied"].as_array().unwrap().len(),3);assert!(!p.join("source").exists());
    assert_eq!(fs::read_to_string(p.join("moved")).unwrap(),text.replace("old","changed"));
    let delete="*** Begin Patch\n*** Delete File: new\n*** End Patch";
    fail(p,"apply_patch",json!({"input":delete}),"invalid_patch");
    ok(p,"apply_patch",json!({"input":delete,"expected":[{"path":"new","sha256":hash("created\n")}]}));assert!(!p.join("new").exists());
    let alias="*** Begin Patch\n*** Add File: clash\n+one\n*** Add File: ./clash\n+two\n*** End Patch";
    fail(p,"apply_patch",json!({"input":alias}),"invalid_patch");assert!(!p.join("clash").exists());
}
#[test]
fn patch_exact_selection_handles_eof_blank_lines_and_rejects_ambiguity() {
    fn next(original:&str,body:&str)->Result<String,mrc_tool_files::error::Error>{
        let patch=format!("*** Begin Patch\n*** Update File: f\n{body}\n*** End Patch");
        match &patch::parse(&patch).unwrap()[0] {patch::Change::Update{hunks,..}=>patch::update(original,hunks,&||false),_=>unreachable!()}
    }
    assert_eq!(next("\n","@@\n-\n+filled").unwrap(),"filled\n");
    assert_eq!(next("first\nlast","@@\n+tail\n*** End of File").unwrap(),"first\nlast\ntail");
    assert_eq!(next("first\nlast\n","@@ first\n+middle").unwrap(),"first\nmiddle\nlast\n");
    assert!(next("same\nsame\n","@@\n-same\n+new").is_err());
    assert!(next("x\r\ny\n","@@\n-x\n+new").is_err());
    assert!(next("x\n","@@\n+new").is_err());
    assert!(next("x\ny\n","@@\n-x\n+z\n*** End of File").is_err());
    assert!(patch::parse("*** Begin Patch\n*** End Patch").is_err());
}
#[test]
fn patch_rejections_preserve_reason_and_location_in_result_and_report() {
    let d=tempfile::tempdir().unwrap();let p=d.path();
    for (original,body,reason,line) in [
        ("one\n", "@@\n-missing-secret\n+new", "Exact hunk was not found",4),
        ("same\nsame\n", "@@\n-same\n+new", "Exact hunk matches multiple",4),
        ("one\n", "@@ missing-secret\n+new", "Exact anchor was not found",4),
        ("same\nsame\n", "@@ same\n+new", "Exact anchor matches multiple",4),
        ("one\n", "@@\n+new", "Insertion-only hunk requires",4),
        ("one\ntwo\n", "@@\n-one\n+new\n*** End of File", "does not end at the target's end",4),
        ("one\n", "@@\ninvalid-secret", "Hunk lines must start",5),
    ] {
        fs::write(p.join("source"),original).unwrap();
        // An earlier add is preflighted but must not be published on rejection.
        let input=format!("*** Begin Patch\n*** Add File: new\n+created\n*** Update File: source\n{body}\n*** End Patch");
        let (code,result,report)=call(p,"apply_patch",json!({"input":input}));
        assert_eq!(code,0);assert_eq!(result["is_error"],true);assert_eq!(report["code"],"invalid_patch");
        let message=result["error"]["message"].as_str().unwrap();
        assert!(message.contains(reason),"{message}");assert!(message.contains("source"));
        assert!(message.contains("hunk 1"));assert!(message.contains(&format!("patch line {}",line+1)));
        assert_eq!(report["facts"]["patch_line"],line+1);assert_eq!(report["facts"]["hunk"],1);
        assert_eq!(report["facts"]["path"],"source");
        assert!(report["facts"]["patch_reason"].as_str().unwrap().contains(reason));
        assert!(!message.contains("secret"));assert!(!report.to_string().contains("secret"));
        assert!(result["effects"]["applied"].as_array().unwrap().is_empty());
        assert!(!p.join("new").exists());assert_eq!(fs::read_to_string(p.join("source")).unwrap(),original);
    }
    fs::write(p.join("source"),"one\r\ntwo\n").unwrap();
    let result=fail(p,"apply_patch",json!({"input":"*** Begin Patch\n*** Update File: source\n@@\n-one\n+new\n*** End Patch"}),"invalid_patch");
    assert!(result["error"]["message"].as_str().unwrap().contains("mixed or unsupported line endings"));
}
#[test]
fn cancellation_reports_partial_move_without_deleting_source() {
    let d=tempfile::tempdir().unwrap();let p=d.path();fs::write(p.join("source"),"old\n").unwrap();
    // Cancellation arrives only after the destination has actually been published.
    let stop=||p.join("destination").exists();
    let fs=Filesystem::new(&wire::Config{cwd:wire::FilePath(p.to_str().unwrap().into())},&stop).unwrap();
    let input=wire::PatchInput{input:"*** Begin Patch\n*** Update File: source\n*** Move to: destination\n@@\n-old\n+new\n*** End Patch".into(),expected:vec![]};
    let e=patch::apply(&fs,input).unwrap_err();assert_eq!(e.code,protocol::message::ErrorCode::Cancelled);assert!(!e.uncertain);
    assert!(e.effects.moves.is_empty());
    assert_eq!(e.effects.applied.len(),1);assert_eq!(e.effects.unapplied.len(),1);
    assert_eq!(std::fs::read_to_string(p.join("source")).unwrap(),"old\n");assert_eq!(std::fs::read_to_string(p.join("destination")).unwrap(),"new\n");
    assert_eq!(std::fs::read_dir(p).unwrap().count(),2);
}
#[test]
fn directory_views_preserve_selection_order_kinds_and_scan_evidence() {
    let d=tempfile::tempdir().unwrap();
    let root=d.path();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("src/å.rs"),"test").unwrap();
    fs::write(root.join(".hidden"),"dot").unwrap();
    symlink("src",root.join("link")).unwrap();
    for (op,mut input) in [
        ("list_dir",json!({"path":".","depth":1})),
        ("find_files",json!({"path":".","pattern":"*","include_directories":true})),
    ] {
        let compact=ok(root,op,input.clone());
        assert_eq!(compact["entries"],json!([
            {"relative_path":".hidden","kind":"file"},
            {"relative_path":"link","kind":"symlink"},
            {"relative_path":"src","kind":"directory"},
            {"relative_path":"src/å.rs","kind":"file"}
        ]));
        input["detailed"]=json!(true);
        let full=ok(root,op,input.clone());
        assert_eq!(compact["root"],full["root"]);
        assert_eq!(compact["scan"],full["scan"]);
        assert_eq!(full["entries"].as_array().unwrap().len(),4);
        for (i,e) in full["entries"].as_array().unwrap().iter().enumerate() {
            let short=&compact["entries"][i];
            assert_eq!(e["relative_path"],short["relative_path"]);
            assert_eq!(e["metadata"]["kind"],short["kind"]);
            assert_eq!(e["path"],json!(Path::new(full["root"].as_str().unwrap()).join(short["relative_path"].as_str().unwrap())));
        }
        assert_eq!(full["entries"][3]["metadata"]["bytes"],4);
        input["limit"]=json!(1);
        input["include_hidden"]=json!(false);
        let limited=ok(root,op,input.clone());
        input["detailed"]=json!(false);
        let brief=ok(root,op,input);
        assert_eq!(brief["scan"],limited["scan"]);
        assert_eq!(brief["scan"]["truncated"],true);
        assert_eq!(brief["scan"]["skipped"]["hidden"],1);
        assert_eq!(brief["entries"],json!([{"relative_path":"link","kind":"symlink"}]));
    }
    // Both representations of an empty directory serialize as an empty list.
    fs::create_dir(root.join("empty")).unwrap();
    for detailed in [false,true] {
        let empty=ok(root,"list_dir",json!({"path":"empty","detailed":detailed}));
        assert_eq!(empty["entries"],json!([]));
    }
}
#[test]
fn discovery_is_bounded_literal_and_reports_skips_with_original_unicode_columns() {
    let d=tempfile::tempdir().unwrap();let p=d.path();
    fs::create_dir(p.join("nested")).unwrap();fs::write(p.join("nested/a.rs"),"éİx needle\nneedle.*\n").unwrap();
    fs::write(p.join(".hidden"),"needle").unwrap();fs::write(p.join("binary"),b"needle\0").unwrap();fs::write(p.join("invalid"),[0xff]).unwrap();
    symlink(p,p.join("nested/loop")).unwrap();
    let entries=ok(p,"list_dir",json!({"path":".","depth":2}));assert_eq!(entries["entries"].as_array().unwrap().len(),6);assert_eq!(entries["scan"]["truncated"],false);
    let limited=ok(p,"list_dir",json!({"path":".","limit":1}));assert_eq!(limited["entries"].as_array().unwrap().len(),1);assert_eq!(limited["scan"]["truncated"],true);
    let found=ok(p,"find_files",json!({"path":".","pattern":"**/*.rs"}));assert_eq!(found["entries"].as_array().unwrap().len(),1);
    let results=ok(p,"search_text",json!({"path":".","query":"needle","include_hidden":false}));assert_eq!(results["matches"].as_array().unwrap().len(),2);
    assert_eq!(results["matches"][0]["column"],5);assert_eq!(results["scan"]["skipped"]["binary"],1);assert_eq!(results["scan"]["skipped"]["invalid_utf8"],1);
    let lower=ok(p,"search_text",json!({"path":".","query":"X","case_sensitive":false,"include":["*.rs"]}));assert_eq!(lower["matches"][0]["column"],3);
    let literal=ok(p,"search_text",json!({"path":".","query":".*"}));assert_eq!(literal["matches"].as_array().unwrap().len(),1);
    let link=ok(p,"file_info",json!({"path":"nested/loop","follow_symlinks":true}));assert_eq!(link["metadata"]["kind"],"symlink");assert_eq!(link["target"]["kind"],"directory");
    fail(p,"find_files",json!({"path":"missing","pattern":"*"}),"file_not_found");
}
#[test]
fn search_accepts_explicit_files_with_filters_limits_and_existing_safety_checks() {
    let d=tempfile::tempdir().unwrap();let p=d.path();
    fs::write(p.join(".note.rs"),"éİx needle\r\nneedle needle\n").unwrap();
    fs::write(p.join("other.rs"),"needle").unwrap();
    let file=p.join(".note.rs");
    for path in [json!(".note.rs"),json!(file)] {
        let result=ok(p,"search_text",json!({"path":path,"query":"needle","include_hidden":false,"include":["*.rs"]}));
        assert_eq!(result["roots"],json!([file]));assert_eq!(result["files_searched"],1);
        assert_eq!(result["scan"]["visited"],1);assert_eq!(result["scan"]["truncated"],false);
        assert_eq!(result["matches"].as_array().unwrap().len(),3);
        assert_eq!(result["matches"][0]["path"],json!(file));
        assert_eq!(result["matches"][0]["line"],1);assert_eq!(result["matches"][0]["column"],5);
    }
    let lower=ok(p,"search_text",json!({"path":file,"query":"X","case_sensitive":false}));
    assert_eq!(lower["matches"][0]["column"],3);
    let limited=ok(p,"search_text",json!({"path":file,"query":"needle","limit":1}));
    assert_eq!(limited["matches"].as_array().unwrap().len(),1);assert_eq!(limited["scan"]["truncated"],true);
    for filter in [json!({"include":["*.txt"]}),json!({"exclude":["*.rs"]})] {
        let mut input=json!({"path":file,"query":"needle"});
        input.as_object_mut().unwrap().extend(filter.as_object().unwrap().clone());
        let result=ok(p,"search_text",input);
        assert_eq!(result["files_searched"],0);assert_eq!(result["scan"]["skipped"]["filtered"],1);
    }
    fs::write(p.join("binary"),b"needle\0").unwrap();fs::write(p.join("invalid"),[0xff]).unwrap();
    for (name,reason) in [("binary","binary"),("invalid","invalid_utf8")] {
        let result=ok(p,"search_text",json!({"path":name,"query":"needle"}));
        assert_eq!(result["files_searched"],0);assert_eq!(result["scan"]["skipped"][reason],1);
    }
    symlink(&file,p.join("link")).unwrap();
    fail(p,"search_text",json!({"path":"link","query":"needle"}),"unsupported_file_type");
    fail(p,"search_text",json!({"path":"missing","query":"needle"}),"file_not_found");
}
#[test]
fn glob_dialect_matches_paths_without_shell_or_regex_interpretation() {
    use mrc_tool_files::discovery::Glob;
    for (pattern,path,yes) in [("*.rs","a/b.rs",true),("a/*.rs","a/b/c.rs",false),("a/**/c.rs","a/c.rs",true),
        ("a/**/c.rs","a/b/d/c.rs",true),("a/**","a/b/c",true),("?.rs","é.rs",true),("[ab].rs","a.rs",false)] {
        assert_eq!(Glob::new(pattern).matches(path),yes,"{pattern} {path}");
    }
}

#[test]
fn regex_context_is_merged_and_multiple_roots_are_deduplicated() {
    let d = tempfile::tempdir().unwrap(); let p = d.path();
    fs::write(p.join("one.rs"), "head\nfn alpha() {}\nfn beta() {}\nend\n").unwrap();
    fs::write(p.join("two.rs"), "fn gamma() {}\n").unwrap();
    let result = ok(p, "search_text", json!({"paths":["one.rs",".","two.rs"],
        "query":"^fn (alpha|beta|gamma)\\b", "mode":"regex", "before_context":1,"after_context":1}));
    assert_eq!(result["matches"].as_array().unwrap().len(), 3);
    assert_eq!(result["files_searched"], 2);
    assert_eq!(result["context"].as_array().unwrap().len(), 2);
    assert_eq!(result["context"][0]["start_line"], 1);
    assert_eq!(result["context"][0]["lines"].as_array().unwrap().len(), 4);
    let limited = ok(p, "search_text", json!({"paths":["one.rs","two.rs"],
        "query":"^fn", "mode":"regex", "limit":1,"after_context":1}));
    assert_eq!(limited["matches"].as_array().unwrap().len(), 1);
    assert_eq!(limited["scan"]["truncated"], true);
    fail(p,"search_text",json!({"path":"one.rs","query":"(","mode":"regex"}),"invalid_request");
    let literal = ok(p, "search_text", json!({"path":"one.rs","query":"^fn"}));
    assert!(literal["matches"].as_array().unwrap().is_empty());
}

#[test]
fn search_exclusions_prune_subtrees_before_the_traversal_budget_is_spent() {
    let d = tempfile::tempdir().unwrap(); let p = d.path();
    fs::create_dir_all(p.join("a/target")).unwrap();
    fs::create_dir_all(p.join("b/nested/target")).unwrap();
    // If traversal enters this excluded directory, the entry budget is exhausted.
    for i in 0..=wire::MAX_VISITS {
        fs::write(p.join("a/target").join(i.to_string()), "").unwrap();
    }
    fs::write(p.join("a/main.rs"), "needle\n").unwrap();
    fs::write(p.join("b/nested/main.rs"), "needle\n").unwrap();
    fs::write(p.join("b/nested/target/hidden.rs"), "needle\n").unwrap();
    for exclude in [json!(["target"]), json!(["**/target/**"]), json!(["target/**","nested/target/**"])] {
        let result = ok(p, "search_text", json!({"paths":["a","b"], "query":"needle",
            "include":["*.rs"], "exclude":exclude}));
        assert_eq!(result["matches"].as_array().unwrap().len(), 2);
        assert_eq!(result["files_searched"], 2);
        assert_eq!(result["scan"]["skipped"]["excluded_directory"], 2);
        assert_eq!(result["scan"]["truncated"], false);
        assert!(result["scan"]["visited"].as_u64().unwrap() < 10);
    }
}

#[test]
fn files_only_search_counts_files_not_occurrences_and_deduplicates_roots() {
    let d = tempfile::tempdir().unwrap(); let p = d.path();
    fs::write(p.join("one.rs"), "needle needle\n".repeat(150)).unwrap();
    fs::write(p.join("two.rs"), "Needle\n").unwrap();
    fs::write(p.join("three.rs"), "no match\n").unwrap();
    for (mode, query) in [("literal", "needle"), ("regex", "^needle")] {
        let result = ok(p, "search_text", json!({"paths":["one.rs",".","two.rs"],
            "query":query, "mode":mode, "case_sensitive":false, "result_mode":"files", "limit":2}));
        // Paths retain the first admitted root's spelling; canonicalization
        // deduplicates files without rewriting paths returned to the caller.
        assert_eq!(result["files"], json!([p.join("one.rs"),p.join("./two.rs")]));
        assert_eq!(result["matches"], json!([]));
        assert_eq!(result["context"], json!([]));
        assert_eq!(result["files_searched"], 3);
        assert_eq!(result["scan"]["truncated"], false);
    }
    let result = ok(p, "search_text", json!({"path":".","query":"absent", "result_mode":"files"}));
    assert_eq!(result["files"], json!([]));
    assert_eq!(result["scan"]["truncated"], false);
    let result = ok(p, "search_text", json!({"path":"two.rs","query":"^", "mode":"regex", "result_mode":"files"}));
    assert_eq!(result["files"], json!([p.join("two.rs")]));
}

#[test]
fn files_only_search_limits_are_shared_and_safety_filters_still_apply() {
    let d = tempfile::tempdir().unwrap(); let p = d.path();
    for name in ["one.rs","two.rs","three.rs"] {fs::write(p.join(name), "needle\n").unwrap();}
    let result = ok(p, "search_text", json!({"paths":["one.rs","two.rs","three.rs"],
        "query":"needle", "result_mode":"files", "limit":1}));
    assert_eq!(result["files"], json!([p.join("one.rs")]));
    assert_eq!(result["files_searched"], 2);
    assert_eq!(result["scan"]["truncated"], true);
    fs::write(p.join("binary.rs"), b"needle\0").unwrap();
    fs::write(p.join("invalid.rs"), b"needle\xff").unwrap();
    symlink("one.rs", p.join("link.rs")).unwrap();
    let result = ok(p, "search_text", json!({"path":".", "query":"needle",
        "result_mode":"files", "include":["*.rs"], "exclude":["two.rs"]}));
    assert_eq!(result["files"], json!([p.join("./one.rs"),p.join("./three.rs")]));
    let occurrences = ok(p, "search_text", json!({"path":".", "query":"needle",
        "include":["*.rs"], "exclude":["two.rs"]}));
    let paths: Vec<_> = occurrences["matches"].as_array().unwrap().iter()
        .map(|m| m["path"].clone()).collect();
    assert_eq!(result["files"], json!(paths));
    assert_eq!(result["scan"]["skipped"]["binary"], 1);
    assert_eq!(result["scan"]["skipped"]["invalid_utf8"], 1);
    assert_eq!(result["scan"]["skipped"]["non_regular"], 1);
    assert_eq!(result["scan"]["skipped"]["filtered"], 1);
    assert_eq!(result["scan"]["truncated"], false);
}

#[test]
fn regex_unicode_zero_width_and_context_budget_are_explicit() {
    let d = tempfile::tempdir().unwrap(); let p = d.path();
    fs::write(p.join("unicode"), "éΣς\n").unwrap();
    let result = ok(p, "search_text", json!({"path":"unicode","query":"σ", "mode":"regex","case_sensitive":false}));
    assert_eq!(result["matches"][0]["column"], 2);
    assert_eq!(result["matches"][1]["column"], 3);
    let zero = ok(p, "search_text", json!({"path":"unicode","query":"$", "mode":"regex"}));
    assert_eq!(zero["matches"][0]["column"], 4);
    fs::write(p.join("large"), format!("{}\n", "x".repeat(4096)).repeat(200)).unwrap();
    let result = ok(p, "search_text", json!({"path":"large","query":"^", "mode":"regex",
        "before_context":20,"after_context":20}));
    assert_eq!(result["scan"]["truncated"], true);
    assert!(result["scan"]["skipped"]["context_output_limit"].as_u64().unwrap() > 0);
}

#[test]
fn search_roots_and_context_bounds_are_validated() {
    let d = tempfile::tempdir().unwrap(); let p = d.path();
    for input in [json!({"query":"x"}),json!({"paths":[],"query":"x"}),
        json!({"path":".","paths":["."],"query":"x"}),
        json!({"path":".","query":"x","before_context":21})] {
        assert!(wire::Request::parse(request(p,"search_text",input)).is_err());
    }
    fail(p,"search_text",json!({"paths":[".","missing"],"query":"x"}),"file_not_found");
}

#[test]
fn tail_reads_large_logs_without_whole_file_hash_and_preserves_source_bytes() {
    let d = tempfile::tempdir().unwrap(); let p = d.path();
    let text = format!("{}last\r\n終わり", "earlier\n".repeat(400_000));
    fs::write(p.join("build.log"), &text).unwrap();
    let result = ok(p,"read_tail",json!({"path":"build.log","limit":2}));
    assert_eq!(result["content"], "last\r\n終わり");
    assert_eq!(result["end_byte"], text.len());
    let start = result["start_byte"].as_u64().unwrap() as usize;
    assert_eq!(&text[start..], result["content"].as_str().unwrap());
    assert_eq!(result["leading_line_partial"], false);
    assert_eq!(result["prefix_omitted"], true);
    assert!(result.get("sha256").is_none());
}

#[test]
fn tail_byte_windows_empty_files_and_invalid_text() {
    let d = tempfile::tempdir().unwrap(); let p = d.path();
    fs::write(p.join("log"), "abc\néé\nlast").unwrap();
    let r = ok(p,"read_tail",json!({"path":"log","max_bytes":8}));
    assert_eq!(r["content"], "é\nlast");
    assert_eq!(r["leading_line_partial"], true);
    assert_eq!(r["start_byte"], 6);
    let r = ok(p,"read_tail",json!({"path":"log","max_bytes":8,"limit":1}));
    assert_eq!(r["content"], "last"); assert_eq!(r["leading_line_partial"], false);
    fs::write(p.join("empty"), "").unwrap();
    let r = ok(p,"read_tail",json!({"path":"empty"}));
    assert_eq!(r["content"], ""); assert_eq!(r["lines_returned"], 0);
    fs::write(p.join("bad"), [0x80,b'a']).unwrap();
    fail(p,"read_tail",json!({"path":"bad"}),"invalid_text");
    fs::write(p.join("bad"), [0xff]).unwrap();
    fail(p,"read_tail",json!({"path":"bad"}),"invalid_text");
    fail(p,"read_tail",json!({"path":"."}),"unsupported_file_type");
    fs::write(p.join("log"), "\n\n").unwrap();
    assert_eq!(ok(p,"read_tail",json!({"path":"log","limit":1}))["content"], "\n");
}
