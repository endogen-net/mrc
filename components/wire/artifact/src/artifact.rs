//! Artifact executable shapes; filesystem access stays in Artifact.
use serde::{Serialize,Deserialize};
use serde_json::Value;
use std::path::PathBuf;
#[path="artifact_path.rs"] mod path;
pub use path::{PathValue,Encoded,validate_relative};
#[path="artifact_rules.rs"] mod rules;
pub use rules::{normalize_request,validate_artifact_id,validate_store_root,validate_socket,request_rule,retrieval_arguments,Rule,relative_path,offset,read_size,preview,store_root,artifact_id,nullable,empty,request_id};
#[derive(Debug,Serialize,Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Config { pub store_root:String }
#[derive(Debug,Serialize,Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Preview { pub exclude_paths:Vec<PathValue> }
#[derive(Debug,Serialize,Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Retrieval {pub store_root:String,pub artifact_id:String,pub relative_path:PathValue,pub offset:u64,pub max_bytes:usize}
/// Admitted Artifact input, with path/socket bytes and defaults already normalized.
/// This is an input-boundary value, not a serializable wire request.
#[derive(Debug)]
pub struct Invocation(Value);
impl Invocation {
 pub fn into_inner(self)->Value { self.0 }
 pub fn as_inner(&self)->&Value { &self.0 }
}
impl<'de> Deserialize<'de> for Invocation {
 fn deserialize<D:serde::Deserializer<'de>>(deserializer:D)->Result<Self,D::Error> {
  parse(Value::deserialize(deserializer)?).map_err(serde::de::Error::custom)
 }
}
impl crate::validation::Validate for Invocation {
 fn validate(&self)->Result<(),crate::validation::Invalid> { Ok(()) }
}
pub fn parse(mut value:Value)->Result<Invocation,crate::validation::Invalid> {
 normalize_request(&mut value)?;
 Ok(Invocation(value))
}
#[derive(Debug,Serialize,Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Allocation {#[schemars(schema_with="artifact_id_schema")] pub artifact_id:String,pub directory:std::path::PathBuf,pub root_created:bool}
#[derive(Debug,Serialize,Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RetrievalResult {#[schemars(schema_with="artifact_id_schema")] pub artifact_id:String,#[schemars(extend("const" = RETRIEVAL_ENCODING))] pub encoding:String,pub data:String,pub bytes_read:u64,pub offset:u64,pub eof:bool,pub truncated:bool,pub read_error:Option<String>}
#[derive(Debug,Clone,Serialize,Deserialize, schemars::JsonSchema)]
#[serde(rename_all="snake_case")]
pub enum NodeKind {Directory,File,Symlink,Special}
#[derive(Debug,Clone,Serialize,Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SymlinkRecord {pub path:PathValue,pub target:PathValue,pub removal_confirmed:bool}
#[derive(Debug,Serialize,Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SymlinkIndex {pub version:u32,pub links:Vec<SymlinkRecord>}
#[derive(Debug,Serialize,Deserialize, schemars::JsonSchema)]
#[serde(tag="kind",rename_all="snake_case")]
pub enum EntryPreview {Excluded,TextPrefix {text:String,truncated:bool},NontextPrefix,Unreadable {message:String}}
#[derive(Debug,Serialize,Deserialize, schemars::JsonSchema)]
pub struct IndexEntry {pub path:PathValue,pub kind:NodeKind,pub size_bytes:u64,#[serde(skip_serializing_if="Option::is_none")] pub preview:Option<EntryPreview>}
#[derive(Debug,Serialize,Deserialize, schemars::JsonSchema)]
pub struct Issue {pub code:String,pub path:Option<PathValue>,pub message:String}
#[derive(Debug,Serialize,Deserialize, schemars::JsonSchema)]
pub struct FileIndex {pub version:u32,pub complete:bool,pub preview_options:Option<Preview>,pub entries:Vec<IndexEntry>,pub issues:Vec<Issue>}
#[derive(Debug,Serialize,Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct IndexResult {#[schemars(schema_with="artifact_id_schema")] pub artifact_id:String,pub index_published:bool,pub index:FileIndex,pub symlinks:SymlinkIndex}
pub fn validate_result(operation:&str,value:Value)->Result<(),crate::validation::Invalid> {
 use crate::validation::Invalid;
 match operation {
  "append"=>{let r:AppendResult=serde_json::from_value(value).map_err(|_|Invalid("invalid append result"))?;validate_artifact_id(&r.artifact_id)?;if r.offset.checked_add(r.bytes_written)!=Some(r.next_offset){return Err(Invalid("invalid append offset"));}},
  "allocate"=> {let result:Allocation=serde_json::from_value(value).map_err(|_|Invalid("invalid allocation result"))?;validate_artifact_id(&result.artifact_id)?;validate_store_root(&result.directory)?;},
  "retrieve"|"artifact_retrieve"=> {let result:RetrievalResult=serde_json::from_value(value).map_err(|_|Invalid("invalid retrieval result"))?;validate_artifact_id(&result.artifact_id)?;if result.encoding!=RETRIEVAL_ENCODING {return Err(Invalid("invalid retrieval encoding"));}},
  "index"|"refresh"=> {let result:IndexResult=serde_json::from_value(value).map_err(|_|Invalid("invalid index result"))?;validate_artifact_id(&result.artifact_id)?;},
  "describe_tools"=>{let descriptions:Vec<crate::tools::Description>=serde_json::from_value(value["tools"].clone()).map_err(|_|Invalid("invalid artifact tool descriptions"))?;for d in descriptions {crate::validation::Validate::validate(&d)?;}},
  _=>return Err(Invalid("unknown artifact result operation")),
 }
 Ok(())
}

#[path="artifact_schema.rs"] mod schema;
pub use schema::response_schema;

const RETRIEVAL_ENCODING: &str = "base64";
fn artifact_id_schema(_: &mut schemars::SchemaGenerator)->schemars::Schema {
 artifact_id().schema().try_into().expect("artifact ID schema")
}

/// Artifact v1 wire options, opaque to Execute: Artifact validates relative paths.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PreviewOptions {
    pub exclude_paths: Vec<serde_json::Value>,
}
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ArtifactOptions {
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub ssh: Option<super::ssh::Connection>,
    pub binary: PathBuf,
    pub store_root: PathBuf,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview: Option<PreviewOptions>,
}
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Workspace {
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub ssh: Option<super::ssh::Connection>,
    pub binary: PathBuf,
    pub store_root: PathBuf,
    pub artifact_id: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Location {
    pub workspace: Workspace,
    pub directory: PathBuf,
    pub files: PathBuf,
}

#[derive(Debug,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AppendResult {pub artifact_id:String,pub relative_path:PathValue,pub offset:u64,pub bytes_written:u64,pub next_offset:u64,pub eof:bool}
