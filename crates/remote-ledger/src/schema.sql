-- Schema 9 (unshipped): the request binding is immutable. State is a stream.
CREATE TABLE ledger_identity (
    singleton INTEGER PRIMARY KEY CHECK(singleton=1),
    id TEXT NOT NULL,
    writer_path TEXT
) STRICT, WITHOUT ROWID;
CREATE TABLE request_kinds (code TEXT PRIMARY KEY NOT NULL) STRICT, WITHOUT ROWID;
CREATE TABLE request_states (code TEXT PRIMARY KEY NOT NULL) STRICT, WITHOUT ROWID;
CREATE TABLE worker_evidence_kinds (
    code TEXT PRIMARY KEY NOT NULL,
    rank INTEGER NOT NULL UNIQUE CHECK(rank>=0)
) STRICT, WITHOUT ROWID;
CREATE TABLE event_origins (code TEXT PRIMARY KEY NOT NULL) STRICT, WITHOUT ROWID;
CREATE TABLE profile_definitions (
    profile_id TEXT PRIMARY KEY NOT NULL,
    profile TEXT NOT NULL,
    wire_version INTEGER NOT NULL,
    runtime_seconds INTEGER NOT NULL CHECK(runtime_seconds>0),
    wire_memory_bytes INTEGER,
    effective_memory_bytes INTEGER NOT NULL CHECK(effective_memory_bytes>0),
    UNIQUE(profile, wire_version, runtime_seconds, effective_memory_bytes),
    CHECK(wire_memory_bytes IS NULL OR
          wire_memory_bytes=effective_memory_bytes)
) STRICT, WITHOUT ROWID;
CREATE TABLE requests (
    request_id TEXT PRIMARY KEY NOT NULL,
    principal TEXT NOT NULL,
    node TEXT NOT NULL,
    host_key TEXT NOT NULL,
    kind TEXT NOT NULL REFERENCES request_kinds(code),
    payload_digest TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL CHECK(expires_at>created_at),
    profile_id TEXT REFERENCES profile_definitions(profile_id),
    become_requested INTEGER NOT NULL CHECK(become_requested IN (0,1)),
    context_requested INTEGER NOT NULL CHECK(context_requested IN (0,1)),
    CHECK((kind='profiled')=(profile_id IS NOT NULL)),
    CHECK(kind!='deployment' OR (become_requested=0 AND context_requested=0))
) STRICT, WITHOUT ROWID;
CREATE TABLE request_payloads (
    request_id TEXT PRIMARY KEY NOT NULL REFERENCES requests(request_id),
    payload TEXT NOT NULL CHECK(length(payload)>0 AND length(CAST(payload AS BLOB))<=4096),
    context_json TEXT CHECK(context_json IS NULL OR (length(CAST(context_json AS BLOB))>2 AND length(CAST(context_json AS BLOB))<=8192))
) STRICT, WITHOUT ROWID;
CREATE TABLE request_events (
    request_id TEXT NOT NULL REFERENCES requests(request_id),
    event_no INTEGER NOT NULL CHECK(event_no>=1),
    state TEXT NOT NULL REFERENCES request_states(code),
    worker_evidence TEXT NOT NULL REFERENCES worker_evidence_kinds(code),
    cancel_requested INTEGER NOT NULL CHECK(cancel_requested IN (0,1)),
    observed_at INTEGER NOT NULL,
    origin TEXT NOT NULL REFERENCES event_origins(code),
    legacy_exit_code INTEGER CHECK(legacy_exit_code IS NULL OR
        (legacy_exit_code BETWEEN -2147483648 AND 2147483647
            AND worker_evidence IN ('terminal_result','terminal_expired')
            AND state IN ('succeeded','failed','cancelled','timed_out','unknown')
            AND (state!='succeeded' OR legacy_exit_code=0))),
    CHECK(state!='succeeded' OR worker_evidence!='terminal_result' OR legacy_exit_code IS 0),
    PRIMARY KEY(request_id,event_no),
    CHECK(
        (state='dispatched' AND worker_evidence IN ('none','queued','running'))
        OR (state IN ('succeeded','failed','cancelled','timed_out','unknown')
            AND worker_evidence IN ('historical_terminal','terminal_status','terminal_result','terminal_expired'))
        OR (state NOT IN ('dispatched','succeeded','failed','cancelled','timed_out','unknown')
            AND worker_evidence='none' AND cancel_requested=0)
    )
) STRICT, WITHOUT ROWID;

-- Stable codes are persisted, not editable UI authorization controls.
INSERT INTO request_kinds VALUES ('ordinary'),('profiled'),('deployment');
INSERT INTO request_states VALUES ('reserved'),('dispatching'),('dispatched'),('uncertain'),
    ('expired_before_dispatch'),('capacity_exhausted'),('capacity_or_admission'),
    ('succeeded'),('failed'),('cancelled'),('timed_out'),('unknown');
