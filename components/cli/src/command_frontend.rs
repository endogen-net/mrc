//! Owner-described independent and exact-live-instance command bindings.
//! Independent endpoints come from explicit configuration; supported-live
//! descriptions alone never establish a live route or an instance.
use std::{collections::{BTreeMap, BTreeSet, HashMap}, sync::Arc};
use serde_json::Value;
use crate::{component_commands::Commands, failure::Failure};

#[derive(Default)]
pub struct Catalogue(HashMap<BindingId, Binding>);

/// Endpoint selection is held by the binding, never resolved again at execution.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum BindingId {
    Bin { owner: String, interface: String, version: u32 },
    Live { instance: protocol::TraceId, interface: String, version: u32 },
}

impl BindingId {
    fn access(&self) -> protocol::commands::Access {
        match self { Self::Bin { .. } => protocol::commands::Access::Bin,
            Self::Live { .. } => protocol::commands::Access::Live }
    }
}

struct Binding {
    owner: String,
    operation_config:BTreeMap<String,Value>,
    operations: BTreeSet<String>,
    commands: Arc<Source>,
    config: Value,
}

pub enum Resolution {
    Display(String),
    Invoke(Invocation),
}

pub struct Invocation {
    binding: BindingId,
    commands: Arc<Source>,
    config: Value,
    input: Value,
    operation: String,
    label: String,
}

impl Invocation {
    pub fn local_payload(&self)->Option<Value>{
        match &*self.commands{Source::Local(_)=>Some(crate::live::payload(&self.operation,&self.input).expect("encoded local request")),_=>None}
    }
    pub fn render_local(&self,result:Result<Value,Failure>)->String{
        let result=result.and_then(|value|{if let Source::Local(description)=&*self.commands {crate::live::validate_result(description,&self.operation,&value)?;}Ok(value)});
        render(&self.label,result)
    }
    pub fn binding(&self) -> &BindingId { &self.binding }
    pub async fn execute(self) -> String {
        self.execute_cancellable(tokio_util::sync::CancellationToken::new()).await
    }
    pub async fn execute_cancellable(self, cancel: tokio_util::sync::CancellationToken) -> String {
        self.execute_display(cancel,None,80).await
    }
    pub async fn execute_display(self,cancel:tokio_util::sync::CancellationToken,shortcut:Option<String>,columns:usize)->String{
        let result=self.commands.call(&self.operation,self.input,self.config,crate::client::trace(),&cancel).await;
        if let (Some(name),Ok(value))=(shortcut.as_deref(),&result) {
            if let Some(rendered)=crate::friendly::render(name,value,columns){return rendered;}
        }
        render(&self.label,result)
    }

}

