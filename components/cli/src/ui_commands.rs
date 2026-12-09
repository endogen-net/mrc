//! CLI-only spellings. Components receive canonical requests, never these names.
//! No runtime capability checks, alias configuration, or domain validation here.
use protocol::{commands::Access, TraceId};
use serde_json::{json, Value};

pub struct Definition {
    pub name: &'static str,
    pub usage: &'static str,
    pub help: &'static str,
}
pub const DEFINITIONS: &[Definition] = &[
    Definition {name:"/status",usage:"/status",help:"Show the selected session and its current execution."},
    Definition {name:"/scratch",usage:"/scratch [run|goal]",help:"Show current Run notes and progress, Goal note summaries, or both."},
    Definition {name:"/inspect",usage:"/inspect [general|runs|[run N] tool [call|result] SELECTOR]",help:"Inspect a Run by Goal history ordinal. Tool numbers start at 1. Use previous, next, +3, -3, 11-14 or 11,12,14."},
    Definition {name:"/cmd",usage:"/cmd [list|show NAME|run NAME]",help:"List, inspect or execute a command saved with this Goal."},
    Definition {name:"/pause",usage:"/pause",help:"Pause before the next model or tool dispatch."},
    Definition {name:"/resume",usage:"/resume",help:"Continue this paused invocation."},
    Definition {name:"/cancel",usage:"/cancel",help:"Ask Host to cancel the current exact activity."},
    Definition {name:"/account",usage:"/account [ACCOUNT_ID]",help:"Inspect the Auth account-data default or the specified account."},
    Definition {name:"/quota",usage:"/quota [ACCOUNT_ID]",help:"Query usage for the Auth account-data default or the specified account."},
    Definition {name:"/queue",usage:"/queue [list|add TEXT|edit NUMBER TEXT|delete NUMBER|restore NUMBER|start|stop|auto on|auto off]",help:"Inspect or change the selected Goal collection. Add stores the prompt. Start requests execution. Auto controls continuation."},
    Definition {name:"/q",usage:"/q [ACTION]",help:"Short form of /queue."},
    Definition { name: "/goal", usage: "/goal [NAME|ID|-]", help: "Choose a Goal, select one explicitly, or return to the previous Goal with -." },
    Definition { name: "/goals", usage: "/goals", help: "List the first 100 active Goals." },
    Definition { name: "/reasoning", usage: "/reasoning EFFORT", help: "Request reasoning effort for the current exact Run, from its next model invocation." },
    Definition { name: "/future-reasoning", usage: "/future-reasoning [EFFORT|reset]", help: "Inspect or change this UI's reasoning override for future submissions, not the active Run." },
    Definition { name: "/steer", usage: "/steer TEXT", help: "Send literal steering text to the current exact Run." },
    Definition { name: "/env", usage: "/env [NAME]", help: "Choose a registered environment or switch directly. Closes this client without cancelling admitted work." },
    Definition { name: "/wizard", usage: "/wizard [global|NAME|ID]", help: "Resume a Goal's Wizard or the independent global Wizard. /clear inside Wizard resets context, not logs." },
    Definition { name: "/consolidate", usage: "/consolidate", help: "Submit consolidation for the selected Goal. Acceptance is not completion." },
    Definition { name: "/last", usage: "/last", help: "Read the latest answer for the selected Goal." },
    Definition { name: "/stats", usage: "/stats [context|history|consolidation|run|turn]", help: "Read a retained UI observation; defaults to context, not live State totals." },
    Definition { name: "/detach", usage: "/detach", help: "Detach this UI without cancelling admitted work." },
];

