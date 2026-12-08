//! Run Scratch paths belong to Execute. Goal Scratch storage belongs to its
//! explicitly selected owner endpoint, never to the tool executor.
use serde_json::{Value,json};
use std::path::Path;

pub fn bindings(database:&Path)->[(&'static str,Value);3] {
    // Preserve the basename of a custom database to isolate colocated environments.
    let sibling=|suffix:&str| {
        let mut path=database.as_os_str().to_os_string();
        path.push(suffix);
        std::path::PathBuf::from(path)
    };
    let run=sibling(".run-scratch.sqlite");
    [
        ("mrc-run-scratch",json!({"scratch":{"kind":"run","run_database":run}})),
        ("mrc-goal-scratch",json!({"scratch":{"kind":"goal"}})),
        ("mrc-tool-compare",json!({"scratch":{"kind":"compare","run_database":run}})),
    ]
}

pub fn owner_config(database:&Path)->Value {
    let mut path=database.as_os_str().to_os_string();path.push(".goal-scratch.sqlite");
    json!({"scratch":{"owner":true,"goal_database":std::path::PathBuf::from(path)}})
}


/// Run reads are bounded in raw UTF-8 bytes. JSON escaping control characters
/// can otherwise expand a valid pad past the live reply frame.
pub fn fit_run_view(mut view: Value) -> Value {
    use base64::{Engine, engine::general_purpose::STANDARD};
    if serde_json::to_vec(&view).expect("Scratch view").len() > 160 * 1024 {
        if let Some(entries) = view.get_mut("entries").and_then(Value::as_array_mut) {
            for entry in entries {
                for key in ["title", "body", "progress", "prospect", "summary"] {
                    if let Some(text) = entry[key].as_str() {
                        entry[key] = json!({"utf8_base64":STANDARD.encode(text.as_bytes())});
                    }
                }
            }
        }
    }
    view
}

pub fn run_view_schema() -> Value {
    let text=json!({"oneOf":[{"type":"string"},{"type":"object",
        "properties":{"utf8_base64":{"type":"string"}},"required":["utf8_base64"],"additionalProperties":false}]});
    let entry=json!({"type":"object","properties":{
        "id":{"type":"integer","minimum":1},"title":text,"body":text,"summary":text,
        "kind":{"const":"progress"},"progress":text,"prospect":text
    },"required":["id","title"],"oneOf":[{"required":["body"]},{"required":["kind","progress","prospect"]}]});
    json!({"type":"object","properties":{
        "status":{"enum":["ready","unconfigured","starting","finishing"]},
        "entries":{"type":"array","maxItems":64,"items":entry}
    },"required":["status","entries"],"additionalProperties":false})
}
