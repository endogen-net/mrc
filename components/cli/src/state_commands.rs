//! Explicit State resource binding from Setup's public profile interface.
//! No State storage access or runtime execution is needed for discovery.
use crate::{client, component, component_commands::Commands, failure::Failure, runtime};
use protocol::{
    interfaces::{goal::Goal, setup},
    validation::Validate,
};
use serde_json::{Value, json};
use std::path::Path;

fn failed() -> Failure {
    Failure::new("dependency_error", false)
}

fn envelope(operation: &str, input: Value) -> Value {
    json!({"protocol":"mrc-component","version":1,"trace_id":client::trace(),
        "operation":operation,"input":input,"config":{}})
}

/// Setup interprets the profile. The same configured resource and client route
/// serve human aliases and the independent command frontend. Scope arguments
/// remain explicit owner inputs; a Goal is only the UI's source of configuration.
pub async fn resolve(directory: &Path, goal: &Goal, auth:&Path) -> Result<Option<(Commands, Value)>, Failure> {
    resolve_configured(directory,goal,auth,&json!({})).await
}
pub async fn resolve_configured(directory:&Path,goal:&Goal,auth:&Path,config:&Value)->Result<Option<(Commands,Value)>,Failure>{
    let profile=profile_configured(directory,goal,auth,config).await?;
    let Some(context)=profile.runtime.context else{return Ok(None);};
    let source=context.config.state;
    Ok(Some((Commands::configured(source.endpoint,"mrc-state"),serde_json::to_value(source.config).map_err(|_|failed())?)))
}
pub async fn profile(directory:&Path,goal:&Goal,auth_dir:&Path)->Result<setup::Profile,Failure>{
    profile_configured(directory,goal,auth_dir,&json!({})).await
}
pub async fn profile_configured(directory:&Path,goal:&Goal,auth_dir:&Path,config:&Value)->Result<setup::Profile,Failure>{
    let mut account=goal.definition.account.clone();
    if account.is_none() && goal.definition.runtime_ref=="default" {
        use protocol::interfaces::auth;
        let mut request=envelope("default_get",json!({}));
        request["config"]=json!({"directory":auth_dir});
        let default=component::call(&runtime::endpoint("mrc-auth")?,"mrc-auth",
            request,auth::MAX_REQUEST_BYTES,auth::MAX_RESPONSE_BYTES,30).await?;
        account=serde_json::from_value::<auth::DefaultResult>(default).map_err(|_|failed())?.default_account;
    }
    let input = setup::ResolveInput {
        directory: directory.into(),
        name: goal.definition.runtime_ref.clone(),
        account,
    };
    input.validate().map_err(|_| failed())?;
    let mut request=envelope("profile_get",serde_json::to_value(input).map_err(|_|failed())?);
    request["config"]=config.clone();
    let value = component::call(
        &runtime::endpoint("mrc-setup")?,
        "mrc-setup",
        request,
        setup::MAX_REQUEST,
        setup::MAX_RESPONSE,
        30,
    )
    .await?;
    let profile: setup::Profile = serde_json::from_value(value).map_err(|_| failed())?;
    profile.validate().map_err(|_| failed())?;
    if profile.name != goal.definition.runtime_ref {
        return Err(failed());
    }
    Ok(profile)
}
