//! Strict account-query arguments; provider response values deliberately remain open.
use crate::validation::{Invalid, Validate};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "source", rename_all = "snake_case", deny_unknown_fields)]
pub enum AccountQuery {
    Identity,
    Usage,
    ResetCredits,
    Profile,
    ThreadUsage {
        thread_id: String,
    },
    Workspaces,
    Settings,
    Notices,
    PlanHistory,
    CreditEvents,
    Analytics {
        report: AnalyticsReport,
        start_date: String,
        end_date: String,
    },
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AnalyticsReport {
    Tokens,
    WorkspaceTokens,
    WorkspaceCredits,
    Messages,
    Plugins,
    Skills,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AccountQueryInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    pub query: AccountQuery,
}
impl Validate for AccountQueryInput {
    fn validate(&self) -> Result<(), Invalid> {
        if self.account_id.as_deref().is_some_and(|id| !super::valid_account_id(id)) {
            return Err(Invalid("invalid account ID"));
        }
        match &self.query {
            AccountQuery::ThreadUsage { thread_id } if !super::valid_account_id(thread_id) => {
                Err(Invalid("explicit provider thread ID required"))
            }
            AccountQuery::Analytics {
                start_date,
                end_date,
                ..
            } if !date(start_date) || !date(end_date) || start_date > end_date => {
                Err(Invalid("invalid inclusive UTC date range"))
            }
            _ => Ok(()),
        }
    }
}
fn date(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 10
        || b[4] != b'-'
        || b[7] != b'-'
        || !b
            .iter()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
    {
        return false;
    }
    let y = s[..4].parse::<u32>().unwrap();
    let m = s[5..7].parse::<u32>().unwrap();
    let d = s[8..].parse::<u32>().unwrap();
    let max = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) => 29,
        2 => 28,
        _ => 0,
    };
    y > 0 && d > 0 && d <= max
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AccountOutcome {
    Success,
    Rejected,
    /// Auth has no established provider contract for this query and grant. No HTTP request.
    Unsupported,
}
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AccountData {
    /// Auth-owned local profile metadata, not inferred from provider payload.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<super::AccountStatus>,
    /// Provider routing identity from authenticated token claims, never a local ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_account_id: Option<String>,
    pub account_id: String,
    pub query: AccountQuery,
    pub observed_at_ms: u64,
    pub outcome: AccountOutcome,
    /// Absent for local identity or unsupported capabilities; never implies fresh provider state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_request_id: Option<String>,
    /// Complete JSON value, including unfamiliar fields and explicit nulls. For a
    /// non-JSON HTTP rejection this is the complete UTF-8 response text.
    pub payload: Value,
}
impl Validate for AccountData {
    fn validate(&self) -> Result<(), Invalid> {
        AccountQueryInput {
            account_id: Some(self.account_id.clone()),
            query: self.query.clone(),
        }
        .validate()?;
        if let Some(identity) = &self.identity {
            identity.validate()?;
            if identity.account_id != self.account_id { return Err(Invalid("account identity mismatch")); }
        }
        if self.provider_account_id.as_ref().is_some_and(|id| id.is_empty() || id.len() > 256 || id.chars().any(char::is_control)) {
            return Err(Invalid("invalid provider account identity"));
        }
        match (&self.query, self.http_status, self.outcome) {
            (AccountQuery::Identity, None, AccountOutcome::Success) => Ok(()),
            (AccountQuery::Identity, _, _) => Err(Invalid("invalid local identity outcome")),
            (_, None, AccountOutcome::Unsupported) if self.provider_request_id.is_none() => Ok(()),
            (_, Some(s), AccountOutcome::Success) if (200..300).contains(&s) => Ok(()),
            (_, Some(s), AccountOutcome::Rejected) if (300..600).contains(&s) => Ok(()),
            _ => Err(Invalid("invalid provider outcome")),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn strict_arguments_and_lossless_payload() {
        let input = json!({"account_id":"local","query":{"source":"thread_usage","thread_id":"provider-thread"}});
        serde_json::from_value::<AccountQueryInput>(input.clone())
            .unwrap()
            .validate()
            .unwrap();
        let mut bad = input;
        bad["query"]["activity_id"] = json!("not-a-thread");
        assert!(serde_json::from_value::<AccountQueryInput>(bad).is_err());
        let payload: Value=serde_json::from_str(r#"{"new":{"n":null,"zero":0,"no":false,"a":[1,"new_enum"]},"precise":123456789012345678901234567890}"#).unwrap();
        let data = AccountData {
            identity: None, provider_account_id: None,
            account_id: "local".into(),
            query: AccountQuery::Usage,
            observed_at_ms: 1,
            outcome: AccountOutcome::Success,
            http_status: Some(200),
            provider_request_id: None,
            payload: payload.clone(),
        };
        let round: AccountData =
            serde_json::from_slice(&serde_json::to_vec(&data).unwrap()).unwrap();
        assert_eq!(round.payload, payload);
        assert!(round.payload["new"].get("absent").is_none());
        assert_eq!(
            round.payload["precise"].to_string(),
            "123456789012345678901234567890"
        );
    }
    #[test]
    fn unsupported_and_provider_rejection_are_distinct_contracts() {
        let mut result = AccountData {
            identity: None, provider_account_id: None,
            account_id: "local".into(), query: AccountQuery::Usage,
            observed_at_ms: 1, outcome: AccountOutcome::Unsupported,
            http_status: None, provider_request_id: None,
            payload: json!({"code":"account_query_not_established_for_grant"}),
        };
        result.validate().unwrap();
        let schema = super::super::product_schema("account_query");
        let product = json!({"protocol":"mrc-component","version":1,
            "trace_id":"12345678-1234-4234-8234-123456789abc","result":result});
        assert!(jsonschema::validator_for(&schema).unwrap().is_valid(&product));
        result.http_status = Some(401);
        assert!(result.validate().is_err());
        result.outcome = AccountOutcome::Rejected;
        result.payload = json!({"error":{"code":"no_matching_rule",
            "message":"Unauthorized","type":"rejected_by_access_enforcement"}});
        result.validate().unwrap();
        let round: AccountData = serde_json::from_value(serde_json::to_value(&result).unwrap()).unwrap();
        assert_eq!(round.outcome, AccountOutcome::Rejected);
        assert_eq!(round.http_status, Some(401));
        assert_eq!(round.payload, result.payload);
        result.http_status = None;
        assert!(result.validate().is_err());
    }
    #[test]
    fn date_ranges_are_calendar_valid() {
        assert!(date("2024-02-29"));
        assert!(!date("2025-02-29"));
        assert!(!date("2025-13-01"));
        assert!(!date("2025-04-31"));
    }
    #[test]
    fn schemas_and_common_product_preserve_open_provider_data() {
        use crate::{component, interfaces::auth};
        let request = serde_json::json!({"protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc","operation":"account_query","input":{"account_id":"local","query":{"source":"usage"}},"config":{"directory":"/test/auth"}});
        let schema = auth::request_schema("account_query").unwrap();
        assert!(
            jsonschema::validator_for(&schema)
                .unwrap()
                .is_valid(&request)
        );
        let typed: auth::Request = serde_json::from_value(request).unwrap();
        assert!(matches!(
            typed.operation().unwrap(),
            auth::Operation::AccountQuery(_)
        ));
        let payload: Value = serde_json::from_str(
            r#"{"future":[null,false,0,{"number":123456789012345678901234567890}]}"#,
        )
        .unwrap();
        let result = AccountData {
            identity: None, provider_account_id: None,
            account_id: "local".into(),
            query: AccountQuery::Usage,
            observed_at_ms: 1,
            outcome: AccountOutcome::Rejected,
            http_status: Some(403),
            provider_request_id: None,
            payload: payload.clone(),
        };
        let product = auth::MachineProduct(component::Product {
            protocol: component::ComponentProtocol::Component,
            version: 1,
            trace_id: "12345678-1234-4234-8234-123456789abc".parse().unwrap(),
            request_id: Some("query".into()),
            result: auth::MachineResult::AccountData(result),
        });
        let bytes = serde_json::to_vec(&product).unwrap();
        let decoded: auth::MachineProduct =
            crate::codec::decode(&bytes, auth::MAX_RESPONSE_BYTES).unwrap();
        let auth::MachineResult::AccountData(result) = decoded.0.result else {
            panic!("account product")
        };
        assert_eq!(result.payload, payload);
        let schema = auth::product_schema("account_query");
        let instance: Value = serde_json::from_slice(&bytes).unwrap();
        assert!(
            jsonschema::validator_for(&schema)
                .unwrap()
                .is_valid(&instance)
        );
    }
}
