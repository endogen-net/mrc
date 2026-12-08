//! Native provider observations. Selection and framing belong to the common output contract.
use serde_json::Value;
pub enum Event<'a> {
    Dispatch { dispatch: &'a protocol::interfaces::turn::Dispatch },
    RequestStats { stats: &'a Value },
    Stream { object: &'a Value },
    FinalResponse { response: &'a Value },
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
