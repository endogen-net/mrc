//! Account views consume lossless provider values; quantities and clocks stay here.
use super::{Command, View};
use presentation::{
    content::Content,
    model::{Context, Origin, Purpose, Role},
    theme::Theme,
};
use protocol::interfaces::auth::{AccountData, AccountOutcome, AccountQuery};
use serde_json::Value;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

struct Rows<'a> {
    body: Content,
    theme: &'a Theme,
    context: Context,
}
impl Rows<'_> {
    fn text(&mut self, text: &str, role: Role) {
        self.body.extend(&Content::text(
            &crate::input::safe(text),
            self.theme.resolve(self.context, role, true),
        ));
    }
    fn row(&mut self, name: &str, value: &str) {
        if !self.body.is_empty() {
            self.body.newline();
        }
        self.text(name, Role::Description);
        self.text(": ", Role::Separator);
        self.text(value, Role::Value);
    }
    fn field(&mut self, object: &Value, key: &str, label: &str) {
        if let Some(v) = object.get(key).filter(|v| !v.is_null()) {
            self.row(label, &display(v));
        }
    }
    fn fields(&mut self, v: &Value, keys: &[(&str, &str)]) {
        for (k, label) in keys {
            self.field(v, k, label);
        }
    }
    fn reset(&mut self, v: &Value, now: i64) {
        if let Some(timestamp) = v.get("reset_at").and_then(Value::as_i64) {
            let absolute = OffsetDateTime::from_unix_timestamp(timestamp)
                .ok()
                .and_then(|t| t.format(&Rfc3339).ok())
                .unwrap_or_else(|| format!("{timestamp} Unix seconds"));
            let suffix = if timestamp > now {
                format!("in {}", duration(timestamp.saturating_sub(now) as u64))
            } else {
                "timestamp passed".into()
            };
            self.row("Reset", &format!("{absolute} · {suffix}"));
        } else {
            self.field(v, "reset_after_seconds", "Provider reset-after seconds");
        }
    }
    fn bucket(&mut self, name: &str, v: &Value, now: i64) {
        self.row("Bucket", name);
        self.fields(
            v,
            &[
                ("allowed", "Usage allowed"),
                ("limit_reached", "Limit reached"),
            ],
        );
        // Preserve arbitrary future window names without a primary/secondary whitelist.
        if let Some(object) = v.as_object() {
            for (key, w) in object {
                if !key.ends_with("_window") || !w.is_object() {
                    continue;
                }
                self.row("Window", key);
                if let Some(seconds) = w.get("limit_window_seconds").and_then(Value::as_u64) {
                    self.row("Duration", &duration(seconds));
                }
                self.field(w, "used_percent", "Used %");
                if let Some(used) = w
                    .get("used_percent")
                    .and_then(Value::as_f64)
                    .filter(|n| n.is_finite())
                {
                    self.row("Remaining %", &format!("{}", 100.0 - used));
                }
                self.reset(w, now);
            }
        }
    }
}
fn display(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        _ => value.to_string(),
    }
}
fn duration(seconds: u64) -> String {
    let (days, hours, minutes, secs) = (
        seconds / 86400,
        seconds / 3600 % 24,
        seconds / 60 % 60,
        seconds % 60,
    );
    let mut parts = Vec::new();
    if days > 0 {
        parts.push(format!("{days}d"));
    }
    if hours > 0 {
        parts.push(format!("{hours}h"));
    }
    if minutes > 0 {
        parts.push(format!("{minutes}m"));
    }
    if secs > 0 || parts.is_empty() {
        parts.push(format!("{secs}s"));
    }
    parts.join(" ")
}
fn source(q: &AccountQuery) -> &str {
    match q {
        AccountQuery::Identity => "Identity · local authenticated metadata",
        AccountQuery::Usage => "ChatGPT quota (account-data profile)",
        AccountQuery::ResetCredits => "Reset credits",
        AccountQuery::Profile => "Usage profile",
        AccountQuery::ThreadUsage { .. } => "Provider-thread usage",
        AccountQuery::Workspaces => "Workspaces",
        AccountQuery::Settings => "Provider settings",
        AccountQuery::Notices => "Workspace notices",
        AccountQuery::PlanHistory => "Plan-limit history",
        AccountQuery::CreditEvents => "Credit-usage events",
        AccountQuery::Analytics { .. } => "Account analytics",
    }
}
/// Generic presentation of established structured sources, without interpreting
/// unknown units or flattening separate source results into one object.
fn tree(rows: &mut Rows<'_>, v: &Value, prefix: &str) {
    match v {
        Value::Object(map) => {
            for (k, v) in map {
                let key = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix} / {k}")
                };
                tree(rows, v, &key);
            }
        }
        Value::Array(items) => {
            for (i, v) in items.iter().enumerate() {
                tree(rows, v, &format!("{prefix} [{}]", i + 1));
            }
        }
        Value::Null => {}
        _ => rows.row(prefix, &display(v)),
    }
}
pub fn render(
    command: &Command,
    results: &[AccountData],
    theme: &Theme,
    columns: usize,
    now: i64,
) -> Content {
    let context = Context {
        origin: Origin::Command,
        purpose: Purpose::Result,
    };
    let mut out = Content::default();
    for data in results {
        let mut r = Rows {
            body: Content::default(),
            theme,
            context,
        };
        r.row("Account", &data.account_id);
        if let Some(identity) = &data.identity {
            if let Some(name) = &identity.name { r.row("Profile", name); }
            if let Some(email) = &identity.email { r.row("Email", email); }
            r.row("Authenticated subject", &identity.subject);
            r.row("Login method", match identity.method { protocol::interfaces::auth::LoginMethod::Dynamic => "dynamic", protocol::interfaces::auth::LoginMethod::Codex => "codex" });
        }
        if let Some(id) = &data.provider_account_id { r.row("Provider account ID", id); }
        r.row("Source", source(&data.query));
        if let Ok(t) = OffsetDateTime::from_unix_timestamp((data.observed_at_ms / 1000) as i64)
            && let Ok(s) = t.format(&Rfc3339)
        {
            r.row("Observed", &s);
        }
        if data.outcome == AccountOutcome::Rejected {
            r.row(
                "Provider rejected query",
                &data.http_status.map(|s| s.to_string()).unwrap_or_default(),
            );
        }
        if data.outcome == AccountOutcome::Unsupported {
            r.row("Query unavailable", "Not implemented for this authentication grant; provider compatibility unverified");
        }
        if command.raw {
            r.body.newline();
            r.text(
                &serde_json::to_string_pretty(&data.payload).expect("JSON value"),
                Role::CodeBlock,
            );
        } else if data.outcome != AccountOutcome::Success {
            // No speculative interpretation of an HTTP denial as unsupported.
            tree(&mut r, &data.payload, "");
        } else {
            let v = &data.payload;
            match (&command.view, &data.query) {
                (View::Identity, AccountQuery::Identity) => r.fields(
                    &v["identity"],
                    &[
                        ("name", "Name"),
                        ("email", "Email"),
                        ("subject", "Authenticated subject"),
                        ("state", "Authentication state"),
                        ("method", "Login method"),
                        ("expires_at", "Credential expiry (Unix seconds)"),
                    ],
                ),
                (View::Identity, AccountQuery::Usage) => r.fields(
                    v,
                    &[
                        ("plan_type", "Plan"),
                        ("account_id", "Provider account ID"),
                        ("user_id", "Provider user ID"),
                    ],
                ),
                (View::Quota, AccountQuery::Usage) => {
                    r.fields(
                        v,
                        &[
                            ("plan_type", "Plan"),
                            ("rate_limit_reached_type", "Restriction"),
                            ("rate_limit_upsell", "Notice"),
                        ],
                    );
                    if let Some(b) = v.get("rate_limit").filter(|b| b.is_object()) {
                        r.bucket("default", b, now);
                    }
                    if let Some(buckets) = v.get("additional_rate_limits").and_then(Value::as_array)
                    {
                        for b in buckets {
                            let name = [
                                b.get("limit_name"),
                                b.get("metered_feature"),
                                b.get("normal_model_slug"),
                            ]
                            .into_iter()
                            .flatten()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(" · ");
                            if let Some(rate) = b.get("rate_limit").filter(|rate| rate.is_object())
                            {
                                r.bucket(&name, rate, now);
                            }
                        }
                    }
                }
                (View::Credits, AccountQuery::Usage) => {
                    if let Some(v) = v.get("credits") {
                        tree(&mut r, v, "Credits");
                    }
                }
                (View::Limits, AccountQuery::Usage) => {
                    if let Some(s) = v.get("spend_control").filter(|s| s.is_object()) {
                        r.field(s, "reached", "Spending control reached");
                        if let Some(limit) = s.get("individual_limit").filter(|l| l.is_object()) {
                            r.fields(
                                limit,
                                &[
                                    ("source", "Limit source"),
                                    ("limit", "Limit"),
                                    ("used", "Used"),
                                    ("remaining", "Remaining"),
                                    ("used_percent", "Used %"),
                                    ("remaining_percent", "Remaining %"),
                                ],
                            );
                            r.reset(limit, now);
                        }
                    }
                }
                (_, AccountQuery::Profile) => r.fields(
                    &v["stats"],
                    &[
                        ("lifetime_tokens", "Lifetime tokens"),
                        ("peak_daily_tokens", "Peak daily tokens"),
                        ("longest_running_turn_sec", "Longest turn (seconds)"),
                        ("current_streak_days", "Current streak (days)"),
                        ("longest_streak_days", "Longest streak (days)"),
                        ("daily_usage_buckets", "Daily usage buckets"),
                    ],
                ),
                // Values, original field names and units stay intact for estimates,
                // workspace discovery, settings, notices and specialized reports.
                _ => tree(&mut r, v, ""),
            }
        }
        out.extend(&presentation::labelled::entry(
            &Content::text("[account]", theme.resolve(context, Role::Label, true)),
            &r.body,
            0,
            columns.max(1),
            theme.resolve(context, Role::Separator, true),
        ));
    }
    out
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn data(payload: Value) -> AccountData {
        AccountData {
            identity: None, provider_account_id: None,
            account_id: "local".into(),
            query: AccountQuery::Usage,
            observed_at_ms: 1000,
            outcome: AccountOutcome::Success,
            http_status: Some(200),
            provider_request_id: None,
            payload,
        }
    }
    #[test]
    fn arbitrary_windows_anomalies_and_past_resets() {
        let cmd = Command::parse("/quota");
        let v = json!({"rate_limit":{"allowed":false,"new_window":{"used_percent":105,"limit_window_seconds":127,"reset_at":1}},"additional_rate_limits":[{"limit_name":"special","metered_feature":"code","rate_limit":{"primary_window":{"used_percent":0,"limit_window_seconds":60,"reset_at":3700}}}]});
        let out = render(&cmd, &[data(v)], &Theme::default(), 1000, 100).plain();
        for part in [
            "2m 7s",
            "Remaining %: -5",
            "Usage allowed: false",
            "timestamp passed",
            "special",
            "Remaining %: 100",
            "in 1h",
        ] {
            assert!(out.contains(part), "{part}: {out}");
        }
        assert!(!out.contains("refilled"));
    }
    #[test]
    fn missing_null_zero_false_and_raw_unknown_fields() {
        let theme = Theme::default();
        let v = json!({"credits":{"balance":null,"has_credits":false,"unlimited":false,"future":{"x":0,"other":null}}});
        let text = render(
            &Command::parse("/account credits"),
            &[data(v.clone())],
            &theme,
            1000,
            0,
        )
        .plain();
        assert!(!text.contains("balance"));
        assert!(text.contains("has_credits: false"));
        assert!(text.contains("x: 0"));
        let raw = render(
            &Command::parse("/account credits --raw"),
            &[data(v)],
            &theme,
            1000,
            0,
        )
        .plain();
        assert!(raw.contains("\"other\": null"));
    }
    #[test]
    fn unavailable_and_rejected_do_not_invent_quota_or_expired_login() {
        for raw in [false, true] {
            let cmd = Command::parse(if raw { "/quota --raw" } else { "/quota" });
            let mut rejected = data(json!({"error":{"code":"no_matching_rule",
                "message":"Unauthorized","type":"rejected_by_access_enforcement"}}));
            rejected.outcome = AccountOutcome::Rejected;
            rejected.http_status = Some(401);
            let text = render(&cmd, &[rejected], &Theme::default(), 1000, 0).plain();
            for expected in ["401", "no_matching_rule", "rejected_by_access_enforcement"] {
                assert!(text.contains(expected), "{text}");
            }
            for absent in ["Remaining %", "Reset:", "expired", "login required", "Query unavailable"] {
                assert!(!text.contains(absent), "{text}");
            }
            let mut unsupported = data(json!({"code":"account_query_not_established_for_grant",
                "usage_settings_url":"https://chatgpt.com/settings/usage"}));
            unsupported.outcome = AccountOutcome::Unsupported;
            unsupported.http_status = None;
            let text = render(&cmd, &[unsupported], &Theme::default(), 1000, 0).plain();
            assert!(text.contains("Query unavailable"));
                assert!(text.contains("Not implemented for this authentication grant"));
                assert!(text.contains("provider compatibility unverified"));
            assert!(text.contains("https://chatgpt.com/settings/usage"));
            assert!(!text.contains("Provider rejected"));
            assert!(!text.contains("Remaining %"));
        }
    }
    #[test]
    fn phone_width_is_not_hard_coded() {
        use unicode_width::UnicodeWidthStr;
        for width in [8, 30, 46, 79, 120] {
            let out = render(
                &Command::parse("/quota --raw"),
                &[data(json!({"unknown":"界".repeat(50)}))],
                &Theme::default(),
                width,
                0,
            )
            .plain();
            assert!(out.lines().all(|l| UnicodeWidthStr::width(l) <= width));
        }
    }
}
