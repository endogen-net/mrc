// Historical schema definitions only. Old checkpoints remain retained, not active APIs.
pub const HISTORY: &str = r#"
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
"#;
pub const CHECKPOINTS: &str = r#"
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
"#;
