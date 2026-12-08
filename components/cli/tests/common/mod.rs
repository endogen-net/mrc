//! Discovery for Goal test doubles, projected from the real owner schemas.
#![allow(dead_code)]
use serde_json::{json, Value};

pub fn goal_discovery() -> Value {
    use protocol::interfaces::goal;
    json!({"discovery_version":2,"component":{"id":"mrc-goal","executable":"goal-fixture",
        "version":"0.1.0","description":"Goal test double"},"contracts":[{
        "owner":"goal","id":"mrc-goal","version":1,"invocation":["invoke"],"transport":"json-lines",
        "max_input_bytes":goal::MAX_REQUEST,"max_output_bytes":goal::MAX_RESPONSE,
        "request":goal::request_schema(),"response":goal::response_schema(),
        "configuration":{},"configuration_location":"config",
        "execution":{"requests_per_process":1,"exits":{"success":0,"production_failure":1,
            "input_rejection":2,"delivery_failure":3},"messages":protocol::execution::ReportStream::new(),
            "budgets":{"required_delivery_ms":5000,"cleanup_ms":1000,"optional_connect_ms":0,
                "optional_write_ms":200,"optional_buffer_bytes":4096,"lifecycle":{}}}
    }]})
}

pub fn state_discovery() -> Value {
    use protocol::interfaces::state;
    let mut value = goal_discovery();
    value["component"]["id"] = json!("mrc-state");
    value["contracts"][0]["owner"] = json!("state");
    value["contracts"][0]["id"] = json!("mrc-state");
    value["contracts"][0]["max_input_bytes"] = json!(state::MAX_REQUEST);
    value["contracts"][0]["max_output_bytes"] = json!(state::MAX_RESPONSE);
    value["contracts"][0]["request"] = state::request_schema();
    value["contracts"][0]["response"] = state::response_schema();
    value
}

pub fn advertise(script: &str, discovery: &Value) -> String {
    let (shebang, body) = script.split_once('\n').expect("test script shebang");
    let encoded = serde_json::to_string(&discovery.to_string()).unwrap();
    format!("{shebang}\nimport sys\nif sys.argv[1:]==['describe','--json']:\n print({encoded})\n sys.exit(0)\n{body}")
}

pub fn goal_script(script: &str) -> String { advertise(script, &goal_discovery()) }

pub fn auth_discovery() -> Value {
    let mut discovery=goal_discovery();
    discovery["component"]["id"]=json!("auth");
    discovery["component"]["executable"]=json!("mrc-auth");
    let contract=&mut discovery["contracts"][0];
    contract["owner"]=json!("auth");
    contract["id"]=json!("account_query");
    contract["request"]=protocol::interfaces::auth::request_schema("account_query").unwrap();
    contract["response"]=protocol::interfaces::auth::product_schema("account_query");
    discovery
}
