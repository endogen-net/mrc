//! Sequential exchange authority. No HTTP, files, clock, MRC orchestration or storage.
use crate::scenario::{Expectation, Reply, Scenario, MAX_REQUEST_BYTES};
use serde::Serialize;
use serde_json::Value;

#[derive(Debug, Serialize)]
pub(crate) struct Mismatch {
    pub location: String,
    pub reason: &'static str,
}

pub struct Engine {
    scenario: Scenario,
    completed: usize,
}

impl Engine {
    pub fn new(scenario: Scenario) -> Self { Self { scenario, completed: 0 } }
    pub fn name(&self) -> &str { &self.scenario.name }
    pub fn completed(&self) -> usize { self.completed }
    pub fn finished(&self) -> bool { self.completed == self.scenario.exchanges.len() }
    pub fn exchange_name(&self) -> &str { &self.current().name }
    pub(crate) fn check(&self, request: &Value) -> Result<&Reply, Mismatch> {
        check_all(&self.current().expect, request, "request")?;
        Ok(&self.current().reply)
    }
    /// Only after a settled HTTP write, not proof that the client consumed it.
    pub(crate) fn delivered(&mut self) {
        assert!(!self.finished(), "cannot advance a finished scenario");
        self.completed += 1;
    }
    fn current(&self) -> &crate::scenario::Exchange {
        self.scenario.exchanges.get(self.completed).expect("no exchange after scenario completion")
    }
}

fn check_all(expect: &[Expectation], root: &Value, scope: &str) -> Result<(), Mismatch> {
    for (index, expectation) in expect.iter().enumerate() {
        let location = format!("{scope}/expect/{index}");
        let fail = |reason| Mismatch { location: location.clone(), reason };
        match expectation {
            Expectation::Equals { path, value } => {
                if root.pointer(path) != Some(value) { return Err(fail("value differs or is absent")); }
            }
            Expectation::Present { path } => {
                if root.pointer(path).is_none() { return Err(fail("value is absent")); }
            }
            Expectation::Absent { path } => {
                if root.pointer(path).is_some() { return Err(fail("value is present")); }
            }
            Expectation::ArrayItem { path, matching, expect } => {
                let array = root.pointer(path).and_then(Value::as_array)
                    .ok_or_else(|| fail("selected value is not an array"))?;
                let mut matches = array.iter().filter(|item| matching.iter()
                    .all(|(path, value)| item.pointer(path) == Some(value)));
                let item = matches.next().ok_or_else(|| fail("array identity has no match"))?;
                if matches.next().is_some() { return Err(fail("array identity is ambiguous")); }
                check_all(expect, item, &location)?;
            }
            Expectation::JsonString { path, expect } => {
                let text = root.pointer(path).and_then(Value::as_str)
                    .ok_or_else(|| fail("selected value is not a JSON string"))?;
                let value = crate::json::decode(text.as_bytes(), MAX_REQUEST_BYTES)
                    .map_err(|_| fail("selected string is invalid JSON or contains duplicate keys"))?;
                check_all(expect, &value, &location)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn engine(expect: Value) -> Engine {
        Engine::new(Scenario::decode(&serde_json::to_vec(&json!({
            "version":1,"name":"checks","exchanges":[{
                "name":"one","expect":expect,"reply":{"kind":"text","text":"done"}
            }]
        })).unwrap()).unwrap())
    }

    #[test]
    fn missing_and_null_are_distinct_and_check_does_not_advance() {
        let mut e = engine(json!([
            {"check":"equals","path":"/null","value":null},
            {"check":"present","path":"/null"},
            {"check":"absent","path":"/missing"}
        ]));
        assert!(e.check(&json!({"null":null})).is_ok());
        assert_eq!(e.completed(), 0);
        assert!(e.check(&json!({})).is_err());
        e.delivered();
        assert!(e.finished());
    }

    #[test]
    fn selects_call_identity_then_explicitly_decodes_output() {
        let e = engine(json!([{"check":"array_item","path":"/input",
            "matching":{"/type":"function_call_output","/call_id":"known"},"expect":[
                {"check":"json_string","path":"/output","expect":[
                    {"check":"equals","path":"/value","value":37}
                ]}
            ]}]));
        let item = json!({"type":"function_call_output","call_id":"known","output":"{\"value\":37}"});
        assert!(e.check(&json!({"input":[{"call_id":"other"},item]})).is_ok());
        assert!(e.check(&json!({"input":[item.clone(),item.clone()]})).is_err());
        let mut wrong = item.clone(); wrong["call_id"] = json!("wrong");
        assert!(e.check(&json!({"input":[wrong]})).is_err());
        let mut wrong = item; wrong["output"] = json!("{\"value\":38}");
        assert!(e.check(&json!({"input":[wrong]})).is_err());
    }

    #[test]
    fn does_not_coerce_types_or_repair_embedded_json() {
        let e = engine(json!([{"check":"json_string","path":"/output","expect":[
            {"check":"equals","path":"/value","value":37}
        ]}]));
        for output in [json!({"value":37}), json!("{\"value\":37,\"value\":37}"), json!("{\"value\":\"37\"}")] {
            assert!(e.check(&json!({"output":output})).is_err());
        }
    }
}
