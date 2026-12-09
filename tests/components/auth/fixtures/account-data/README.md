# Synthetic account-data fixtures

No live account data or credentials. Hand-authored from the request/type definitions
in official `openai/codex` commit `8f8e7a6e095d36b9375b5202e05fc9d1bdb95584`:
`codex-rs/backend-client/src/types.rs` and
`codex-rs/codex-backend-openapi-models/src/models/{rate_limit_status_payload,rate_limit_status_details,rate_limit_window_snapshot,additional_rate_limit_details,credit_status_details,spend_control_status_details,spend_control_limit_details}.rs`.

`usage.json` combines known fields with deliberately unfamiliar nested fields,
a future plan string, null/missing/zero/false distinctions, an anomalous percentage,
an arbitrary duration and a large exact JSON integer. It tests lossless handling,
not that a provider account will return these values.