impl Catalogue {
    /// UI assumes standard endpoints. Discovery is not required to invoke.
    pub fn bind_endpoint(&mut self,owner:&str,commands:Commands,config:Value) {
        self.unbind(owner);
        let operations=commands.commands().iter().map(|c|c.operation.to_owned()).collect();
        self.0.insert(BindingId::Bin{owner:owner.into(),interface:"mrc-component".into(),version:1},
            Binding{operation_config:Default::default(),owner:owner.into(),operations,commands:Arc::new(Source::Independent(commands)),config});
    }
    pub fn bind_operation_config(&mut self,owner:&str,operation:&str,config:Value) {
        for binding in self.0.values_mut().filter(|b|b.owner==owner){binding.operation_config.insert(operation.into(),config.clone());}
    }
    pub fn has_owner(&self,owner:&str)->bool{self.0.values().any(|b|b.owner==owner)}
    /// JSON requests retain the direct invocation path. Explicit scalar commands
    /// need the selected owner's text mapping before parsing their input.
    pub fn owner_needing_text_mapping<'a>(&self,line:&'a str)->Option<&'a str>{
        let (mode,rest)=token(line.trim());if mode!="/bin"{return None;}
        let (owner,rest)=token(rest);let (operation,args)=token(rest);
        if !word(owner)||!word(operation)||args.is_empty()||args.starts_with('{')||args=="--help"{return None;}
        self.0.iter().any(|(id,b)|id.access()==protocol::commands::Access::Bin&&b.owner==owner&&b.operations.is_empty()).then_some(owner)
    }
    /// Explicit help may fetch descriptions. Failure leaves addressing intact.
    pub async fn describe_owner(&mut self,owner:&str)->Result<(),Failure>{
        let bindings:Vec<_>=self.0.iter().filter(|(id,b)|id.access()==protocol::commands::Access::Bin&&b.owner==owner)
            .map(|(id,b)|(id.clone(),b.commands.clone())).collect();
        for (id,source) in bindings {
            if let Source::Independent(commands)=&*source {
                let described=commands.described().await?.owner_description(owner);
                let operations=described.commands().iter().map(|c|c.operation.to_owned()).collect();
                let binding=self.0.get_mut(&id).expect("exclusive catalogue access");
                binding.commands=Arc::new(Source::Independent(described));binding.operations=operations;
            }
        }
        Ok(())
    }
    /// Replace the entire currently exposed live surface, never independent
    /// bindings. Validate off to the side so malformed updates cannot mix eras.
    pub fn replace_live(&mut self, commands:Vec<crate::live::Commands>)->Result<(),Failure>{
        let mut replacement=Self::default();
        for command in commands {
            let before=replacement.0.len();replacement.bind_live(command)?;
            if replacement.0.len()==before{return Err(Failure::new("input_invalid",false));}
        }
        // A runtime may publish this same UI. It cannot replace the local route
        // or revise the owner's contract under an existing instance identity.
        for (id,binding) in &self.0 {
            if let Source::Local(description)=&*binding.commands {
                if let Some(incoming)=replacement.0.get(id) {
                    let Source::Live(remote)=&*incoming.commands else{unreachable!()};
                    if serde_json::to_value(description).unwrap()!=serde_json::to_value(remote.description()).unwrap(){return Err(binding_error("local live description mismatch"));}
                }
                replacement.0.remove(id);
            }
        }
        self.unbind_live();self.0.extend(replacement.0);Ok(())
    }
    /// Bind only explicit semantic owners. Discovery of supported live
    /// interfaces never creates live bindings here.
    pub fn bind(&mut self, commands: Commands, config: Value) -> Result<(), Failure> {
        let mut pending: HashMap<BindingId, (String, BTreeSet<String>)> = HashMap::new();
        for capability in commands.capabilities() {
            if !word(capability.command.operation) { return Err(binding_error("conflicting command binding")); }
            if self.0.iter().any(|(id, binding)| id.access() == protocol::commands::Access::Bin
                && binding.owner == capability.owner && binding.operations.contains(capability.command.operation)) {
                return Err(binding_error("conflicting command binding"));
            }
            let id = BindingId::Bin { owner: capability.owner.into(), interface: capability.interface.into(), version: capability.version };
            pending.entry(id).or_insert_with(|| (capability.owner.into(), BTreeSet::new()))
                .1.insert(capability.command.operation.into());
        }
        if pending.keys().any(|id| self.0.contains_key(id)) { return Err(binding_error("conflicting command binding")); }
        let source = Arc::new(Source::Independent(commands));
        for (id, (owner, operations)) in pending {
            self.0.insert(id, Binding { operation_config:Default::default(),owner, operations, commands: source.clone(), config: config.clone() });
        }
        Ok(())
    }

    pub fn bind_live(&mut self, commands: crate::live::Commands) -> Result<(), Failure> {
        let description = commands.description();
        let id = BindingId::Live { instance: commands.instance_id(), interface: description.interface.clone(), version: description.version };
        let operations: BTreeSet<String> = commands.commands().iter().map(|c| c.operation.to_owned()).collect();
        if self.0.contains_key(&id) || operations.iter().any(|op| !word(op))
            || self.0.iter().any(|(key, binding)| match key {
                BindingId::Live { instance, interface, .. } if *instance == commands.instance_id() =>
                    binding.owner != commands.component() || *interface == description.interface
                        || !binding.operations.is_disjoint(&operations),
                _ => false,
            }) {
            return Err(binding_error("conflicting command binding"));
        }
        self.0.insert(id, Binding { operation_config:Default::default(),owner: commands.component().into(), operations,
            commands: Arc::new(Source::Live(commands)), config: Value::Null });
        Ok(())
    }
    pub fn independent(&self,text:&str)->bool {token(text.trim()).0=="/bin"}
    /// Retire runtime bindings while preserving this frontend's explicitly bound local owner.
    pub fn unbind_live(&mut self) { self.0.retain(|id,binding| id.access()!=protocol::commands::Access::Live || matches!(&*binding.commands,Source::Local(_))); }
    pub fn bind_local(&mut self,instance:protocol::TraceId,description:protocol::interfaces::mailbox::LiveDescription)->Result<(),Failure>{
        use protocol::validation::Validate;
        description.validate().map_err(|e|binding_error(&e.to_string()))?;
        let id=BindingId::Live{instance,interface:description.interface.clone(),version:description.version};
        if self.0.contains_key(&id) || self.0.keys().any(|key|matches!(key,BindingId::Live{instance:bound,..} if *bound==instance)) {return Err(binding_error("conflicting local instance"));}
        let operations=description.commands().map_err(|e|binding_error(&e.to_string()))?.into_iter().map(|c|c.operation.to_owned()).collect();
        for command in description.commands().expect("validated description") {jsonschema::validator_for(&command.request_schema()).map_err(|_|binding_error("invalid local schema"))?;}
        self.0.insert(id,Binding{operation_config:Default::default(),owner:description.component.clone(),operations,commands:Arc::new(Source::Local(description)),config:Value::Null});Ok(())
    }
    pub fn unbind_instance(&mut self, instance: protocol::TraceId) {
        self.0.retain(|id, _| !matches!(id, BindingId::Live { instance: bound, .. } if *bound == instance));
    }

    /// Remove independent resource bindings before selection changes. Live
    /// retirement is explicit and must not be an incidental owner-name removal.
    pub fn unbind(&mut self, owner: &str) {
        self.0.retain(|id, binding| id.access() != protocol::commands::Access::Bin || binding.owner != owner);
    }

    pub fn completions(&self) -> BTreeMap<String, Vec<String>> {
        let mut entries: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (id,binding) in &self.0 {
            let mode=match id.access(){protocol::commands::Access::Bin=>"bin",protocol::commands::Access::Live=>"live"};
            if matches!(*binding.commands,Source::Local(_)) {entries.entry("/cli".into()).or_default().extend(binding.operations.iter().cloned());continue;}
            entries.entry(format!("/{mode} {}",binding.owner)).or_default().extend(binding.operations.iter().cloned());
        }
        entries.into_iter().map(|(name, operations)| (name, operations.into_iter().collect())).collect()
    }

    /// Structured resolution. Live callers must supply an already-resolved
    /// exact instance, not request an owner-name search or bin fallback.
    pub fn invocation(&self, access: protocol::commands::Access, owner: &str,
        instance: Option<protocol::TraceId>, interface: Option<(&str, u32)>, operation: &str, input: Value)
        -> Result<Invocation, Failure> {
        use protocol::commands::Access;
        if (access == Access::Live) != instance.is_some() { return Err(binding_error("access mode and instance target disagree")); }
        let mut candidates = self.0.iter().filter(|(id, binding)| {
            let (name, version) = match id {
                BindingId::Bin { interface, version, .. } => (interface, version),
                BindingId::Live { instance: bound, interface, version } => {
                    if Some(*bound) != instance { return false; }
                    (interface, version)
                }
            };
            id.access() == access && binding.owner == owner
                && interface.is_none_or(|(expected, v)| expected == name && v == *version)
        });
        let (id, binding) = candidates.next().ok_or_else(|| binding_error("no matching command binding"))?;
        if candidates.next().is_some() { return Err(binding_error("ambiguous command binding")); }
        if !word(operation)||!input.is_object() {return Err(binding_error("expected operation and input object"));}
        if access==Access::Bin && matches!(owner,"host"|"queue"){
            // Host's client advertises its delegated Queue operations as a separate owner.
            static DATA: std::sync::OnceLock<BTreeSet<String>>=std::sync::OnceLock::new();
            let queue_data=DATA.get_or_init(||{
                let schema=protocol::interfaces::queue::submission_requests::<protocol::interfaces::tool_host::ClientConfig>();
                protocol::commands::declared(&schema,"operation",true).expect("Queue owner schema")
                    .iter().map(|command|command.operation.to_owned()).collect()
            }).contains(operation);
            if (owner=="queue")!=queue_data{return Err(binding_error("operation belongs to a different owner"));}
        }
        if access==Access::Live {crate::live::payload(operation,&input)?;}
        Ok(Invocation { binding: id.clone(), commands: binding.commands.clone(), config: binding.operation_config.get(operation).unwrap_or(&binding.config).clone(),
            input, operation: operation.into(), label: format!("{} {operation}", namespace(owner)) })
    }

    /// Help and completion consume only cached descriptions. No typing-time I/O.
    pub fn help(&self,arguments:&str)->String {
        let arguments=arguments.trim().trim_start_matches('/');
        if arguments.is_empty(){
            let mut text=String::from("Commands\n");
            for definition in crate::ui_commands::DEFINITIONS {text.push_str(&format!("  {} — {}\n",definition.usage,definition.help));}
            text.push_str("\n  /bin   Browse configured components and their operations.\n  /live  Browse running instances and their operations.\n");
            return text;
        }
        if arguments=="bin" {
            let mut text=String::new();
            for name in self.completions().keys().filter(|name|name.starts_with("/bin ")) {
                text.push_str(&format!("  {name}\n"));
            }
            if text.is_empty(){return "No configured components.\n".into();}
            return format!("Configured components\n{text}Use /bin COMPONENT to list operations.\n");
        }
        if arguments=="live" {
            let mut entries=Vec::new();
            for (id,binding) in &self.0 {
                if matches!(*binding.commands,Source::Local(_)) {continue;}
                if let BindingId::Live{instance,..}=id {
                    let mut entry=format!("  /live {}  [instance {instance}]\n",binding.owner);
                    for op in &binding.operations {entry.push_str(&format!("    {op}\n"));}
                    entries.push(entry);
                }
            }
            if entries.is_empty(){return "No live commands currently available.\n".into();}
            entries.sort();
            return format!("Live commands\n{}Use /live --instance UUID COMPONENT OPERATION when several instances match.\n",entries.concat());
        }
        let request=format!("/{} --help",arguments);
        match self.resolve(&request){Some(Resolution::Display(text))=>text,_=>"Use /help bin|live COMPONENT [OPERATION].\n".into()}
    }
    /// The client surface selects the exact local binding even if another CLI is published.
    pub fn resolve_client(&self,instance:protocol::TraceId,args:&str)->Option<Resolution>{
        match self.resolve(&format!("/live --instance {instance} cli {args}")){
            Some(Resolution::Display(message))=>Some(Resolution::Display(message.replace("/live cli","/cli"))),
            other=>other,
        }
    }
    pub fn resolve(&self,text:&str)->Option<Resolution>{
        use protocol::commands::Access;
        let (mode,mut rest)=token(text.trim());
        let access=match mode{"/bin"=>Access::Bin,"/live"=>Access::Live,_=>return None};
        let error=|reason:&str|Some(Resolution::Display(format!("{reason}. No operation was invoked.\n")));
        let mut target=None;
        if token(rest).0=="--instance" {
            if access!=Access::Live{return error("Only live operations accept an instance");}
            let (id,next)=token(token(rest).1);rest=next;
            target=match id.parse::<protocol::TraceId>(){Ok(id)=>Some(id),Err(_)=>return error("Invalid exact instance UUID")};
        }
        let (owner,rest)=token(rest);let (operation,arguments)=token(rest);
        if !word(owner){return error("Specify a component owner");}
        let bindings:Vec<_>=self.0.iter().filter(|(id,b)|id.access()==access && b.owner==owner
            && target.is_none_or(|target|matches!(id,BindingId::Live{instance,..} if *instance==target))).collect();
        if bindings.is_empty(){return error("No configured address or exact live target");}
        if operation.is_empty() || (operation=="--help" && arguments.is_empty()) {
            let mut help=format!("{mode} {owner} OPERATION [INPUT]\n");
            let mut listed=false;
            for (id,binding) in bindings {
                if let BindingId::Live{instance,interface,version}=id {help.push_str(&format!("Instance {instance}; {interface}/{version}\n"));}
                for command in binding.commands.commands(){
                    listed=true;
                    help.push_str(&format!("  {} — {}\n",command.operation,crate::input::safe(command.help)));
                }
            }
            if !listed {help.push_str("No operations described.\n");return Some(Resolution::Display(help));}
            help.push_str("Use OPERATION --help for the owner request schema and text mapping.\n");
            return Some(Resolution::Display(help));
        }
        if bindings.len()!=1{return error("Ambiguous binding; select --instance UUID");}
        let (id,binding)=bindings[0];
        let commands=binding.commands.commands();let command=commands.iter().find(|c|c.operation==operation);
        if arguments=="--help" {
            let Some(command)=command else{return error("No cached description; use /help bin COMPONENT to request one");};
            return Some(Resolution::Display(format!("{mode} {owner} {operation} — {}\nUsage: {mode} {owner} {operation} [INPUT]\nText mapping: {}\nOwner request schema (input fields):\n{}\n",
                crate::input::safe(command.help),serde_json::to_string(&command.text_mapping().expect("validated mapping")).unwrap(),
                serde_json::to_string_pretty(&command.request_schema()).unwrap())));
        }
        let input=if arguments.is_empty(){serde_json::json!({})}else if arguments.starts_with('{')||command.is_none(){
            match protocol::codec::decode_value(arguments.as_bytes(),16*1024*1024){
                Ok(input) if input.is_object()=>input,
                _=>return error("Supply one strict JSON object"),
            }
        }else{
            match command.expect("described scalar mapping").text_input(arguments){Ok(input)=>input,Err(e)=>return error(&e.to_string())}
        };
        let instance=match id{BindingId::Live{instance,..}=>Some(*instance),_=>None};
        match self.invocation(access,owner,instance,None,operation,input){
            Ok(call)=>Some(Resolution::Invoke(call)),Err(e)=>error(&format!("Command request rejected: {} at {}",e.code,e.facts.get("location").and_then(Value::as_str).unwrap_or("request"))),
        }
    }
}
/// Normalize help spellings before discovery. Ordinary invocations retain their argument text.
pub fn help_query(line: &str) -> Option<String> {
    let mut words = line.split_whitespace();
    let command = words.next()?;
    if command == "/help" {
        return Some(words.collect::<Vec<_>>().join(" ").trim_start_matches('/').to_owned());
    }
    if command=="/cli" && (words.clone().next().is_none() || line.trim_end().ends_with(" --help")) {return Some(format!("cli {}",words.filter(|w|*w!="--help").collect::<Vec<_>>().join(" ")).trim().to_owned());}
    if !matches!(command, "/bin" | "/live") { return None; }
    let args = words.collect::<Vec<_>>();
    let target = match args.as_slice() {
        ["--instance", _, rest @ ..] if command == "/live" => rest,
        rest => rest,
    };
    match target {
        [] | [_] | [_, "--help"] | [_, _, "--help"] => {
            let mut query = vec![&command[1..]];
            query.extend_from_slice(args.strip_suffix(&["--help"]).unwrap_or(&args));
            Some(query.join(" "))
        }
        _ => None,
    }
}

