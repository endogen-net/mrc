use mrc_run::{core, core_contract::{Call, Entry, Failure, Provider, Settings, ToolHost, Turn}, observation::Ignore};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

struct ProviderFixture { calls: usize, tool_turns: usize, batch: usize }
impl Provider for ProviderFixture {
    type Replay = ();
    async fn turn(&mut self, _: &mut [Entry<()>], _: &Settings, _: &CancellationToken) -> Result<Turn<()>, Failure> {
        self.calls += 1;
        let calls = if self.calls <= self.tool_turns {
            (0..self.batch).map(|index| Call {
                id: format!("{}-{index}", self.calls), name: "fixture".into(),
                arguments: json!({}),
            }).collect()
        } else { vec![] };
        Ok(Turn { text: "".into(), replay: (), calls })
    }
}
#[derive(Default)]
struct ToolsFixture(usize);
impl ToolHost for ToolsFixture {
    async fn execute(&mut self, _: &Call, _: &CancellationToken) -> Result<Value, Failure> {
        self.0 += 1;
        Ok(json!("ok"))
    }
}
fn settings() -> Settings {
    Settings { model: "fixture".into(), instructions: String::new(),
        reasoning_effort: protocol::interfaces::turn::Effort::None,
        reasoning_summary: protocol::interfaces::turn::ReasoningSummary::None,
        reasoning_context: protocol::interfaces::turn::ReasoningContext::CurrentTurn,
        reasoning_mode: None, text_verbosity: None, output_format: None, tool_choice: None,
        parallel_tool_calls: false, max_output_tokens: None }
}

#[tokio::test]
async fn absent_budgets_allow_natural_completion_past_old_defaults() {
    let mut provider = ProviderFixture { calls: 0, tool_turns: 257, batch: 33 };
    let mut tools = ToolsFixture::default();
    let outcome = core::run_session(&mut provider, &mut tools, &mut vec![], settings(),
        core::Limits::default(), &CancellationToken::new(), &mut Ignore).await;
    assert_eq!(outcome.status, "final");
    assert_eq!(outcome.turns, 258);
    assert_eq!(outcome.tool_calls_completed, 257 * 33);
    assert_eq!(tools.0, 257 * 33);
}

#[tokio::test]
async fn explicit_turn_budget_stops_before_unconsumable_tool_effects() {
    let mut provider = ProviderFixture { calls: 0, tool_turns: 10, batch: 1 };
    let mut tools = ToolsFixture::default();
    let outcome = core::run_session(&mut provider, &mut tools, &mut vec![], settings(),
        core::Limits { max_turns: Some(2), max_tool_calls: None },
        &CancellationToken::new(), &mut Ignore).await;
    assert_eq!(outcome.status, "limit");
    assert_eq!(outcome.error, Some("turn_limit"));
    assert_eq!(provider.calls, 2);
    assert_eq!(tools.0, 1);
}

#[tokio::test]
async fn explicit_zero_tool_budget_is_distinct_from_unbounded() {
    let mut provider = ProviderFixture { calls: 0, tool_turns: 1, batch: 1 };
    let mut tools = ToolsFixture::default();
    let outcome = core::run_session(&mut provider, &mut tools, &mut vec![], settings(),
        core::Limits { max_turns: None, max_tool_calls: Some(0) },
        &CancellationToken::new(), &mut Ignore).await;
    assert_eq!(outcome.status, "limit");
    assert_eq!(outcome.error, Some("tool_call_limit"));
    assert_eq!(tools.0, 0);
}
