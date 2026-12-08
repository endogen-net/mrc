//! Selected live output contracts. No sockets, threads, clocks or publication runtime.
use serde::{Deserialize, Serialize};
use crate::{TraceId, validation::{Invalid, Validate}};

pub const VERSION: u8 = 2;
/// Maximum number of live receiver registrations admitted by Host.
pub const MAX_TARGETS: usize = 256;
pub const MAX_RECORD: usize = 34 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Kind { Diagnostic, Error, Warning, Text, Result, Lifecycle, Data }
impl Kind { pub fn name(self)->&'static str {match self {Self::Diagnostic=>"diagnostic",Self::Error=>"error",Self::Warning=>"warning",Self::Text=>"text",Self::Result=>"result",Self::Lifecycle=>"lifecycle",Self::Data=>"data"}} }

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    #[schemars(length(min = 1, max = 7), extend("uniqueItems" = true))]
    #[schemars(extend("x-mrc-sensitive" = false, "description" = "Kinds."))]
    pub kinds: Vec<Kind>,
    /// Empty selects every component. Names are public emitter identities.
    #[serde(default)]
    #[schemars(length(max = 64))]
    #[schemars(extend("x-mrc-sensitive" = false, "description" = "Components."))]
    pub components: Vec<String>,
    /// Open owner-defined surface names. Empty selects all; unknown names match nothing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(length(max = 64))]
    #[schemars(extend("x-mrc-sensitive" = false, "description" = "Open source surface names; empty selects all."))]
    pub surfaces: Vec<String>,
    /// RFC 6901 pointers into source data. Empty selects the root; absent fields are silent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(length(max = 128))]
    #[schemars(extend("x-mrc-sensitive" = false, "description" = "RFC 6901 source pointers; missing fields are silent."))]
    pub fields: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Target {
    #[schemars(length(min = 1, max = 128), regex(pattern = "^[A-Za-z0-9_.-]+$"))]
    #[schemars(extend("x-mrc-sensitive" = false, "description" = "Id."))]
    /// Receiver-local framing label; registration identity is socket_path.
    pub id: String,
    #[schemars(regex(pattern = "^/[^\\u0000]*$"))]
    #[schemars(extend("x-mrc-sensitive" = true, "description" = "Socket path."))]
    pub socket_path: String,
    /// Prepared per-emitter producer addresses. Receiver identity remains socket_path.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    #[schemars(extend("x-mrc-sensitive"=true))]
    pub producer_sockets: std::collections::BTreeMap<String,String>,
    #[schemars(extend("x-mrc-sensitive" = false, "description" = "Select."))]
    pub select: Selection,
}
impl Selection {
    pub fn references<'a>(&self,payload:&'a serde_json::Value)->std::collections::BTreeMap<String,&'a serde_json::Value> {
        if self.fields.is_empty(){return std::collections::BTreeMap::from([(String::new(),payload)]);}
        self.fields.iter().filter_map(|p|payload.pointer(p).map(|v|(p.clone(),v))).collect()
    }

    pub fn values(&self,payload:&serde_json::Value)->std::collections::BTreeMap<String,serde_json::Value> {
        if self.fields.is_empty(){return std::collections::BTreeMap::from([(String::new(),payload.clone())]);}
        self.fields.iter().filter_map(|p|payload.pointer(p).map(|v|(p.clone(),v.clone()))).collect()
    }
}
pub fn pointer(value:&str)->Result<(),Invalid> {
    if value.len()>4096 || (!value.is_empty()&&!value.starts_with('/')) {return Err(Invalid("invalid output field pointer"));}
    let mut chars=value.chars();
    while let Some(c)=chars.next(){if c=='~'&&!matches!(chars.next(),Some('0'|'1')){return Err(Invalid("invalid output field escape"));}}
    Ok(())
}
impl Target {
    pub fn selects_surface(&self,component:&str,kind:Kind,surface:&str)->bool {
        self.selects(component,kind)&&(self.select.surfaces.is_empty()||self.select.surfaces.iter().any(|s|s==surface))
    }
    pub fn selects(&self, component: &str, kind: Kind) -> bool {
        self.select.kinds.contains(&kind) &&
            (self.select.components.is_empty() || self.select.components.iter().any(|c| c == component))
    }
}
impl Validate for Target {
    fn validate(&self) -> Result<(), Invalid> {
        identifier(&self.id)?;
        if self.producer_sockets.len()>64 {return Err(Invalid("too many producer sockets"));}
        for (component,path) in &self.producer_sockets {
            identifier(component)?;
            crate::interfaces::runtime_gate::socket(std::path::Path::new(path))?;
        }
        if !self.socket_path.starts_with('/') || self.socket_path.contains('\0') ||
            std::os::unix::net::SocketAddr::from_pathname(&self.socket_path).is_err() {
            return Err(Invalid("invalid output socket address"));
        }
        if self.select.kinds.is_empty() || self.select.kinds.len() > 7 || self.select.components.len() > 64 || self.select.surfaces.len()>64 || self.select.fields.len()>128 {
            return Err(Invalid("invalid output selection"));
        }
        for (index, kind) in self.select.kinds.iter().enumerate() {
            if self.select.kinds[..index].contains(kind) { return Err(Invalid("duplicate output kind")); }
        }
        for names in [&self.select.components,&self.select.surfaces] {
            for (i,name) in names.iter().enumerate(){identifier(name)?;if names[..i].contains(name){return Err(Invalid("duplicate output name"));}}
        }
        for (i,path) in self.select.fields.iter().enumerate(){pointer(path)?;if self.select.fields[..i].contains(path){return Err(Invalid("duplicate output field"));}}
        Ok(())
    }
}
pub fn identifier(value: &str) -> Result<(), Invalid> {
    if value.is_empty() || value.len() > 128 || !value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')) {
        return Err(Invalid("invalid output identifier"));
    }
    Ok(())
}
pub fn validate_targets(targets: &[Target]) -> Result<(), Invalid> {
    // Fanout is bounded by the containing component's encoded request/response
    // limit, not a smaller receiver-count limit unrelated to Host admission.
    if targets.len() > MAX_TARGETS { return Err(Invalid("too many output targets")); }
    let mut sockets = std::collections::HashSet::new();
    for target in targets {
        target.validate()?;
        if !sockets.insert(&target.socket_path) { return Err(Invalid("duplicate output target")); }
    }
    Ok(())
}

