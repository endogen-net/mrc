use super::{COMPONENT, LIMIT, VERSION};
use serde_json::{Value, json};

pub fn tools() -> Vec<Value> {
    let terminal =
        json!({"type":"string","description":"Handle returned by terminal_open in this Run."});
    let wait = json!({"type":"integer","minimum":0,"maximum":10000,"description":"Wait up to this many milliseconds for the outer Bash prompt. Does not stop the command."});
    let op = |name: &str, description: &str, required: Vec<&str>, properties: Value| {
        json!({
            "version":1,"name":name,"description":description,
            "working_directory_config":"cwd","host_session_config":"session_id",
            "parameters":{"type":"object","additionalProperties":false,"required":required,"properties":properties}
        })
    };
    let line = json!({"type":"string","minLength":1,"maxLength":2048,
        "pattern":r"^[^\u0000-\u001f\u007f-\u009f]+$","x-max-utf8-bytes":2048});
    let mut write = op(
        "terminal_write",
        "Send one command at the outer Bash prompt (adds Enter), literal text or a key. For SSH and interactive programs send text then Enter. Text and commands accept up to 2048 bytes without controls. Returns a screen snapshot. Only the outer shell reports exit codes. Do not send secrets.",
        vec!["terminal"],
        json!({
            "terminal":terminal,"command":line,"text":line,
            "key":{"type":"string","enum":KEYS},"wait_ms":wait
        }),
    );
    write["parameters"]["oneOf"] = json!([
        {"required":["command"]}, {"required":["text"]}, {"required":["key"]}
    ]);
    vec![
        op(
            "terminal_open",
            "Open a fresh, observable Bash PTY on the executor for this Run. Use for persistent shell state, interactive programs, SSH/VM work or when asked to work in a visible terminal. Prefer exec for isolated commands and exact separate output. Returns the tmux observer command. Windows close at Run end.",
            vec![],
            json!({
                "cwd":{"type":"string","pattern":"^/","maxLength":4096,"x-max-utf8-bytes":4096,"description":"Absolute directory on executor. Defaults to the tool workdir."}
            }),
        ),
        write,
        op(
            "terminal_read",
            "Inspect the visible screen and optionally earlier lines. If running, read again instead of resending. A screen is a snapshot, not an exact output stream.",
            vec!["terminal"],
            json!({
                "terminal":terminal,"scrollback":{"type":"integer","minimum":0,"maximum":500},"wait_ms":wait
            }),
        ),
        op(
            "terminal_list",
            "List this Run's open terminals and the read-only tmux attach command on the executor.",
            vec![],
            json!({}),
        ),
        op(
            "terminal_close",
            "Close terminals in this Run, interrupting any foreground job.",
            vec!["terminal"],
            json!({"terminal":{"type":"string","description":"Handle from terminal_open or all for every terminal in this Run."}}),
        ),
    ]
}
pub const KEYS: &[&str] = &[
    "Enter", "Escape", "Tab", "BSpace", "Up", "Down", "Left", "Right", "Home", "End", "PageUp",
    "PageDown", "Delete", "C-c", "C-d", "C-l", "C-z", "C-u", "C-a", "C-e", "C-r", "C-\\",
];

pub fn discovery() -> Value {
    let empty = json!({"type":"object","additionalProperties":false});
    let config = json!({"type":"object","additionalProperties":false,"properties":{
        "tmux":{"type":"object","additionalProperties":false,"properties":{
            "goal_id":{"type":"string"},"run_id":{"type":"string"},
            "owner":{"type":"string"}
        }},"cwd":{"type":"string"},"session_id":{"type":"string"}
    }});
    let request = |name: &str, input: Value| {
        let mut schema = protocol::schemas::request();
        schema["properties"]["operation"] = json!({"const":name});
        schema["properties"]["input"] = input;
        schema["properties"]["config"] = config.clone();
        schema
    };
    let mut requests = vec![request("describe_tools", empty)];
    requests.extend(
        tools()
            .iter()
            .map(|t| request(t["name"].as_str().unwrap(), t["parameters"].clone())),
    );
    json!({"discovery_version":2,"component":{"role":"tool","id":COMPONENT,
        "executable":COMPONENT,"version":VERSION,"description":"Run-local interactive terminals with native tmux observation."},
        "contracts":[{"owner":"tmux","id":COMPONENT,"version":1,"invocation":["invoke"],
        "transport":"json-lines","max_input_bytes":LIMIT,"max_output_bytes":LIMIT,
        "request":{"oneOf":requests},"response":protocol::schemas::product(),"configuration":config,"configuration_location":"config",
        "execution":{"requests_per_process":1,"exits":{"success":0,"production_failure":1,"input_rejection":2,"delivery_failure":3},
        "messages":protocol::execution::ReportStream::new(),
        "observations":{"schema":protocol::schemas::observation(),"max_record_bytes":65536,
        "max_records":1,"max_total_bytes":65536},
        "budgets":{"required_delivery_ms":5000,"optional_connect_ms":0,"optional_write_ms":200,"optional_buffer_bytes":35651584,
        "lifecycle":{"delivery":"Bounded best-effort publication to selected targets."}}}}]})
}