INSERT INTO worker_evidence_kinds VALUES ('none',0),('queued',1),('running',2),
    ('historical_terminal',3),('terminal_status',4),('terminal_result',5),('terminal_expired',6);
INSERT INTO event_origins VALUES ('reservation'),('dispatch'),('worker'),('legacy_import');
INSERT INTO profile_definitions VALUES
    ('standard-v2','standard',2,300,NULL,134217728),
    ('extended-v2','extended',2,900,NULL,134217728),
    ('standard-v3','standard',3,300,536870912,536870912),
    ('extended-v3','extended',3,900,1073741824,1073741824);

CREATE VIEW request_current AS
SELECT r.request_id,r.principal,r.node,r.host_key,r.kind,r.payload_digest,
       e.state,r.created_at,r.expires_at,e.observed_at AS updated_at,
       p.runtime_seconds,p.wire_version AS profile_version,
       p.wire_memory_bytes AS memory_max_bytes,
       e.worker_evidence,e.cancel_requested,r.become_requested,e.event_no,e.origin,e.legacy_exit_code,r.context_requested
FROM requests r
LEFT JOIN request_events e ON e.request_id=r.request_id
    AND e.event_no=(SELECT MAX(event_no) FROM request_events WHERE request_id=r.request_id)
LEFT JOIN profile_definitions p ON p.profile_id=r.profile_id;

CREATE VIEW request_history AS
SELECT r.request_id,r.principal,r.node,r.host_key,r.kind,
       e.event_no,e.state,e.worker_evidence,e.cancel_requested,e.observed_at,e.origin,r.become_requested,e.legacy_exit_code,r.context_requested
FROM request_events e JOIN requests r ON r.request_id=e.request_id;

-- SQL enforces the append-only shape and local chronology. Typed Rust owns
-- the transition graph, correlation checks and unique dispatch-claim protocol.
CREATE TRIGGER events_append BEFORE INSERT ON request_events BEGIN
    SELECT CASE WHEN NEW.event_no <> COALESCE(
        (SELECT MAX(event_no) FROM request_events WHERE request_id=NEW.request_id),0)+1
        THEN RAISE(ABORT,'nonconsecutive event') END;
    SELECT CASE WHEN NEW.observed_at < (SELECT created_at FROM requests WHERE request_id=NEW.request_id)
        THEN RAISE(ABORT,'observation before request') END;
    SELECT CASE WHEN NEW.event_no=1 AND NOT (
        (NEW.origin='reservation' AND NEW.state='reserved') OR NEW.origin='legacy_import')
        THEN RAISE(ABORT,'invalid initial event') END;
    -- Typed elevation is only stored intent in this unshipped schema:
    -- no legacy transport can supply effective elevation evidence.
    SELECT CASE WHEN (SELECT become_requested OR context_requested FROM requests WHERE request_id=NEW.request_id)=1
        AND NEW.state NOT IN ('reserved','expired_before_dispatch')
        THEN RAISE(ABORT,'typed execution context or elevation dispatch unsupported') END;
    SELECT CASE WHEN NEW.legacy_exit_code IS NOT NULL AND (
        NEW.event_no=1 OR (SELECT kind FROM requests WHERE request_id=NEW.request_id)='deployment')
        THEN RAISE(ABORT,'invalid exit evidence origin') END;
    SELECT CASE WHEN NEW.event_no>1 AND NEW.origin IN ('reservation','legacy_import')
        THEN RAISE(ABORT,'invalid subsequent origin') END;
    SELECT CASE WHEN EXISTS (
        SELECT 1 FROM request_events prior
        WHERE prior.request_id=NEW.request_id AND prior.event_no=NEW.event_no-1
        AND (NEW.observed_at<prior.observed_at
          OR NEW.cancel_requested<prior.cancel_requested
          OR (prior.legacy_exit_code IS NOT NULL AND NEW.legacy_exit_code IS NOT prior.legacy_exit_code)
          OR (prior.legacy_exit_code IS NULL AND NEW.legacy_exit_code IS NOT NULL AND NEW.origin!='worker')
          OR (SELECT rank FROM worker_evidence_kinds WHERE code=NEW.worker_evidence) <
             (SELECT rank FROM worker_evidence_kinds WHERE code=prior.worker_evidence)
          OR (prior.state IN ('succeeded','failed','cancelled','timed_out','unknown',
                'expired_before_dispatch','capacity_exhausted','capacity_or_admission') AND prior.state<>NEW.state)
          OR (prior.state=NEW.state AND prior.worker_evidence=NEW.worker_evidence
              AND prior.cancel_requested=NEW.cancel_requested AND prior.legacy_exit_code IS NEW.legacy_exit_code)))
        THEN RAISE(ABORT,'contradictory observation') END;
