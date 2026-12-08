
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