#[derive(Clone, Copy)]
pub struct Context<'a> {
    pub cli: TraceId,
    pub run: Option<TraceId>,
    pub goal: &'a str,
    pub session: Option<&'a str>,
    pub queue: Option<&'a str>,
}
#[derive(Debug, PartialEq)]
pub struct Request {
    pub access: Access,
    pub owner: &'static str,
    pub instance: Option<TraceId>,
    pub operation: &'static str,
    pub input: Value,
}
impl Request {
    pub fn resolve(self, catalogue: &crate::command_frontend::Catalogue)
        -> Result<crate::command_frontend::Invocation, crate::failure::Failure> {
        catalogue.invocation(self.access,self.owner,self.instance,None,self.operation,self.input)
    }
}
pub enum Parsed { Help(String), Request(Request) }
pub fn definition(name: &str) -> Option<&'static Definition> {
    DEFINITIONS.iter().find(|d|d.name==name)
}
pub fn help(definition: &Definition) -> String {
    format!("{}\n{}\n",definition.usage,definition.help)
}
fn selector(text: &str) -> Value {
    if text.parse::<TraceId>().is_ok() {json!({"id":text})} else {json!({"name":text})}
}
/// Only parse the UI syntax and resolve its context. Owners validate meaning.
pub fn parse(text: &str, context: Context<'_>) -> Option<Result<Parsed, String>> {
    let text=text.trim();
    let (name,arguments)=text.split_once(char::is_whitespace).map(|(n,a)|(n,a.trim())).unwrap_or((text,""));
    let definition=definition(name)?;
    if arguments=="--help" {return Some(Ok(Parsed::Help(help(definition))));}
    let local=|operation,input|Request {access:Access::Live,owner:"cli",instance:Some(context.cli),operation,input};
    let run=|operation,input|context.run.map(|id|Request {access:Access::Live,owner:"run",instance:Some(id),operation,input})
        .ok_or_else(||"No current Run target. No command was sent.\n".to_string());
    let usage=||Err(format!("Use {}\n",definition.usage));
    let bin=|owner,operation,input|Request{access:Access::Bin,owner,instance:None,operation,input};
    let request=match name {
        "/status" if arguments.is_empty()=>context.session.map(|session|bin("host","session_execution",json!({"session_id":session}))).ok_or_else(||"No selected session.\n".into()),
        "/scratch" if matches!(arguments,""|"run"|"goal")=>Ok(local("scratch",json!({
            "goal_id":context.goal,"scope":if arguments.is_empty(){"both"}else{arguments}
        }))),
        "/inspect"=>Ok(local("inspect",json!({"goal_id":context.goal,"query":arguments}))),
        "/cmd"=>{
            let mut words=arguments.split_whitespace();
            let action=words.next().unwrap_or("list");
            let name=words.next();
            if words.next().is_some() || !matches!((action,name),("list",None)|("show"|"run",Some(_))){usage()}
            else{Ok(local("goal_command",json!({"goal_id":context.goal,"action":action,"name":name})))}
        }
        "/pause"|"/resume" if arguments.is_empty()=>run(if name=="/pause"{"pause"}else{"resume"},json!({})),
        "/cancel" if arguments.is_empty()=>context.run.map(|id|bin("host","activity_cancel",json!({"invocation_id":id}))).ok_or_else(||"No unique current activity to cancel.\n".into()),
        "/quota"|"/account" if !arguments.contains(char::is_whitespace)=>{
            let mut input=json!({"query":{"source":if name=="/quota"{"usage"}else{"identity"}}});
            if !arguments.is_empty(){input["account_id"]=json!(arguments);}
            Ok(bin("auth","account_query",input))
        }
        "/queue"|"/q"=>{
            let Some(id)=context.queue else {return Some(Err("No managed collection is selected for this runtime and Goal.\n".into()));};
            let (action,arg)=arguments.split_once(char::is_whitespace).map(|(a,s)|(a,s.trim_start())).unwrap_or((arguments,""));
            let prepare=|action|bin("submit","queue",json!({"queue_id":id,"action":action}));
            match (action,arg) {
                (""|"list","")=>Ok(bin("host","queue_status",json!({"queue_id":id}))),
                ("add",text) if !text.is_empty()=>Ok(local("queue_append",json!({"queue_id":id,"goal_id":context.goal,"prompt":text}))),
                ("start","")=>context.session.map(|s|prepare(json!({"action":"start","session_id":s}))).ok_or_else(||"No selected session.\n".into()),
                ("stop","")=>Ok(prepare(json!({"action":"stop"}))),
                ("auto","on"|"off")=>Ok(bin("host","queue_autostart",json!({"queue_id":id,"on":arg=="on"}))),
                ("delete"|"restore",number)=>match number.parse::<i64>() {
                    Ok(n) if n>0=>Ok(if action=="delete"{prepare(json!({"action":"delete","number":n,"session_id":context.session}))}
                        else{bin("queue","queue_restore",json!({"queue_id":id,"number":n}))}),
                    _=>usage(),
                },
                ("edit",rest)=>match rest.split_once(char::is_whitespace).and_then(|(n,s)|Some((n.parse::<i64>().ok()?,s.trim_start()))){
                    Some((n,text)) if n>0 && !text.is_empty()=>Ok(prepare(json!({"action":"edit","number":n,"prompt":text}))),
                    _=>usage(),
                },
                _=>usage(),
            }
        }
        "/goal"=>Ok(match arguments {
            ""=>local("goal_choose",json!({})),
            "-"=>local("goal_previous",json!({})),
            name=>local("goal_select",json!({"goal":selector(name)})),
        }),
        "/goals" if arguments.is_empty()=>Ok(Request {access:Access::Bin,owner:"goal",instance:None,operation:"goal_list",input:json!({"limit":100})}),
        "/reasoning" if !arguments.is_empty()&&!arguments.contains(char::is_whitespace)=>run("set_reasoning_effort",json!({"effort":arguments})),
        "/future-reasoning"=>match arguments {
            ""=>Ok(local("future_settings",json!({}))),
            "reset"=>Ok(local("future_reasoning_reset",json!({}))),
            effort if !effort.contains(char::is_whitespace)=>Ok(local("future_reasoning_set",json!({"effort":effort}))),
            _=>usage(),
        },
        "/steer" if !arguments.is_empty()=>run("steering",json!({"text":arguments})),
        "/env" if !arguments.contains(char::is_whitespace)=>Ok(local("environment_switch",json!({"name":if arguments.is_empty(){None}else{Some(arguments)}}))),
        "/wizard" if arguments.is_empty()=>Ok(local("spawn",json!({"name":"wizard"}))),
        "/wizard"=>Ok(local("wizard_open",json!({"goal":if arguments=="global" {Value::Null}else{selector(if arguments.is_empty(){context.goal}else{arguments})}}))),
        "/consolidate" if arguments.is_empty()=>Ok(local("consolidate",json!({"goal_id":context.goal}))),
        "/last" if arguments.is_empty()=>Ok(local("last_answer",json!({"goal_id":context.goal}))),
        "/stats"=>
            Ok(local("measurement",json!({"view":if arguments.is_empty(){"context"}else{arguments}}))),
        "/detach" if arguments.is_empty()=>Ok(local("detach",json!({}))),
        _=>usage(),
    };
    Some(request.map(Parsed::Request))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn context()->Context<'static>{Context{session:Some("session"),queue:Some("queue"),cli:"00000000-0000-4000-8000-000000000001".parse().unwrap(),run:Some("00000000-0000-4000-8000-000000000002".parse().unwrap()),goal:"00000000-0000-4000-8000-000000000003"}}
    fn request(text:&str)->Request{let Parsed::Request(r)=parse(text,context()).unwrap().unwrap()else{panic!("request")};r}
    #[test]
    fn spellings_only_construct_canonical_requests(){
        for (text,owner,operation,input) in [
            ("/goal","cli","goal_choose",json!({})),
            ("/goal -","cli","goal_previous",json!({})),
            ("/goal /projects/example","cli","goal_select",json!({"goal":{"name":"/projects/example"}})),
            ("/goals","goal","goal_list",json!({"limit":100})),
            ("/pause","run","pause",json!({})),
            ("/resume","run","resume",json!({})),
            ("/scratch","cli","scratch",json!({"scope":"both","goal_id":context().goal})),
            ("/scratch run","cli","scratch",json!({"scope":"run","goal_id":context().goal})),
            ("/scratch goal","cli","scratch",json!({"scope":"goal","goal_id":context().goal})),
            ("/inspect tool result -3","cli","inspect",json!({"query":"tool result -3","goal_id":context().goal})),
            ("/cmd list","cli","goal_command",json!({"goal_id":context().goal,"action":"list","name":null})),
            ("/reasoning future-effort","run","set_reasoning_effort",json!({"effort":"future-effort"})),
            ("/future-reasoning","cli","future_settings",json!({})),
            ("/future-reasoning high","cli","future_reasoning_set",json!({"effort":"high"})),
            ("/future-reasoning reset","cli","future_reasoning_reset",json!({})),
            ("/steer literal \"quoted\"  text","run","steering",json!({"text":"literal \"quoted\"  text"})),
            ("/env","cli","environment_switch",json!({"name":null})),
            ("/env other","cli","environment_switch",json!({"name":"other"})),
            ("/wizard","cli","spawn",json!({"name":"wizard"})),
            ("/wizard global","cli","wizard_open",json!({"goal":null})),
            ("/consolidate","cli","consolidate",json!({"goal_id":context().goal})),
            ("/last","cli","last_answer",json!({"goal_id":context().goal})),
            ("/stats","cli","measurement",json!({"view":"context"})),
            ("/stats history","cli","measurement",json!({"view":"history"})),
            ("/stats turn","cli","measurement",json!({"view":"turn"})),
            ("/detach","cli","detach",json!({})),
        ] {
            let r=request(text);assert_eq!((r.owner,r.operation,r.input),(owner,operation,input));
            assert_eq!(r.instance,match owner{"run"=>context().run,"cli"=>Some(context().cli),_=>None});
        }
    }
    #[test]
    fn standard_shorthands_construct_valid_owner_inputs(){
        use protocol::validation::Validate;
        for text in ["/goal","/goal -","/goal /projects/example","/future-reasoning","/future-reasoning high","/future-reasoning reset","/env","/env other","/wizard","/wizard global","/consolidate","/last","/stats","/stats history","/stats turn","/detach"] {
            let r=request(text);let mut input=r.input;input["type"]=json!(r.operation);
            let command:mrc_wire_session::cli::LiveCommand=serde_json::from_value(input).unwrap();
            command.validate().unwrap();
        }
        for text in ["/reasoning high","/steer literal text"] {
            let r=request(text);let mut input=r.input;input["type"]=json!(r.operation);
            let command:mrc_wire_session::run::RuntimeControl=serde_json::from_value(input).unwrap();
            command.validate().unwrap();
        }
        let r=request("/goals");let mut input=r.input;input["op"]=json!(r.operation);
        let command:mrc_wire_session::goal::Operation=serde_json::from_value(input).unwrap();
        command.validate().unwrap();
    }
    #[test]
    fn shell_statistics_shortcut_has_no_owner_operation() {
        assert!(!help(definition("/stats").unwrap()).contains("exec"));
        let r = request("/stats exec");
        assert_eq!(r.operation, "measurement");
        let mut input = r.input; input["type"] = json!(r.operation);
        assert!(serde_json::from_value::<mrc_wire_session::cli::LiveCommand>(input).is_err());
    }
    #[test]
    fn ui_does_not_validate_owner_values_or_require_advertised_support(){
        let mut catalogue=crate::command_frontend::Catalogue::default();
        catalogue.bind_local(context().cli,mrc_wire_session::cli::live_description()).unwrap();
        assert!(request("/stats future-view").resolve(&catalogue).is_ok());
        assert!(request("/future-reasoning future-effort").resolve(&catalogue).is_ok());
    }
    #[test]
    fn addressing_and_ui_syntax_errors_do_not_fallback(){
        let mut c=context();c.run=None;
        assert!(parse("/reasoning high",c).unwrap().is_err());
        assert!(parse("/steer message",c).unwrap().is_err());
        for text in ["/steer","/reasoning","/last extra","/detach extra","/goals extra"]{assert!(parse(text,context()).unwrap().is_err());}
        assert!(parse("/unknown",context()).is_none());
        for d in DEFINITIONS {assert!(matches!(parse(&format!("{} --help",d.name),c),Some(Ok(Parsed::Help(_)))));}
    }
}