END;
CREATE TRIGGER ledger_identity_no_update BEFORE UPDATE ON ledger_identity BEGIN SELECT RAISE(ABORT,'immutable ledger row'); END;
CREATE TRIGGER ledger_identity_no_delete BEFORE DELETE ON ledger_identity BEGIN SELECT RAISE(ABORT,'immutable ledger row'); END;
CREATE TRIGGER request_kinds_no_update BEFORE UPDATE ON request_kinds BEGIN SELECT RAISE(ABORT,'immutable ledger row'); END;
CREATE TRIGGER request_kinds_no_delete BEFORE DELETE ON request_kinds BEGIN SELECT RAISE(ABORT,'immutable ledger row'); END;
CREATE TRIGGER request_states_no_update BEFORE UPDATE ON request_states BEGIN SELECT RAISE(ABORT,'immutable ledger row'); END;
CREATE TRIGGER request_states_no_delete BEFORE DELETE ON request_states BEGIN SELECT RAISE(ABORT,'immutable ledger row'); END;
CREATE TRIGGER worker_evidence_kinds_no_update BEFORE UPDATE ON worker_evidence_kinds BEGIN SELECT RAISE(ABORT,'immutable ledger row'); END;
CREATE TRIGGER worker_evidence_kinds_no_delete BEFORE DELETE ON worker_evidence_kinds BEGIN SELECT RAISE(ABORT,'immutable ledger row'); END;
CREATE TRIGGER event_origins_no_update BEFORE UPDATE ON event_origins BEGIN SELECT RAISE(ABORT,'immutable ledger row'); END;
CREATE TRIGGER event_origins_no_delete BEFORE DELETE ON event_origins BEGIN SELECT RAISE(ABORT,'immutable ledger row'); END;
CREATE TRIGGER profile_definitions_no_update BEFORE UPDATE ON profile_definitions BEGIN SELECT RAISE(ABORT,'immutable ledger row'); END;
CREATE TRIGGER profile_definitions_no_delete BEFORE DELETE ON profile_definitions BEGIN SELECT RAISE(ABORT,'immutable ledger row'); END;
CREATE TRIGGER requests_no_update BEFORE UPDATE ON requests BEGIN SELECT RAISE(ABORT,'immutable ledger row'); END;
CREATE TRIGGER requests_no_delete BEFORE DELETE ON requests BEGIN SELECT RAISE(ABORT,'immutable ledger row'); END;
CREATE TRIGGER request_events_no_update BEFORE UPDATE ON request_events BEGIN SELECT RAISE(ABORT,'immutable ledger row'); END;
CREATE TRIGGER request_events_no_delete BEFORE DELETE ON request_events BEGIN SELECT RAISE(ABORT,'immutable ledger row'); END;

-- SQLite REPLACE can otherwise bypass a DELETE trigger on a connection
-- with recursive_triggers OFF. Direct conflicting inserts are rejected.
CREATE TRIGGER ledger_identity_no_replace BEFORE INSERT ON ledger_identity
WHEN EXISTS(SELECT 1 FROM ledger_identity WHERE singleton=NEW.singleton)
BEGIN SELECT RAISE(ABORT,'immutable ledger row'); END;
CREATE TRIGGER requests_no_replace BEFORE INSERT ON requests
WHEN EXISTS(SELECT 1 FROM requests WHERE request_id=NEW.request_id)
BEGIN SELECT RAISE(ABORT,'immutable ledger row'); END;
CREATE TRIGGER request_kinds_no_replace BEFORE INSERT ON request_kinds
WHEN EXISTS(SELECT 1 FROM request_kinds WHERE code=NEW.code)
BEGIN SELECT RAISE(ABORT,'immutable ledger row'); END;
CREATE TRIGGER request_states_no_replace BEFORE INSERT ON request_states
WHEN EXISTS(SELECT 1 FROM request_states WHERE code=NEW.code)
BEGIN SELECT RAISE(ABORT,'immutable ledger row'); END;
CREATE TRIGGER worker_evidence_no_replace BEFORE INSERT ON worker_evidence_kinds
WHEN EXISTS(SELECT 1 FROM worker_evidence_kinds WHERE code=NEW.code OR rank=NEW.rank)
BEGIN SELECT RAISE(ABORT,'immutable ledger row'); END;
CREATE TRIGGER event_origins_no_replace BEFORE INSERT ON event_origins
WHEN EXISTS(SELECT 1 FROM event_origins WHERE code=NEW.code)
BEGIN SELECT RAISE(ABORT,'immutable ledger row'); END;
CREATE TRIGGER profile_definitions_no_replace BEFORE INSERT ON profile_definitions
WHEN EXISTS(SELECT 1 FROM profile_definitions WHERE profile_id=NEW.profile_id
    OR (profile=NEW.profile AND wire_version=NEW.wire_version
        AND runtime_seconds=NEW.runtime_seconds AND effective_memory_bytes=NEW.effective_memory_bytes))
