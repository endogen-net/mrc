mod common;
use common::{database,invoke};
use serde_json::json;
#[test]
fn state_rejects_goal_and_activity_operations_and_creates_no_registry(){
 let (_dir,db)=database();
 for op in ["goal_create","goal_update","goal_get","goal_list","activity_accept","activity_update","activity_get","activity_list"] {
  assert_eq!(invoke(&db,vec![json!({"op":op})])[0]["code"],"invalid_request");
 }
 let sql=rusqlite::Connection::open(&db).unwrap();
 let count:i64=sql.query_row("SELECT count(*) FROM sqlite_schema WHERE name IN ('goals','goal_locations','activities')",[],|r|r.get(0)).unwrap();assert_eq!(count,0);
}
#[test]
fn scoped_record_rejects_a_stale_head_before_and_after_settlement(){
 let (_dir,db)=database();let begin=json!({"op":"interaction_record","scope_id":"scope","expected_history_head":0,"input":"prompt","execution":{}});
 let a=invoke(&db,vec![begin.clone()])[0]["result"]["interaction"].clone();assert_eq!(invoke(&db,vec![begin.clone()])[0]["code"],"conflict");
 invoke(&db,vec![json!({"op":"interaction_settle","interaction_id":a["id"],"settlement":{"outcome":"completed","conversation":[],"response":null}})]);
 assert_eq!(invoke(&db,vec![begin.clone()])[0]["code"],"conflict");
 let mut next=begin;next["expected_history_head"]=json!(1);assert_eq!(invoke(&db,vec![next])[0]["result"]["interaction"]["ordinal"],2);
}
#[test]
fn explicit_upgrade_retains_unmapped_workspace_data_and_history(){
 // Historical schema is test code, not a separately exchanged SQL fixture.
 const V6_SCHEMA: &str = r#"
CREATE TABLE workspace_definitions (
    workspace_id TEXT NOT NULL REFERENCES workspaces(id),
    digest TEXT NOT NULL,
    name TEXT NOT NULL,
    purpose TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    PRIMARY KEY (workspace_id, digest)
);
CREATE TABLE workspaces (
    id TEXT PRIMARY KEY NOT NULL,
    parent_id TEXT REFERENCES workspaces(id),
    name TEXT NOT NULL,
    purpose TEXT NOT NULL,
    definition_digest TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    context_head INTEGER NOT NULL DEFAULT 0,
    FOREIGN KEY (id, definition_digest) REFERENCES workspace_definitions(workspace_id, digest) DEFERRABLE INITIALLY DEFERRED
);
CREATE UNIQUE INDEX workspace_siblings ON workspaces(parent_id, name) WHERE parent_id IS NOT NULL;
CREATE UNIQUE INDEX workspace_roots ON workspaces(name) WHERE parent_id IS NULL;
PRAGMA application_id = 1297236819;
PRAGMA user_version = 1;


CREATE TABLE interactions (
    id TEXT PRIMARY KEY NOT NULL,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id),
    ordinal INTEGER NOT NULL CHECK (ordinal > 0),
    admission_id TEXT NOT NULL,
    context_head INTEGER NOT NULL CHECK (context_head >= 0),
    context_mode TEXT NOT NULL CHECK (context_mode IN ('workspace','isolated')),
    input_origin TEXT NOT NULL CHECK (input_origin IN ('user','system','flow')),
    input_json TEXT NOT NULL,
    original_input_ref_json TEXT NOT NULL,
    execution_json TEXT NOT NULL,
    lifecycle TEXT NOT NULL DEFAULT 'pending' CHECK (lifecycle IN ('pending','settled')),
    outcome TEXT,
    response_json TEXT,
    disposition TEXT,
    recovery_json TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    finalized_at TEXT,
    UNIQUE (workspace_id,ordinal),
    UNIQUE (workspace_id,admission_id)
);
CREATE TABLE active_workspace_conversations (
    id TEXT PRIMARY KEY NOT NULL REFERENCES interactions(id),
    workspace_id TEXT NOT NULL REFERENCES workspaces(id),
    ordinal INTEGER NOT NULL,
    data_json TEXT NOT NULL,
    UNIQUE (workspace_id,ordinal)
);
CREATE TABLE retained_workspace_conversations (
    id TEXT PRIMARY KEY NOT NULL REFERENCES interactions(id),
    workspace_id TEXT NOT NULL REFERENCES workspaces(id),
    ordinal INTEGER NOT NULL,
    data_json TEXT NOT NULL,
    UNIQUE (workspace_id,ordinal)
);
PRAGMA user_version = 2;


CREATE TABLE workspace_checkpoints (
    id TEXT PRIMARY KEY NOT NULL,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id),
    workspace_definition_digest TEXT NOT NULL,
    coverage_through_ordinal INTEGER NOT NULL CHECK (coverage_through_ordinal >= 0),
    snapshot_json TEXT NOT NULL,
    renderer_version TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    UNIQUE (workspace_id,id),
    FOREIGN KEY (workspace_id,workspace_definition_digest) REFERENCES workspace_definitions(workspace_id,digest)
);
ALTER TABLE workspaces ADD COLUMN active_checkpoint_id TEXT REFERENCES workspace_checkpoints(id);
ALTER TABLE workspaces ADD COLUMN revision INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0);
PRAGMA user_version = 3;


