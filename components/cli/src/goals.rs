//! Goal executable boundary. No SQL or direct access to component storage.
use protocol::{
    TraceId,
    interfaces::{goal::Operation, invocation::Endpoint},
};
use serde_json::{Value, json};
#[derive(Clone)]
pub struct Goals {
    pub endpoint: Endpoint,
    pub database: String,
}
use crate::failure::Failure;
impl Goals {
    /// Persist each public allocation before proceeding. Never retry a mutation
    /// after an uncertain receipt or delete another owner's data to compensate.
    pub async fn associate(&self, mut goal: protocol::interfaces::goal::Goal, host_path: &std::path::Path) -> Result<protocol::interfaces::goal::Goal, Failure> {
        use protocol::interfaces::host::{Command,Reply};
        if !goal.active {return Err(Failure::new("goal_inactive",false));}
        if goal.resources.session_id.is_none() {
            let reply=crate::client::control(host_path,crate::client::trace(),Command::OpenSession{}).await?;
            let Reply::SessionOpened{session_id}=reply else{return Err(Failure::new("dependency_error",true).context("operation","open_session"));};
            let mut resources=goal.resources.clone();resources.session_id=Some(session_id.clone());
            goal=self.resources_set(&goal,resources).await.map_err(|e|e.context("allocated_session_id",session_id))?;
        }
        Ok(goal)
    }
    pub async fn associate_queue(&self, mut goal:protocol::interfaces::goal::Goal,host_path:&std::path::Path)
        -> Result<protocol::interfaces::goal::Goal,Failure>{
        if goal.resources.queue_id.is_none() {
            let reply=crate::client::queue_data(host_path,protocol::interfaces::queue::SubmissionCommand::QueueCreate{name:None}).await?;
            let protocol::interfaces::queue::SubmissionResult::Created{queue_id}=reply else{return Err(Failure::new("dependency_error",true).context("operation","queue_create"));};
            let mut resources=goal.resources.clone();resources.queue_id=Some(queue_id.clone());
            goal=self.resources_set(&goal,resources).await.map_err(|e|e.context("allocated_queue_id",queue_id))?;
        }
        Ok(goal)
    }
    pub async fn resources_set(&self, goal: &protocol::interfaces::goal::Goal, resources: protocol::interfaces::goal::Resources) -> Result<protocol::interfaces::goal::Goal, Failure> {
        let result=self.call(Operation::GoalResourcesSet{goal:protocol::interfaces::goal::Selector::Id{id:goal.id.clone()},expected_revision:goal.revision,resources:resources.clone()},crate::client::trace()).await?;
        let updated=serde_json::from_value::<protocol::interfaces::goal::GoalResult>(result)
            .map(|result|result.goal).map_err(|_|Failure::new("dependency_error",true))?;
        if updated.id!=goal.id || goal.revision.checked_add(1)!=Some(updated.revision) || updated.resources!=resources {
            return Err(Failure::new("dependency_error",true).context("operation","goal_resources_set"));
        }
        Ok(updated)
    }
    pub async fn call(&self, operation: Operation, trace: TraceId) -> Result<Value, Failure> {
        let mut input = serde_json::to_value(&operation).expect("Goal operation");
        let op = input.as_object_mut().unwrap().remove("op").unwrap();
        let commands = crate::component_commands::Commands::configured(self.endpoint.clone(), "mrc-goal");
        let result = commands.call(op.as_str().expect("Goal operation"), input,
            json!({"database_path":self.database}), trace).await?;
        protocol::interfaces::goal::validate_result(&operation, &result)
            .map_err(|_| Failure::new("dependency_error", matches!(&operation,Operation::GoalResourcesSet{..})))?;
        Ok(result)
    }
    pub async fn get(
        &self,
        selector: protocol::interfaces::goal::Selector,
    ) -> Result<protocol::interfaces::goal::Goal, Failure> {
        let value = self
            .call(
                Operation::GoalGet {
                    goal: selector.clone(),
                },
                crate::client::trace(),
            )
            .await?;
        let goal = serde_json::from_value::<protocol::interfaces::goal::GoalResult>(value)
            .map_err(|_| Failure::new("dependency_error", false))?
            .goal;
        let matches = match selector {
            protocol::interfaces::goal::Selector::Id { id } => goal.id == id,
            protocol::interfaces::goal::Selector::Name { name } => goal.definition.name == name,
        };
        if !matches {
            return Err(Failure::new("dependency_error", false));
        }
        Ok(goal)
    }
    /// Names are resolved first; only not-found permits an ID lookup.
    pub async fn resolve(&self, value: &str) -> Result<protocol::interfaces::goal::Goal, Failure> {
        use protocol::interfaces::goal::Selector;
        match self.get(Selector::Name { name: value.into() }).await {
            Err(error) if !error.uncertain && error.dependency_terminal.as_ref().is_some_and(|t|
                t.component == "mrc-goal" && t.code == "not_found") => {
                self.get(Selector::Id { id: value.into() }).await
            }
            result => result,
        }
    }
    pub async fn list(&self) -> Result<Vec<protocol::interfaces::goal::Goal>, Failure> {
        self.list_status(protocol::interfaces::goal::StatusFilter::Active).await
    }
    pub async fn list_status(&self,status:protocol::interfaces::goal::StatusFilter) -> Result<Vec<protocol::interfaces::goal::Goal>, Failure> {
        let mut goals = Vec::new();
        let mut after_id = None;
        loop {
            let value = self
                .call(
                    Operation::GoalList {
                        status,
                        location: None,
                        after_id: after_id.clone(),
                        limit: 1000,
                    },
                    crate::client::trace(),
                )
                .await?;
            let page: protocol::interfaces::state::Page<protocol::interfaces::goal::Goal> =
                serde_json::from_value(value)
                    .map_err(|_| Failure::new("dependency_error", false))?;
            goals.extend(page.entries);
            let Some(next) = page.next_after_id else {
                break;
            };
            if after_id.as_ref().is_some_and(|after| after >= &next) {
                return Err(Failure::new("dependency_error", false));
            }
            after_id = Some(next);
        }
        Ok(goals)
    }
}
