-- Gateway-only schema. A durable route owns a request ID independently
-- of its transport receipt, which may not exist after a lost send.
CREATE TABLE gateway_routes (
    request_id TEXT PRIMARY KEY NOT NULL,
    principal TEXT NOT NULL,
    node TEXT NOT NULL,
    backend TEXT NOT NULL CHECK(backend IN ('python','rust')),
    command_digest BLOB,
    origin TEXT NOT NULL CHECK(origin IN ('assigned','cutover')),
    CHECK(origin!='cutover' OR backend='python'),
    CHECK((backend='rust' AND length(command_digest) IS 32) OR
          (backend='python' AND command_digest IS NULL))
) STRICT, WITHOUT ROWID;
CREATE TRIGGER gateway_routes_no_replace BEFORE INSERT ON gateway_routes
WHEN EXISTS(SELECT 1 FROM gateway_routes WHERE request_id=NEW.request_id)
BEGIN SELECT RAISE(ABORT,'immutable gateway route'); END;
CREATE TRIGGER gateway_routes_no_update BEFORE UPDATE ON gateway_routes
BEGIN SELECT RAISE(ABORT,'immutable gateway route'); END;
CREATE TRIGGER gateway_routes_no_delete BEFORE DELETE ON gateway_routes
BEGIN SELECT RAISE(ABORT,'immutable gateway route'); END;

-- Health IDs retain their original Python authority. Periodic probes use
-- the timer's node identity rather than an invented operator principal.
CREATE TABLE gateway_health_routes (
    request_id TEXT PRIMARY KEY NOT NULL,
    node TEXT NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('periodic','probe')),
    principal TEXT,
    CHECK((kind='periodic' AND principal IS NULL) OR
          (kind='probe' AND principal IS NOT NULL AND node='gway-001'))
) STRICT, WITHOUT ROWID;
CREATE TRIGGER gateway_health_no_replace BEFORE INSERT ON gateway_health_routes
WHEN EXISTS(SELECT 1 FROM gateway_health_routes WHERE request_id=NEW.request_id)
  OR EXISTS(SELECT 1 FROM gateway_routes WHERE request_id=NEW.request_id)
  OR EXISTS(SELECT 1 FROM requests WHERE request_id=NEW.request_id)
BEGIN SELECT RAISE(ABORT,'occupied gateway ID'); END;
CREATE TRIGGER gateway_route_excludes_health BEFORE INSERT ON gateway_routes
WHEN EXISTS(SELECT 1 FROM gateway_health_routes WHERE request_id=NEW.request_id)
BEGIN SELECT RAISE(ABORT,'reserved Python health ID'); END;
CREATE TRIGGER gateway_request_excludes_health BEFORE INSERT ON requests
WHEN EXISTS(SELECT 1 FROM gateway_health_routes WHERE request_id=NEW.request_id)
BEGIN SELECT RAISE(ABORT,'reserved Python health ID'); END;
CREATE TRIGGER gateway_health_no_update BEFORE UPDATE ON gateway_health_routes
BEGIN SELECT RAISE(ABORT,'immutable gateway health route'); END;
CREATE TRIGGER gateway_health_no_delete BEFORE DELETE ON gateway_health_routes
BEGIN SELECT RAISE(ABORT,'immutable gateway health route'); END;

-- A cutover seals the admitted timer scope with its route ledger.
CREATE TABLE gateway_periodic_scope (
    singleton INTEGER PRIMARY KEY CHECK(singleton=1),
    nodes TEXT NOT NULL CHECK(length(CAST(nodes AS BLOB))<=2113)
) STRICT, WITHOUT ROWID;
CREATE TRIGGER gateway_periodic_scope_no_replace BEFORE INSERT ON gateway_periodic_scope
WHEN EXISTS(SELECT 1 FROM gateway_periodic_scope)
BEGIN SELECT RAISE(ABORT,'immutable periodic scope'); END;
CREATE TRIGGER gateway_periodic_scope_no_update BEFORE UPDATE ON gateway_periodic_scope
BEGIN SELECT RAISE(ABORT,'immutable periodic scope'); END;
CREATE TRIGGER gateway_periodic_scope_no_delete BEFORE DELETE ON gateway_periodic_scope
BEGIN SELECT RAISE(ABORT,'immutable periodic scope'); END;
