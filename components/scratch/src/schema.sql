CREATE TABLE scratch_text (
    key INTEGER PRIMARY KEY,
    value TEXT NOT NULL UNIQUE
);
CREATE TABLE scratch_versions (
    seq INTEGER NOT NULL,
    pad TEXT NOT NULL,
    id INTEGER NOT NULL,
    revision INTEGER NOT NULL,
    origin_run TEXT NOT NULL,
    turn INTEGER NOT NULL,
    call_id TEXT NOT NULL,
    retired INTEGER NOT NULL,
    title_key INTEGER NOT NULL REFERENCES scratch_text(key),
    summary_key INTEGER NOT NULL REFERENCES scratch_text(key),
    body_key INTEGER NOT NULL REFERENCES scratch_text(key),
    PRIMARY KEY (pad, seq),
    UNIQUE (pad, id, revision),
    UNIQUE (pad, origin_run, call_id)
);
CREATE VIEW scratch_revision AS
 SELECT r.seq,r.pad,r.id,r.revision,r.origin_run,r.turn,r.call_id,r.retired,
        title.value AS title,summary.value AS summary,body.value AS body,
        first.turn AS created_turn,first.origin_run AS created_run
 FROM scratch_versions r
 JOIN scratch_versions first ON first.pad=r.pad AND first.id=r.id AND first.revision=1
 JOIN scratch_text title ON title.key=r.title_key
 JOIN scratch_text summary ON summary.key=r.summary_key
 JOIN scratch_text body ON body.key=r.body_key;
CREATE VIEW scratch_current AS
 SELECT r.* FROM scratch_revision r WHERE NOT EXISTS (
   SELECT 1 FROM scratch_versions later WHERE later.pad=r.pad AND later.id=r.id AND later.revision>r.revision
 );
PRAGMA application_id=1297236819;
PRAGMA user_version=1;
