use protocol::interfaces::tool_code as api;
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    process::{Command, Stdio},
};
const BIN: &str = env!("CARGO_BIN_EXE_mrc-tool-code");
fn request(op: &str, input: Value, cwd: &std::path::Path) -> Value {
    json!({"protocol":"mrc-component","version":1,"trace_id":"550e8400-e29b-41d4-a716-446655440000","operation":op,"input":input,"config":if op=="describe_tools" {json!({})} else {json!({"cwd":cwd})}})
}
fn raw(req: &str) -> std::process::Output {
    let mut child = Command::new(BIN)
        .arg("invoke")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(child.stdin.take().unwrap(), "{req}").unwrap();
    child.wait_with_output().unwrap()
}
fn call(op: &str, input: Value, cwd: &std::path::Path) -> Value {
    let req = request(op, input, cwd);
    assert!(
        jsonschema::validator_for(&api::request_schema(op))
            .unwrap()
            .is_valid(&req),
        "{req}"
    );
    let out = raw(&req.to_string());
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let product: Value = serde_json::from_slice(&out.stdout).unwrap();
    let schema = jsonschema::validator_for(&api::response_schema(op)).unwrap();
    assert!(
        schema.is_valid(&product),
        "{}",
        schema
            .iter_errors(&product)
            .map(|e| e.to_string())
            .collect::<Vec<_>>()
            .join("\n")
    );
    product["result"].clone()
}
fn fixture(s: &str) -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    fs::write(d.path().join("lib.rs"), s).unwrap();
    d
}
fn names(v: &Value) -> Vec<&str> {
    v["files"][0]["declarations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["name"].as_str().unwrap())
        .collect()
}
#[test]
fn outline_scopes_signatures_children_and_expansion() {
    let d = fixture(
        "pub mod m { pub struct S { pub x: u32 } impl S { pub fn f(&self) {} } } fn top() {}\n",
    );
    let r = call("code_outline", json!({"path":"lib.rs"}), d.path());
    assert_eq!(names(&r), ["m", "top"]);
    assert_eq!(r["files"][0]["declarations"][0]["children"], 2);
    let r = call(
        "code_outline",
        json!({"path":"lib.rs","selector":{"by":"name","name":"m"},"depth":2}),
        d.path(),
    );
    assert_eq!(names(&r), ["S", "x", "impl S", "f"]);
    assert_eq!(
        r["files"][0]["declarations"][3]["scope"],
        json!(["m", "impl S"])
    );
    assert_eq!(
        r["files"][0]["declarations"][3]["signature"],
        "pub fn f(&self)"
    );
}
#[test]
fn read_complete_unicode_docs_and_attributes() {
    let s = "// ordinary comment\n/// docs é\n#[cfg(test)]\npub fn café() { let x = \"}\"; }\n";
    let d = fixture(s);
    let input = json!({"path":"lib.rs","selector":{"by":"name","name":"café"}});
    let r = call("code_read_item", input.clone(), d.path());
    assert_eq!(
        r["files"][0]["source"],
        s[s.find("///").unwrap()..].trim_end()
    );
    let mut a = input;
    a["include_attached"] = false.into();
    let r = call("code_read_item", a, d.path());
    assert_eq!(r["files"][0]["source"], "pub fn café() { let x = \"}\"; }");
}
#[test]
fn ambiguity_and_position_selection() {
    let s = "mod a { fn f() {} } mod b { fn f() {} }";
    let d = fixture(s);
    let r = call(
        "code_read_item",
        json!({"path":"lib.rs","selector":{"by":"name","name":"f"}}),
        d.path(),
    );
    assert_eq!(r["files"][0]["selection"], "ambiguous");
    assert_eq!(names(&r), ["f", "f"]);
    assert!(r["files"][0]["source"].is_null());
    let r = call(
        "code_read_item",
        json!({"path":"lib.rs","selector":{"by":"name","name":"f","scope":["b"]}}),
        d.path(),
    );
    assert_eq!(r["files"][0]["declarations"][0]["scope"], json!(["b"]));
    let r = call(
        "code_read_item",
        json!({"path":"lib.rs","selector":{"by":"byte","offset":s.rfind("f()").unwrap()}}),
        d.path(),
    );
    assert_eq!(names(&r), ["f"]);
    assert_eq!(r["files"][0]["declarations"][0]["scope"], json!(["b"]));
}
#[test]
fn freshness_movement_and_expected_version() {
    let d = fixture("fn old() {}\n");
    let path = d.path().join("lib.rs");
    let first = call("code_outline", json!({"path":"lib.rs"}), d.path());
    fs::write(&path, "\n\nfn new() {}\n").unwrap();
    let second = call("code_outline", json!({"path":"lib.rs"}), d.path());
    assert_eq!(names(&second), ["new"]);
    assert_eq!(
        second["files"][0]["declarations"][0]["range"]["start_line"],
        3
    );
    assert_ne!(first["files"][0]["sha256"], second["files"][0]["sha256"]);
    let r = call(
        "code_read_item",
        json!({"path":"lib.rs","selector":{"by":"name","name":"new"},"expected_sha256":first["files"][0]["sha256"]}),
        d.path(),
    );
    assert_eq!(r["files"][0]["selection"], "stale");
    assert!(r["files"][0]["source"].is_null());
    fs::rename(path, d.path().join("moved.rs")).unwrap();
    let r = call(
        "code_find_declarations",
        json!({"paths":["."],"name":"new"}),
        d.path(),
    );
    assert!(
        r["files"][0]["path"]
            .as_str()
            .unwrap()
            .ends_with("moved.rs")
    );
    fs::remove_file(d.path().join("moved.rs")).unwrap();
    let r = call(
        "code_find_declarations",
        json!({"paths":["."],"name":"new"}),
        d.path(),
    );
    assert_eq!(r["files"], json!([]));
}
#[test]
fn declaration_search_filters_literals_and_deduplicates_roots() {
    let d = fixture("// fn fake() {}\nfn actual() { let s = \"fn fake() {}\"; }\nstruct actual;\n");
    let r = call(
        "code_find_declarations",
        json!({"paths":[".","lib.rs"],"name":"actual","kind":"function"}),
        d.path(),
    );
    assert_eq!(r["files"].as_array().unwrap().len(), 1);
    assert_eq!(names(&r), ["actual"]);
    let r = call(
        "code_find_declarations",
        json!({"paths":["."],"name":"fake"}),
        d.path(),
    );
    assert_eq!(r["files"], json!([]));
    let r = call(
        "code_find_declarations",
        json!({"paths":["."],"name":"act","substring":true}),
        d.path(),
    );
    assert_eq!(names(&r), ["actual", "actual"]);
}
#[test]
fn grammar_coverage_and_no_macro_expansion_or_cfg_evaluation() {
    let d = fixture(
        "trait T { type A; fn req(&self); const C: u32; } enum E { A, B { x: u8 } } type Alias = E; static S:u8=0; const C:u8=1; macro_rules! make { () => { fn hidden() {} }; } make!(); #[cfg(any())] fn disabled() {}\n",
    );
    let r = call("code_outline", json!({"path":"lib.rs","depth":3}), d.path());
    let ns = names(&r);
    for n in [
        "T", "A", "req", "C", "E", "B", "x", "Alias", "S", "make", "disabled",
    ] {
        assert!(ns.contains(&n), "{n}: {ns:?}");
    }
    assert!(!ns.contains(&"hidden"));
    assert_eq!(r["files"][0]["parse_has_error"], false);
}
#[test]
fn parse_errors_and_missing_selections_are_visible() {
    let d = fixture("fn broken( {\n");
    let r = call("code_outline", json!({"path":"lib.rs"}), d.path());
    assert_eq!(r["files"][0]["parse_has_error"], true);
    assert_eq!(r["result_complete"], false);
    let r = call(
        "code_read_item",
        json!({"path":"lib.rs","selector":{"by":"name","name":"absent"}}),
        d.path(),
    );
    assert_eq!(r["files"][0]["selection"], "not_found");
}
#[test]
fn oversized_items_signatures_and_result_limits() {
    let d = fixture(&format!(
        "fn huge() {{ /*{}*/ }}\nfn other() {{}}",
        "x".repeat(270000)
    ));
    let r = call(
        "code_read_item",
        json!({"path":"lib.rs","selector":{"by":"name","name":"huge"}}),
        d.path(),
    );
    assert_eq!(r["files"][0]["selection"], "item_too_large");
    assert!(r["files"][0]["source"].is_null());
    assert!(r["files"][0]["source_range"].is_object());
    let r = call("code_outline", json!({"path":"lib.rs","limit":1}), d.path());
    assert_eq!(names(&r), ["huge"]);
    assert_eq!(r["result_complete"], false);
    fs::write(
        d.path().join("lib.rs"),
        format!("type T = ({});", "u8,".repeat(500)),
    )
    .unwrap();
    let r = call("code_outline", json!({"path":"lib.rs"}), d.path());
    assert_eq!(
        r["files"][0]["declarations"][0]["signature_truncated"],
        true
    );
}
#[test]
fn file_limits_symlinks_invalid_text_and_special_files() {
    let d = fixture("fn f() {}\n");
    let p = d.path();
    std::os::unix::fs::symlink(p.join("lib.rs"), p.join("link.rs")).unwrap();
    fs::write(p.join("large.rs"), vec![b' '; 2 * 1024 * 1024 + 1]).unwrap();
    fs::write(p.join("bad.rs"), [255]).unwrap();
    let fifo = p.join("fifo.rs");
    let c = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
    let r = call(
        "code_find_declarations",
        json!({"paths":["."],"name":"f"}),
        p,
    );
    let reasons: Vec<_> = r["omissions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["reason"].as_str().unwrap())
        .collect();
    for s in [
        "symlink_not_followed",
        "file_size_limit",
        "invalid_utf8",
        "not_regular_file",
    ] {
        assert!(reasons.contains(&s), "{reasons:?}");
    }
    assert_eq!(names(&r), ["f"]);
}
#[test]
fn explicit_scope_exclusions_and_depth_limits() {
    let d = fixture("fn found() {}\n");
    for dir in ["target", ".git"] {
        fs::create_dir(d.path().join(dir)).unwrap();
        fs::write(d.path().join(dir).join("ignored.rs"), "fn found() {}\n").unwrap();
    }
    let mut nested = d.path().to_path_buf();
    for _ in 0..21 {
        nested.push("deep");
        fs::create_dir(&nested).unwrap();
    }
    let r = call(
        "code_find_declarations",
        json!({"paths":["."],"name":"found"}),
        d.path(),
    );
    assert_eq!(r["files"].as_array().unwrap().len(), 1);
    assert!(
        r["omissions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|o| o["reason"] == "depth_limit")
    );
}
#[test]
fn invalid_arguments_and_duplicate_json_rejected() {
    let d = fixture("");
    let mut r = request("code_outline", json!({"path":"lib.rs","depth":0}), d.path());
    let out = raw(&r.to_string());
    assert!(out.status.success());
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["result"]["is_error"], true);
    r["config"]["cwd"] = "relative".into();
    assert_eq!(raw(&r.to_string()).status.code(), Some(2));
    let r = request("code_outline", json!({"path":"lib.rs"}), d.path())
        .to_string()
        .replacen(
            "\"path\":\"lib.rs\"",
            "\"path\":\"lib.rs\",\"path\":\"other.rs\"",
            1,
        );
    assert_eq!(raw(&r).status.code(), Some(2));
}
#[test]
fn discovery_is_consistent_and_side_effect_free() {
    let d = tempfile::tempdir().unwrap();
    let r = call("describe_tools", json!({}), d.path());
    assert_eq!(r["tools"].as_array().unwrap().len(), 3);
    let o = Command::new(BIN)
        .args(["describe", "--json"])
        .output()
        .unwrap();
    assert!(o.status.success());
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["component"]["id"], api::COMPONENT);
    for c in v["contracts"].as_array().unwrap() {
        jsonschema::validator_for(&c["request"]).unwrap();
        jsonschema::validator_for(&c["response"]).unwrap();
    }
    assert_eq!(fs::read_dir(d.path()).unwrap().count(), 0);
}
