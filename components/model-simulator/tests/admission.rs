use mrc_model_simulator::scenario::Scenario;
use serde_json::{Value, json};

fn valid() -> Value {
    json!({"version":1,"name":"admission","exchanges":[{
        "name":"first","expect":[{"check":"present","path":"/input"}],
        "reply":{"kind":"text","text":"done"}
    }]})
}

#[test]
fn admits_example_and_rejects_unsupported_or_ambiguous_documents() {
    Scenario::decode(include_bytes!("../scenarios/tool-round-trip.json")).unwrap();
    assert!(Scenario::decode(br#"{"version":1,"version":1}"#).is_err());
    assert!(Scenario::decode(br#"{} {}"#).is_err());
    let mut cases = vec![];
    let mut v = valid(); v["version"] = json!(2); cases.push(v);
    let mut v = valid(); v["extra"] = json!(true); cases.push(v);
    let mut v = valid(); v["exchanges"] = json!([]); cases.push(v);
    let mut v = valid(); v["exchanges"][0]["expect"] = json!([]); cases.push(v);
    let mut v = valid(); v["exchanges"][0]["expect"][0]["path"] = json!("/bad~2escape"); cases.push(v);
    let mut v = valid(); v["exchanges"][0]["expect"][0]["extra"] = json!(true); cases.push(v);
    let mut v = valid(); v["exchanges"][0]["expect"][0] = json!({"check":"array_item","path":"/input","matching":{},"expect":[{"check":"present","path":""}]}); cases.push(v);
    let mut v = valid(); v["exchanges"][0]["reply"] = json!({"kind":"function_call","call_id":"c","name":"tool","arguments":[]}); cases.push(v);
    let mut v = valid(); let item = v["exchanges"][0].clone(); v["exchanges"].as_array_mut().unwrap().push(item); cases.push(v);
    for v in cases { assert!(Scenario::decode(&serde_json::to_vec(&v).unwrap()).is_err(), "accepted {v}"); }
}

#[test]
fn enforces_document_and_expectation_bounds() {
    let large = vec![b' '; mrc_model_simulator::scenario::MAX_SCENARIO_BYTES + 1];
    assert!(Scenario::decode(&large).is_err());
    let mut v = valid();
    v["exchanges"][0]["expect"] = json!(vec![json!({"check":"present","path":""});257]);
    assert!(Scenario::decode(&serde_json::to_vec(&v).unwrap()).is_err());
    let mut nested = json!([{ "check":"present","path":"" }]);
    for _ in 0..10 { nested = json!([{ "check":"json_string","path":"","expect":nested }]); }
    v["exchanges"][0]["expect"] = nested;
    assert!(Scenario::decode(&serde_json::to_vec(&v).unwrap()).is_err());
}
