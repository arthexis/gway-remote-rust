# Exercise the receipt recovery fence offline

`python3 -B tests/pilot-legacy-durable-receipts.py` uses a temporary
authority database and a separate SQLite candidate with synthetic receipts.
The manifest, route high-water marks and source exports come from the
authority database. The candidate supplies only the image to reconcile.
An empty lane still needs its own source record.

A receipt lookup takes the authority database's immediate transaction before
checking the persisted fence, acquiring the bounded candidate image and
comparing the census and exact decision. It queries that same image with
bound owner, node and request ID parameters. Startup remains closed until
an exact check succeeds. Loss of the fence, a competing transition, a
changed SQLite image or an incomplete export invalidates the check; a
subsequent lookup needs a fresh successful startup check.

This exercises actual file reads, SQLite transactions and receipt selection
under synthetic maintenance conditions. Fixture publishers and fence
transitions all participate in the same authority lock. Production must
establish that invariant for every legacy admission and publication path,
authenticate the separate evidence and approval, persist a monotonic fence
generation, protect its paths, and hold the fence through the response
handoff. The fixture covers no network handoff or uncoordinated producer.

The candidate file is read into a bounded in-memory image; the receipt query
uses the same bytes that were hashed and approved. The test's `query_only`
setting protects that image. The authority connection needs write-mode
locking for `BEGIN IMMEDIATE`, even though the lookup rolls back without
changing rows. The lock ends when the fixture returns its row. Before
service integration, test a competing transition during the actual response
handoff, and verify that a close-and-reopen cycle cannot reuse a prior
fence generation or acceptance after losing the original fence.

The fixture now rejects generation rollback, delete and replacement at the
SQLite write boundary. Losing any component of a valid fence must advance
the generation. Reclosing cannot restore an earlier permit. The response
handoff callback executes synchronously while the authority lock is held.
The tests attempt revocation from a second connection during handoff and
then confirm that revocation closes later lookups. The authority database
itself still requires independently protected continuity across backups.