CREATE TABLE workspace_queues (
 workspace_id TEXT PRIMARY KEY REFERENCES workspaces(id),
 paused INTEGER NOT NULL DEFAULT 0 CHECK(paused IN (0,1)),
 next_position INTEGER NOT NULL DEFAULT 1
);
CREATE TABLE queue_items (
 id TEXT PRIMARY KEY,
 workspace_id TEXT NOT NULL REFERENCES workspace_queues(workspace_id),
 position INTEGER NOT NULL,
 revision INTEGER NOT NULL DEFAULT 0,
 text TEXT NOT NULL,
 input_origin TEXT NOT NULL CHECK(input_origin IN ('user','system','flow')),
 execution TEXT NOT NULL,
 status TEXT NOT NULL DEFAULT 'pending' CHECK(status IN ('pending','claimed','completed','failed','aborted','unknown')),
 created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
 claim_id TEXT UNIQUE,
 claimed_at TEXT,
 settled_at TEXT,
 result TEXT,
 UNIQUE(workspace_id,position)
);
CREATE UNIQUE INDEX queue_active_claim ON queue_items(workspace_id) WHERE status='claimed';
PRAGMA user_version=4;


CREATE TABLE scoped_interactions (
 id TEXT PRIMARY KEY NOT NULL, scope_id TEXT, ordinal INTEGER,
 input_json TEXT NOT NULL, execution_json TEXT NOT NULL,
 lifecycle TEXT NOT NULL DEFAULT 'pending', outcome TEXT, conversation_json TEXT, response_json TEXT,
 legacy_json TEXT, created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')), finalized_at TEXT,
 CHECK ((scope_id IS NULL AND ordinal IS NULL) OR (scope_id IS NOT NULL AND ordinal>0)), UNIQUE(scope_id,ordinal)
);
INSERT INTO scoped_interactions(id,scope_id,ordinal,input_json,execution_json,lifecycle,outcome,conversation_json,response_json,legacy_json,created_at,finalized_at)
 SELECT i.id,i.workspace_id,i.ordinal,i.input_json,i.execution_json,i.lifecycle,i.outcome,c.data_json,i.response_json,
 json_object('admission_id',i.admission_id,'context_head',i.context_head,'context_mode',i.context_mode,'input_origin',i.input_origin,
 'original_input_ref',json(i.original_input_ref_json),'disposition',i.disposition,'recovery',CASE WHEN i.recovery_json IS NULL THEN NULL ELSE json(i.recovery_json) END),
 i.created_at,i.finalized_at FROM interactions i LEFT JOIN retained_workspace_conversations c ON c.id=i.id;
PRAGMA user_version=5;


ALTER TABLE scoped_interactions ADD COLUMN evidence_json TEXT NOT NULL DEFAULT '[]';
PRAGMA user_version=6;
"#;
 let dir=tempfile::tempdir().unwrap();let db=dir.path().join("state.sqlite");let sql=rusqlite::Connection::open(&db).unwrap();sql.execute_batch(V6_SCHEMA).unwrap();
 sql.execute_batch("PRAGMA foreign_keys=OFF; INSERT INTO workspaces(id,name,purpose,definition_digest) VALUES ('old','old','retain','digest'); INSERT INTO workspace_definitions(workspace_id,digest,name,purpose) VALUES ('old','digest','old','retain'); INSERT INTO scoped_interactions(id,scope_id,ordinal,input_json,execution_json,lifecycle,outcome,conversation_json,response_json,finalized_at) VALUES ('evidence','scope',1,'\"input\"','{}','settled','completed','[]','{}','now'); INSERT INTO workspace_queues(workspace_id) VALUES ('old');").unwrap();drop(sql);
 assert_eq!(invoke(&db,vec![json!({"op":"database_init"})])[0]["result"]["schema_version"],13);
 let result=invoke(&db,vec![json!({"op":"interaction_get","interaction_id":"evidence"}),json!({"op":"database_export_goals","limit":100})]);assert_eq!(result[0]["result"]["interaction"]["input"],"input");assert_eq!(result[1]["result"]["entries"],json!([]));
 let sql=rusqlite::Connection::open(db).unwrap();assert_eq!(sql.query_row("SELECT purpose FROM workspaces WHERE id='old'",[],|r|r.get::<_,String>(0)).unwrap(),"retain");assert_eq!(sql.query_row("SELECT count(*) FROM workspace_queues",[],|r|r.get::<_,i64>(0)).unwrap(),1);
}

#[test]
fn status_inspects_without_creating_or_changing_storage() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.sqlite");
    assert_eq!(invoke(&path, vec![json!({"op":"database_status"})])[0]["result"]["exists"], false);
    assert!(!path.exists());
    invoke(&path, vec![json!({"op":"database_init","create_only":true})]);
    let before = std::fs::read(&path).unwrap();
    assert_eq!(invoke(&path, vec![json!({"op":"database_status"})])[0]["result"]["exists"], true);
    assert_eq!(std::fs::read(&path).unwrap(), before);
    let missing_parent = dir.path().join("absent/state.sqlite");
    assert_eq!(invoke(&missing_parent, vec![json!({"op":"database_status"})])[0]["result"]["exists"], false);
    assert!(!missing_parent.parent().unwrap().exists());
    let invalid = dir.path().join("invalid.sqlite");
    std::fs::write(&invalid, b"not a database").unwrap();
    assert!(invoke(&invalid, vec![json!({"op":"database_status"})])[0].get("code").is_some());
    assert_eq!(std::fs::read(&invalid).unwrap(), b"not a database");
    let dangling = dir.path().join("dangling.sqlite");
    std::os::unix::fs::symlink(dir.path().join("nonexistent"), &dangling).unwrap();
    assert!(invoke(&dangling, vec![json!({"op":"database_status"})])[0].get("code").is_some());
    assert!(!dir.path().join("nonexistent").exists());
}
