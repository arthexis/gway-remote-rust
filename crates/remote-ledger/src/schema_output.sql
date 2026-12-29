CREATE TABLE linux_private_output (
    request_id TEXT NOT NULL PRIMARY KEY,
    event_no INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    stdout BLOB NOT NULL CHECK(length(stdout)<=24576),
    stderr BLOB NOT NULL CHECK(length(stderr)<=24576),
    truncated INTEGER NOT NULL CHECK(truncated IN (0,1)),
    FOREIGN KEY(request_id,event_no) REFERENCES request_events(request_id,event_no)
) STRICT, WITHOUT ROWID;
CREATE INDEX linux_private_output_expiry ON linux_private_output(expires_at,request_id);
CREATE TRIGGER linux_output_insert BEFORE INSERT ON linux_private_output BEGIN
    SELECT CASE WHEN (SELECT count(*) FROM linux_private_output)>=32
        OR EXISTS (SELECT 1 FROM linux_private_output WHERE request_id=NEW.request_id)
        OR NOT EXISTS (SELECT 1 FROM request_current WHERE request_id=NEW.request_id
                       AND event_no=NEW.event_no AND worker_evidence='terminal_result'
                       AND NEW.expires_at>updated_at)
        THEN RAISE(ABORT,'invalid private output publication') END;
END;
CREATE TRIGGER linux_output_update BEFORE UPDATE ON linux_private_output
BEGIN SELECT RAISE(ABORT,'private output is immutable'); END;
CREATE TRIGGER linux_output_delete BEFORE DELETE ON linux_private_output
WHEN NOT EXISTS (SELECT 1 FROM request_current WHERE request_id=OLD.request_id
                 AND worker_evidence='terminal_expired')
BEGIN SELECT RAISE(ABORT,'private output requires expiry'); END;
CREATE TRIGGER linux_output_expire AFTER INSERT ON request_events
WHEN NEW.worker_evidence='terminal_expired'
BEGIN DELETE FROM linux_private_output WHERE request_id=NEW.request_id; END;
