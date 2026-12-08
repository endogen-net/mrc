/// Structural invocation failure. Domain callers own their error codes and public messages.
#[derive(Debug, Clone)]
pub struct Failure {
    pub code: &'static str,
    pub uncertain: bool,
    pub links:crate::dependency_records::Links,
}
impl Failure {
    pub fn observed(mut self,reports:&protocol::observation::ObservedReports)->Self{self.links.merge(crate::dependency_records::Links::observed(reports));self}
    pub fn dependency(mut self,reference:protocol::report::ObservationRef)->Self{self.links.merge(crate::dependency_records::Links{causes:vec![],dependencies:vec![reference]});self}
    pub fn caused(mut self,id:Option<String>)->Self{if let Some(id)=id{if !self.links.causes.contains(&id){self.links.causes.push(id);}}self}

    pub fn new(code: &'static str) -> Self {
        Self {
            code,
            uncertain: false,links:Default::default(),
        }
    }
    pub fn uncertain(code: &'static str) -> Self {
        Self {
            code,
            uncertain: true,links:Default::default(),
        }
    }
}