/// Required internal products keep stdout. Hosted actions explicitly select targets.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ResultDelivery { #[default] Stdout, Targets }
impl ResultDelivery { pub fn is_stdout(&self) -> bool { *self == Self::Stdout } }

#[derive(Clone, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Record<V=serde_json::Value> {
    #[schemars(extend("x-mrc-sensitive" = false, "description" = "Protocol."))]
    pub protocol: Protocol,
    #[schemars(extend("const" = 2))]
    #[schemars(extend("x-mrc-sensitive" = false, "description" = "Version."))]
    pub version: u8,
    #[schemars(extend("x-mrc-sensitive" = false, "description" = "Trace id."))]
    pub trace_id: TraceId,
    #[schemars(extend("x-mrc-sensitive" = false, "description" = "Timestamp ms."))]
    pub timestamp_ms: i64,
    #[schemars(length(min = 1, max = 128), regex(pattern = "^[A-Za-z0-9_.-]+$"))]
    #[schemars(extend("x-mrc-sensitive" = false, "description" = "Target id."))]
    pub target_id: String,
    #[schemars(length(min = 1, max = 128), regex(pattern = "^[A-Za-z0-9_.-]+$"))]
    #[schemars(extend("x-mrc-sensitive" = false, "description" = "Component."))]
    pub component: String,
    #[schemars(length(min = 1, max = 128), regex(pattern = "^[A-Za-z0-9_.-]+$"))]
    #[schemars(extend("x-mrc-sensitive" = false, "description" = "Instance id."))]
    pub instance_id: String,
    #[schemars(extend("x-mrc-sensitive" = false, "description" = "Kind."))]
    pub kind: Kind,
    /// Open owner-defined surface; adding a surface requires no transport change.
    #[schemars(length(min = 1, max = 128), regex(pattern = "^[A-Za-z0-9_.-]+$"))]
    #[schemars(extend("x-mrc-sensitive" = false, "description" = "Owner-defined source surface."))]
    pub surface: String,
    /// Pointer -> original JSON value. The empty pointer means the complete source payload.
    #[schemars(length(min = 1, max = 128))]
    #[schemars(extend("x-mrc-sensitive" = true, "description" = "Selected native values keyed by JSON pointer."))]
    pub values: std::collections::BTreeMap<String,V>,
}
#[derive(Clone, Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub enum Protocol { #[serde(rename="mrc-output")] Output }
impl<V> Validate for Record<V> {
    fn validate(&self) -> Result<(), Invalid> {
        if self.version != VERSION || self.values.is_empty() || self.values.len()>128 { return Err(Invalid("invalid output record")); }
        identifier(&self.target_id)?; identifier(&self.component)?; identifier(&self.instance_id)?; identifier(&self.surface)?;
        for path in self.values.keys(){pointer(path)?;} Ok(())
    }
}

pub fn targets_schema()->serde_json::Value { let mut schema=crate::schemas::generated::<Vec<Target>>(); schema["maxItems"]=serde_json::json!(MAX_TARGETS); schema }

#[cfg(test)]
mod fanout_tests {
    use super::*;
    #[test]
    fn retained_receivers_are_not_limited_to_sixteen() {
        let targets:Vec<_>=(0..128).map(|i|Target {
            id:format!("receiver-{i}"),socket_path:format!("/tmp/receiver-{i}.sock"),
            producer_sockets:Default::default(),select:Selection {kinds:vec![Kind::Text],..Default::default()},
        }).collect();
        validate_targets(&targets).unwrap();
        assert_eq!(targets_schema()["maxItems"], MAX_TARGETS);
        let full: Vec<_> = (0..=MAX_TARGETS).map(|i| Target {
            socket_path: format!("/tmp/target-{i}"), ..targets[0].clone()
        }).collect();
        assert!(validate_targets(&full).is_err());
        validate_targets(&full[..MAX_TARGETS]).unwrap();
        #[derive(Serialize)] struct Targets<'a>(&'a [Target]);
        impl Validate for Targets<'_> { fn validate(&self)->Result<(),Invalid>{validate_targets(self.0)} }
        let bytes=crate::codec::encode(&Targets(&targets),1024*1024).unwrap();
        assert!(crate::codec::encode(&Targets(&targets),32).is_err());
        let decoded:Vec<Target>=serde_json::from_slice(&bytes).unwrap();
        assert_eq!(decoded,targets);
        let mut duplicate=targets.clone();duplicate.push(targets[0].clone());
        assert!(validate_targets(&duplicate).is_err());
    }
}
pub fn valid_value(value:&serde_json::Value)->bool { serde_json::from_value::<Vec<Target>>(value.clone()).is_ok_and(|targets|validate_targets(&targets).is_ok()) }
