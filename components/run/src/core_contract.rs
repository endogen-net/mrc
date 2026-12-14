//! Run-internal orchestration interfaces using neutral wire DTOs. No endpoint implementation.
pub use ::mrc_wire_provider::turn::{Call, Effort, Message, Role, Settings};
use serde_json::Value;
use tokio_util::sync::CancellationToken;
pub struct Turn<R> {
    pub text: String,
    pub calls: Vec<Call>,
    pub replay: R,
}
#[derive(Clone)]
pub enum Entry<R> {
    Message(Message),
    Turn(R),
    ToolResult { id: String, output: Value },
    /// A replay selection is provisional until the complete next request fits.
    PendingRecall { id: String, output: Value },
}
#[allow(async_fn_in_trait)]
pub trait Provider {
    type Replay;
    fn owns_call(&self,_name:&str)->bool {false}
    async fn local_result(&mut self,_call:&Call,_cancel:&CancellationToken)->Result<Entry<Self::Replay>,Failure> {unreachable!("no provider-owned tool")}
    /// Store the result of a Run-owned tool through the existing Artifact path.
    async fn retain_local(&mut self, value: Value, _cancel: &CancellationToken) -> Result<Value, Failure> {
        Ok(value)
    }
    /// Newly persisted steering to include in the next model invocation.
    fn steering_input(&mut self, _messages: Vec<Message>) {}
    /// Buffered until a validated invocation request is prepared.
    fn runtime_change(&mut self, _id: ::protocol::TraceId, _change: ::mrc_wire_session::run::RuntimeChange) {}
    fn received(&self) -> &[Value] { &[] }
    fn scratch(&mut self, _view: crate::scratch::Projection) {}
    fn set_tools(&mut self, _tools: Vec<::mrc_wire_provider::turn::ToolDefinition>) {}
    fn after_turn(&mut self) -> Result<(), Failure> {
        Ok(())
    }
    /// Adapters with deferred local results checkpoint their final values before
    /// dispatch. Providers without local tools have no additional work here.
    async fn turn_recorded(
        &mut self,
        history: &mut [Entry<Self::Replay>],
        settings: &Settings,
        cancel: &CancellationToken,
        _checkpoint: impl AsyncFnMut(&[Entry<Self::Replay>], &[Value]) -> Result<(),Failure>,
    ) -> Result<Turn<Self::Replay>, Failure> {
        self.turn(history, settings, cancel).await
    }
    async fn turn(
        &mut self,
        history: &mut [Entry<Self::Replay>],
        settings: &Settings,
        cancel: &CancellationToken,
    ) -> Result<Turn<Self::Replay>, Failure>;
}
#[allow(async_fn_in_trait)]
pub trait ToolHost {
    fn dynamic_reasoning(&self) -> bool { ::mrc_wire_session::run::DEFAULT_DYNAMIC_REASONING }
    /// Buffered until a validated invocation request is prepared.
    fn runtime_change(&mut self, _id: ::protocol::TraceId, _change: ::mrc_wire_session::run::RuntimeChange) {}
    fn received(&self) -> &[Value] { &[] }
    fn artifacts(&self) -> &[crate::protocol::TurnArtifact] { &[] }
    async fn begin_turn(
        &mut self,
        _turn: usize,
        _cancel: &CancellationToken,
    ) -> Result<Vec<Message>, Failure> {
        Ok(vec![])
    }
    async fn discover(&mut self, _cancel:&CancellationToken)->Result<Vec<Message>,Failure> { Ok(vec![]) }
    async fn scratch(&mut self,_cancel:&CancellationToken)->Result<crate::scratch::Projection,Failure>{
        Ok(Default::default())
    }
    fn definitions(&self) -> Vec<::mrc_wire_provider::turn::ToolDefinition> {
        vec![]
    }
    async fn prepare_calls(
        &mut self,
        _calls: &[Call],
        _cancel: &CancellationToken,
    ) -> Result<(), Failure> {
        Ok(())
    }
    fn after_call(&mut self) -> Result<(), Failure> {
        Ok(())
    }
    async fn execute(&mut self, call: &Call, cancel: &CancellationToken) -> Result<Value, Failure>;
}

pub use mrc_invocation::failure::Failure;
pub fn failure_message(code: &str) -> &'static str {
        match code {
            "auth_failed" => "Authentication could not complete; see the linked Auth report",
            "auth_protocol_invalid" => "Auth exchange did not satisfy the credential contract",
            "auth_limit" => "Auth operation reached its declared limit",
            "turn_protocol_invalid" => "Turn exchange did not satisfy the model interaction contract",
            "execute_protocol_invalid" => "Execute exchange did not satisfy the tool execution contract",
            "turn_failed" => "Model interaction failed; see the linked Turn report",
            "execute_failed" => "Tool execution failed; see the linked Execute report",
            "recording_failed" => "Required interaction recording failed",
            "cancelled" => "Run cancelled",
            "input_invalid" | "input_incomplete" | "input_limit" => "Request does not satisfy the Run contract",
            "output_delivery_failed" => "Could not deliver the Run output",
            "signal_setup_failed" => "Could not initialize Run signal handling",
            _ => "Run could not complete the requested interaction",
        }
    }

/// Required persistence is a sequencing boundary, not an observation.
#[allow(async_fn_in_trait)]
pub trait Recorder<R> {
    /// Labels the incoming steering messages in the immediately following checkpoint.
    fn steering(&mut self, _completed:usize) {}
    async fn checkpoint(&mut self, history:&[Entry<R>], model:&[Value], execution:&[Value], artifacts:&[crate::protocol::TurnArtifact]) -> Result<(),Failure>;
}
pub struct Stateless;
impl<R> Recorder<R> for Stateless {
    async fn checkpoint(&mut self, _history:&[Entry<R>], _model:&[Value], _execution:&[Value], _artifacts:&[crate::protocol::TurnArtifact]) -> Result<(),Failure> { Ok(()) }
}
