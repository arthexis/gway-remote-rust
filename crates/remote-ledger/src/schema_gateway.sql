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
