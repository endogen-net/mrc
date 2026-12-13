//! Shape only the two conversation reads. Full inspection stays lossless.
use mrc_wire_management::tool_state::{Conversation, ConversationPage, ConversationResult};
use mrc_wire_session::{run::RecordedResponse, state, state::HistoryProjection::ConversationV1};
use protocol::validation::{Invalid, Validate};
use serde_json::{Value,json};

pub(super) fn model_result(op:&state::Operation, value:Value)->Result<Value,Invalid>{
    Ok(match op {
        state::Operation::InteractionGet{projection:ConversationV1,..}=>{
            let interaction=conversation(state::interaction_result(value)?.interaction);
            json!(ConversationResult{interaction})
        }
        state::Operation::HistoryRead{projection:ConversationV1,..}=>{
            let page=state::history_result(value)?;
            json!(ConversationPage{scope_id:page.scope_id,entries:page.entries.into_iter().map(conversation).collect(),
                through_ordinal:page.through_ordinal,next_after_ordinal:page.next_after_ordinal})
        }
        _=>value,
    })
}

fn conversation(r:state::Interaction)->Conversation {
    let mut prompts=Vec::new();
    let mut incomplete=r.legacy.is_some();
    match &r.input {
        Value::Array(items)=>for item in items {
            if item["type"]=="message" && item["message"]["role"]=="user" {
                match item["message"]["content"].as_str(){
                    Some(text)=>prompts.push(text.to_owned()), None=>incomplete=true,
                }
            }
        },
        Value::String(s)=>prompts.push(s.to_owned()),
        Value::Null=>(),
        _=>incomplete=true,
    }
    let mut received=Vec::new();
    let mut steering=Vec::new();
    for item in r.conversation.as_array().into_iter().flatten(){
        if item["kind"]=="message" && item["role"]=="user" {
            match item["content"].as_str(){
                Some(s)=>{
                    received.push(s.to_owned());
                    if let Some(n)=item["steering_after_calls"].as_u64() {
                        steering.push(mrc_wire_management::tool_state::SteeringPosition{prompt_number:received.len(),after_calls:n as usize});
                    }
                }, None=>incomplete=true,
            }
        }
    }
    // A Run receipt repeats the submitted prefix, followed by steering.
    if received.starts_with(&prompts){prompts=received;}
    else if !received.is_empty(){
        for p in &mut steering {p.prompt_number+=prompts.len();}
        incomplete=true;prompts.extend(received);
    }
    let response=serde_json::from_value::<RecordedResponse>(r.response).ok().filter(|v|v.validate().is_ok());
    let facts=response.as_ref().map(RecordedResponse::interaction_facts);
    let trace_id=response.as_ref().and_then(|r|r.facts.as_ref()).map(|f|f.trace_id);
    let mut refusal=false;
    let mut answer=None;
    if matches!(r.outcome,Some(state::Outcome::Completed)) {
        if let Some(response)=response{
            refusal=response.refusal==Some(true);
            answer=response.conversation_answer(r.history_note.as_deref());
        }
        incomplete|=answer.is_none();
    }
    Conversation{created_at:r.created_at,steering,facts,trace_id,id:r.id,scope_id:r.scope_id,ordinal:r.ordinal,actor:r.actor,lifecycle:r.lifecycle,
        outcome:r.outcome,prompts,answer,incomplete,refusal}
}