fn token(text:&str)->(&str,&str){match text.find(char::is_whitespace){Some(end)=>(&text[..end],text[end..].trim()),None=>(text,"")}}
fn word(text:&str)->bool{protocol::commands::identifier(text)}
pub fn is_namespace(text:&str)->bool{matches!(text,"/bin"|"/live")}
fn namespace(owner:&str)->String{owner.into()}

enum Source {Independent(Commands),Live(crate::live::Commands),Local(protocol::interfaces::mailbox::LiveDescription)}
impl Source {
 fn commands(&self)->Vec<protocol::commands::Command<'_>>{match self{Self::Independent(c)=>c.commands(),Self::Live(c)=>c.commands(),Self::Local(d)=>d.commands().expect("validated description")}}
 async fn call(&self,op:&str,input:Value,config:Value,id:protocol::TraceId,cancel:&tokio_util::sync::CancellationToken)->Result<Value,Failure>{match self{Self::Independent(c)=>c.call_cancellable(op,input,config,id,cancel).await,Self::Live(c)=>c.call_consuming(op,input,id).await,Self::Local(_)=>Err(binding_error("Local invocation must be applied by its owning session"))}}
}
fn binding_error(reason:&str)->Failure{Failure::new("input_invalid",false).context("location",reason)}

fn render(label:&str,result:Result<Value,Failure>)->String{
    match result{
        Ok(value)=>format!("{label}\n{}\n",serde_json::to_string_pretty(&value).expect("JSON result")),
        Err(error)=>{error.observation();format!("{label} did not complete: {}{}. Facts: {}\n",error.code,if error.uncertain{"; effects unconfirmed; inspect before retrying"}else{""},serde_json::json!(error.facts))},
    }
}