BEGIN SELECT RAISE(ABORT,'immutable ledger row'); END;

CREATE TRIGGER request_payloads_no_update BEFORE UPDATE ON request_payloads
BEGIN SELECT RAISE(ABORT,'immutable ledger row'); END;
CREATE TRIGGER request_payloads_no_delete BEFORE DELETE ON request_payloads
BEGIN SELECT RAISE(ABORT,'immutable ledger row'); END;
CREATE TRIGGER request_payloads_no_replace BEFORE INSERT ON request_payloads
WHEN EXISTS(SELECT 1 FROM request_payloads WHERE request_id=NEW.request_id)
BEGIN SELECT RAISE(ABORT,'immutable ledger row'); END;

-- No independent context row or mutation; one private payload carries the
-- command and its typed, canonical optional execution context.
CREATE TRIGGER request_payloads_context_binding BEFORE INSERT ON request_payloads
WHEN (SELECT context_requested FROM requests WHERE request_id=NEW.request_id) IS NOT (NEW.context_json IS NOT NULL)
BEGIN SELECT RAISE(ABORT,'context binding mismatch'); END;

-- The trusted Linux worker owns this private evidence. Handles never cross
-- the database boundary. Both identity and wait status are immutable.
CREATE TABLE linux_process_evidence (
    request_id TEXT NOT NULL,
    event_no INTEGER NOT NULL,
    identity_json TEXT,
    exit_code INTEGER,
    signal INTEGER,
    stop_request TEXT CHECK(stop_request IN ('cancel','deadline')),
    PRIMARY KEY(request_id,event_no),
    FOREIGN KEY(request_id,event_no) REFERENCES request_events(request_id,event_no),
    CHECK(
        (identity_json IS NOT NULL AND length(CAST(identity_json AS BLOB)) BETWEEN 2 AND 512
            AND exit_code IS NULL AND signal IS NULL AND stop_request IS NULL)
        OR (identity_json IS NULL AND (
            (exit_code IS NOT NULL AND exit_code BETWEEN 0 AND 255 AND signal IS NULL)
            OR (signal IS NOT NULL AND signal BETWEEN 1 AND 64 AND exit_code IS NULL)))
    )
) STRICT, WITHOUT ROWID;
CREATE UNIQUE INDEX linux_identity_once ON linux_process_evidence(request_id) WHERE identity_json IS NOT NULL;
CREATE UNIQUE INDEX linux_exit_once ON linux_process_evidence(request_id) WHERE identity_json IS NULL;
CREATE TRIGGER linux_evidence_insert BEFORE INSERT ON linux_process_evidence BEGIN
    -- REPLACE can delete the conflicting row without running the delete
    -- trigger. Check the primary key and both partial unique indexes first.
    SELECT CASE WHEN EXISTS(
      SELECT 1 FROM linux_process_evidence
        WHERE request_id=NEW.request_id AND (
          event_no=NEW.event_no OR (identity_json IS NULL)=(NEW.identity_json IS NULL)))
      THEN RAISE(ABORT,'immutable ledger row') END;
    SELECT CASE WHEN NEW.identity_json IS NOT NULL AND NOT EXISTS(
      SELECT 1 FROM request_events WHERE request_id=NEW.request_id AND event_no=NEW.event_no
        AND origin='dispatch' AND state='dispatched')
      THEN RAISE(ABORT,'invalid process event') END;
    SELECT CASE WHEN NEW.identity_json IS NULL AND (
      NOT EXISTS(SELECT 1 FROM linux_process_evidence WHERE request_id=NEW.request_id AND identity_json IS NOT NULL AND event_no<NEW.event_no)
      OR NOT EXISTS(SELECT 1 FROM request_events WHERE request_id=NEW.request_id AND event_no=NEW.event_no
        AND origin='worker' AND worker_evidence IN ('terminal_result','terminal_expired')
        AND legacy_exit_code IS NEW.exit_code))
      THEN RAISE(ABORT,'invalid exit event') END;
END;
CREATE TRIGGER linux_evidence_no_update BEFORE UPDATE ON linux_process_evidence BEGIN SELECT RAISE(ABORT,'immutable ledger row'); END;
CREATE TRIGGER linux_evidence_no_delete BEFORE DELETE ON linux_process_evidence BEGIN SELECT RAISE(ABORT,'immutable ledger row'); END;
