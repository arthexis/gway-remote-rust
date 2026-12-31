-- R9b, published only with the fresh catalog-enabled ledger shape.
CREATE TABLE providers (
    id INTEGER PRIMARY KEY CHECK(id>0),
    ledger_singleton INTEGER NOT NULL CHECK(ledger_singleton=1)
        REFERENCES ledger_identity(singleton),
    source_id TEXT NOT NULL UNIQUE
) STRICT;

CREATE TABLE provider_revisions (
    provider_id INTEGER NOT NULL REFERENCES providers(id),
    generation INTEGER NOT NULL CHECK(generation>0),
    revision TEXT,
    manifest_sha256 TEXT NOT NULL CHECK(length(manifest_sha256)=64),
    executable_sha256 TEXT NOT NULL CHECK(length(executable_sha256)=64),
    manifest BLOB NOT NULL CHECK(length(manifest) BETWEEN 2 AND 524288),
    artifact_identity TEXT NOT NULL CHECK(length(artifact_identity) BETWEEN 1 AND 4096),
    PRIMARY KEY(provider_id,generation)
) STRICT, WITHOUT ROWID;

CREATE TABLE provider_tools (
    provider_id INTEGER NOT NULL,
    generation INTEGER NOT NULL,
    tool_name TEXT NOT NULL,
    required_scope TEXT NOT NULL CHECK(required_scope IN ('read','execute')),
    PRIMARY KEY(provider_id,generation,tool_name),
    FOREIGN KEY(provider_id,generation) REFERENCES provider_revisions(provider_id,generation)
) STRICT, WITHOUT ROWID;

CREATE TABLE provider_events (
    provider_id INTEGER NOT NULL REFERENCES providers(id),
    generation INTEGER NOT NULL CHECK(generation>0),
    revision_generation INTEGER,
    action TEXT NOT NULL CHECK(action IN ('activated','withdrawn')),
    observed_at INTEGER NOT NULL CHECK(observed_at>=0),
    CHECK((action='activated' AND revision_generation IS generation) OR
          (action='withdrawn' AND revision_generation IS NULL)),
    PRIMARY KEY(provider_id,generation),
    FOREIGN KEY(provider_id,revision_generation) REFERENCES provider_revisions(provider_id,generation)
) STRICT, WITHOUT ROWID;

CREATE VIEW current_providers AS
SELECT p.id,p.source_id,e.generation,e.action,r.manifest_sha256
FROM providers p JOIN provider_events e ON e.provider_id=p.id
LEFT JOIN provider_revisions r ON (r.provider_id,r.generation)=(p.id,e.revision_generation)
WHERE e.generation=(SELECT max(newer.generation) FROM provider_events newer WHERE newer.provider_id=p.id);

CREATE VIEW current_provider_tools AS
SELECT p.source_id,p.generation,t.tool_name,t.required_scope
FROM current_providers p JOIN provider_tools t
ON (p.id,p.generation)=(t.provider_id,t.generation)
WHERE p.action='activated';

CREATE TRIGGER providers_no_replace BEFORE INSERT ON providers
WHEN EXISTS(SELECT 1 FROM providers WHERE id=NEW.id OR source_id=NEW.source_id)
BEGIN SELECT RAISE(ABORT,'provider_exists'); END;

CREATE TRIGGER provider_revision_before_insert BEFORE INSERT ON provider_revisions
WHEN NEW.generation IS NOT (SELECT coalesce(max(generation),0)+1 FROM provider_events WHERE provider_id=NEW.provider_id)
  OR EXISTS(SELECT 1 FROM provider_revisions WHERE (provider_id,generation)=(NEW.provider_id,NEW.generation))
BEGIN SELECT RAISE(ABORT,'provider_generation_conflict'); END;

CREATE TRIGGER provider_tool_before_insert BEFORE INSERT ON provider_tools
WHEN EXISTS(SELECT 1 FROM provider_events WHERE (provider_id,generation)=(NEW.provider_id,NEW.generation))
  OR EXISTS(SELECT 1 FROM provider_tools WHERE (provider_id,generation,tool_name)=(NEW.provider_id,NEW.generation,NEW.tool_name))
BEGIN SELECT RAISE(ABORT,'provider_tool_sealed'); END;

CREATE TRIGGER provider_event_before_insert BEFORE INSERT ON provider_events
WHEN NEW.generation IS NOT (SELECT coalesce(max(generation),0)+1 FROM provider_events WHERE provider_id=NEW.provider_id)
  OR (NEW.action='withdrawn' AND NOT EXISTS(
    SELECT 1 FROM provider_events WHERE provider_id=NEW.provider_id
      AND generation=NEW.generation-1 AND action='activated'))
  OR (NEW.action='withdrawn' AND EXISTS(
    SELECT 1 FROM provider_revisions WHERE (provider_id,generation)=(NEW.provider_id,NEW.generation)))
BEGIN SELECT RAISE(ABORT,'provider_event_conflict'); END;
CREATE TRIGGER providers_no_update BEFORE UPDATE ON providers
BEGIN SELECT RAISE(ABORT,'provider_history_immutable'); END;

CREATE TRIGGER providers_no_delete BEFORE DELETE ON providers
BEGIN SELECT RAISE(ABORT,'provider_history_immutable'); END;

CREATE TRIGGER provider_revisions_no_update BEFORE UPDATE ON provider_revisions
BEGIN SELECT RAISE(ABORT,'provider_history_immutable'); END;

CREATE TRIGGER provider_revisions_no_delete BEFORE DELETE ON provider_revisions
BEGIN SELECT RAISE(ABORT,'provider_history_immutable'); END;

CREATE TRIGGER provider_tools_no_update BEFORE UPDATE ON provider_tools
BEGIN SELECT RAISE(ABORT,'provider_history_immutable'); END;

CREATE TRIGGER provider_tools_no_delete BEFORE DELETE ON provider_tools
BEGIN SELECT RAISE(ABORT,'provider_history_immutable'); END;

CREATE TRIGGER provider_events_no_update BEFORE UPDATE ON provider_events
BEGIN SELECT RAISE(ABORT,'provider_history_immutable'); END;

CREATE TRIGGER provider_events_no_delete BEFORE DELETE ON provider_events
BEGIN SELECT RAISE(ABORT,'provider_history_immutable'); END;
