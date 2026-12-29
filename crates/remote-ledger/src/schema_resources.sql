-- Native group counters describe pressure, not leader exit status.
CREATE TABLE linux_resource_evidence (
    request_id TEXT PRIMARY KEY NOT NULL,
    event_no INTEGER NOT NULL,
    oom_kills INTEGER NOT NULL CHECK(oom_kills>=0),
    task_limit_hits INTEGER NOT NULL CHECK(task_limit_hits>=0),
    FOREIGN KEY(request_id,event_no) REFERENCES linux_process_evidence(request_id,event_no)
) STRICT, WITHOUT ROWID;
CREATE TRIGGER linux_resource_insert BEFORE INSERT ON linux_resource_evidence
WHEN EXISTS(SELECT 1 FROM linux_resource_evidence WHERE request_id=NEW.request_id)
  OR NOT EXISTS(
      SELECT 1 FROM linux_process_evidence p JOIN requests r USING(request_id)
      WHERE p.request_id=NEW.request_id AND p.event_no=NEW.event_no
        AND p.identity_json IS NULL AND r.kind='profiled'
  )
BEGIN SELECT RAISE(ABORT,'invalid or duplicate Linux resource evidence'); END;
CREATE TRIGGER linux_resource_no_update BEFORE UPDATE ON linux_resource_evidence
BEGIN SELECT RAISE(ABORT,'immutable Linux resource evidence'); END;
CREATE TRIGGER linux_resource_no_delete BEFORE DELETE ON linux_resource_evidence
BEGIN SELECT RAISE(ABORT,'immutable Linux resource evidence'); END;
