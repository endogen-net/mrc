-- Applied atomically with the first published progress revision in this store.
ALTER TABLE scratch_versions ADD COLUMN progress_fields INTEGER NOT NULL DEFAULT 0;
CREATE UNIQUE INDEX scratch_progress_identity ON scratch_versions(pad)
    WHERE progress_fields != 0 AND revision = 1;
DROP VIEW scratch_current;
DROP VIEW scratch_revision;
CREATE VIEW scratch_revision AS
 SELECT r.seq,r.pad,r.id,r.revision,r.origin_run,r.turn,r.call_id,r.retired,
        title.value AS title,summary.value AS summary,body.value AS body,
        first.turn AS created_turn,first.origin_run AS created_run,r.progress_fields
 FROM scratch_versions r
 JOIN scratch_versions first ON first.pad=r.pad AND first.id=r.id AND first.revision=1
 JOIN scratch_text title ON title.key=r.title_key
 JOIN scratch_text summary ON summary.key=r.summary_key
 JOIN scratch_text body ON body.key=r.body_key;
CREATE VIEW scratch_current AS
 SELECT r.* FROM scratch_revision r WHERE NOT EXISTS (
   SELECT 1 FROM scratch_versions later WHERE later.pad=r.pad AND later.id=r.id AND later.revision>r.revision
 );
PRAGMA user_version=2;
