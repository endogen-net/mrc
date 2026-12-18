//! Native provider observations. Selection and framing belong to the common output contract.
use serde_json::Value;
pub enum Event<'a> {
    Dispatch { dispatch: &'a mrc_wire_provider::turn::Dispatch },
    RequestStats { stats: &'a Value },
    Stream { object: &'a Value },
    FinalResponse { response: &'a Value, context: serde_json::Map<String, Value> },
    Error { report_id: &'a str, code: &'a str },
    Http { status:u16, headers:Value },
    Retry { attempt:usize, delay_seconds:u64, reason: &'static str,
        provider_delay_seconds:Option<u64>, report_id:Option<&'a str> },
}
pub trait Observer {fn emit(&mut self,event:Event<'_>);}
pub struct Ignore;
impl Observer for Ignore {fn emit(&mut self,_:Event<'_>) {}}

/// Compact statistics from the final response's already aggregated usage.
/// Attribution entries overlap those totals; do not sum them or copy their bodies.
/// The unmodified usage remains available on the provider.response surface.
pub fn usage_summary(response: &Value) -> Value {
    let Some(usage)=response.get("usage").filter(|v|v.is_object()) else {return Value::Null};
    let mut summary=serde_json::Map::new();
    for key in ["input_tokens","output_tokens","total_tokens"] {
        if let Some(value)=usage.get(key).and_then(Value::as_u64) {
            summary.insert(key.into(),value.into());
        }
    }
    for (details,key) in [("input_tokens_details","cached_tokens"),("output_tokens_details","reasoning_tokens")] {
        if let Some(value)=usage.get(details).and_then(|v|v.get(key)).and_then(Value::as_u64) {
            summary.insert(details.into(),serde_json::json!({key:value}));
        }
    }
    Value::Object(summary)
}

/// Count each completed item once. Some endpoints return an empty terminal
/// snapshot after streaming authoritative response.output_item.done events.
pub(crate) fn context_summary<'a>(
    response: &'a Value,
    completed: impl Iterator<Item = &'a Value>,
) -> serde_json::Map<String, Value> {
    let mut stats = serde_json::Map::new();
    let mut items = 0usize;
    let mut bytes = 0usize;
    let mut observe = |item:&Value| {
        if item["type"] == "compaction" {
            items += 1;
            bytes += serde_json::to_vec(item).expect("JSON item").len();
        }
    };
    if let Some(output) = response["output"].as_array().filter(|v| !v.is_empty()) {
        output.iter().for_each(&mut observe);
    } else {
        completed.for_each(&mut observe);
    }
    if items > 0 {
        stats.insert("compaction".into(), serde_json::json!({"items":items, "bytes":bytes}));
    }

    let mut removed = std::collections::BTreeMap::new();
    for change in response["input_transformations"].as_array().into_iter().flatten() {
        if change["type"] != "reasoning" || change["action"] != "removed" { continue; }
        let reason = match change["reason"].as_str() {
            Some(reason @ ("prefix_mismatch" | "turn_boundary" | "end_user_mismatch" |
                           "organization_mismatch" | "model_mismatch")) => reason,
            _ => "other",
        };
        *removed.entry(reason).or_insert(0usize) += 1;
    }
    if !removed.is_empty() {
        stats.insert("reasoning_removed".into(), serde_json::json!(removed));
    }
    stats
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn context_facts_count_done_or_snapshot_once_and_exclude_payloads() {
        let checkpoint = serde_json::json!({"type":"compaction","id":"cp_1","encrypted_content":"opaque"});
        let mut response = json!({"output":[checkpoint],"input_transformations":[
            {"type":"reasoning","action":"removed","reason":"prefix_mismatch","id":"rs_1"},
            {"type":"reasoning","action":"removed","reason":"prefix_mismatch","id":"rs_2"},
            {"type":"reasoning","action":"removed","reason":"turn_boundary","id":"rs_3"},
            {"type":"reasoning","action":"removed","reason":"unknown-value","id":"rs_4"},
            {"type":"message","action":"removed","reason":"model_mismatch"},
            {"type":"reasoning","action":"unrelated","reason":"turn_boundary"}
        ]});
        let stats = context_summary(&response, std::iter::once(&checkpoint));
        assert_eq!(json!(stats), json!({
            "compaction":{"items":1,"bytes":checkpoint.to_string().len()},
            "reasoning_removed":{"prefix_mismatch":2,"turn_boundary":1,"other":1}
        }));
        response["output"] = json!([]);
        assert_eq!(context_summary(&response, std::iter::once(&checkpoint)), stats);
        assert!(context_summary(&json!({}), std::iter::empty()).is_empty());
    }

    #[test]
    fn final_usage_keeps_reported_totals_not_overlapping_attribution() {
        let response=json!({"usage":{
            "input_tokens":7,"output_tokens":2,"total_tokens":9,
            "input_tokens_details":{"cached_tokens":0,"other":999},
            "output_tokens_details":{"reasoning_tokens":1},
            "attribution":{"items":[{"input_tokens":1},{"input_tokens":4},{"input_tokens":2}]}
        }});
        let original=response.clone();
        assert_eq!(usage_summary(&response),json!({
            "input_tokens":7,"output_tokens":2,"total_tokens":9,
            "input_tokens_details":{"cached_tokens":0},
            "output_tokens_details":{"reasoning_tokens":1}
        }));
        assert_eq!(response,original);
    }

    #[test]
    fn absent_totals_are_not_inferred_from_attribution() {
        assert_eq!(usage_summary(&json!({})),Value::Null);
        assert_eq!(usage_summary(&json!({"usage":null})),Value::Null);
        assert_eq!(usage_summary(&json!({"usage":{
            "input_tokens":null,"output_tokens":-1,"total_tokens":"7",
            "attribution":[{"input_tokens":7}]
        }})),json!({}));
    }
}
