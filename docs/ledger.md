# R3 durable request ledger

## R3a: durable immutable binding and single dispatch claim

A request identity is not a device reservation or a second approval. The serving
boundary provides the stable authenticated owner (request ID, principal, node,
host-key fingerprint, request family) and a SHA-256 digest of the exact canonical
payload. The next implementation increment defines the binding digest for each
supported command/profile/revision and reconciles correlated receipts. This
table stores no raw command, provider arguments, secret or token. A prior
matching ID always yields the stored state and original deadline; a different
binding fails closed.

One SQLite transaction inserts the binding; another atomic transaction changes
Reserved to Dispatching before transport attempts a mutation. Concurrent
claimers cannot both win. Only the claim value returned by that committed
transition can record the dispatch outcome; it is non-cloneable and scoped
to the persisted ledger instance. Confirmed delivery is not completion.
Uncertain delivery, interrupted process, missing/malformed response, and
unverified worker readiness do not authorize another dispatch. A recovered
Dispatching row must be treated as possibly sent. An expired Reserved row
becomes ExpiredBeforeDispatch; it has not run. Proven capacity rejection
requires the compatible execution-family reason, not a generic error string.

The separate durable state types preserve the distinction between rejected
before dispatch, delivery confirmed, uncertain, and worker terminal results.
R3b will reconcile actual correlated active/terminal receipts, cancellation,
race with late acknowledgements, and restart evidence. It must never demote
an existing terminal or dispatch proof or fabricate a missing outcome. R3c
covers compatible migration/export, exclusive writer ownership, retention,
storage capacity and rollback. No request IDs are evicted or forgotten in
R3a; enforce a storage budget before production.

## Storage contract

Create a separate new database at a trusted installation-owned absolute path;
exclusive creation, dedicated application ID, schema version and random
ledger identity avoid silently initializing or overwriting a legacy database.
Open existing requires the expected application ID, schema version, actual
tables and strict request column/primary-key contract, and exactly one
valid singleton identity, all in a single read snapshot. No migration
or import of existing stores yet. Unique request IDs, strict SQLite schema,
parameterized statements, immediate write transactions, synchronous FULL
and monotonic observation timestamps. Lookup is read-only. The new database
uses SQLite's default rollback journal; choosing a different journal mode and
measuring physical writes are later deployment decisions. Matching duplicate
reservation or claim reads do not rewrite timestamps. Do not expose the
library's internal lookup directly to untrusted callers; R2 ownership remains
required at the serving boundary.

On Unix the ledger is created mode 0600 in a trusted non-writable-by-others
directory; the transport and service must use the existing protected
installation paths. Windows compilation/test does not establish ACL security;
the eventual installation verifies the private ACL. The library does not
interact with any live database or node in this phase.

## R3b.1: typed immutable execution payload and budget

The serving layer constructs an execution binding from the authenticated
owner, validated ShellCommand and an exact negotiated ProfileBinding (ordinary
has none). The digest uses the historical compact UTF-8 JSON tuple of
node, command, principal and host-key fingerprint, extended for a negotiated
profile by its version, name, seconds and, for v3, memory. v2 intentionally
omits memory. The command is hashed without normalization and not persisted.
Profile v2/v3, runtime and optional memory are durable columns so result
reconciliation after a restart can verify the exact negotiated contract.
An ordinary or deployment owner cannot carry an execution profile; a profiled
owner cannot omit it. The trusted import/digest constructor is for verified
persisted bindings, not caller-provided hashes; deployment-specific canonical
payload construction remains with the owning deployment phase.

The development schema changes from 1 to 2, with no production migration:
neither schema has been deployed. Open rejects an older/incompatible schema;
R3c will implement explicit migration procedures. Previous request-ID and
atomic claim invariants remain, including original expiration and binding
on duplicate reserve. Actual worker result reconciliation and cancellation
follow in R3b.2.

## R3b.2: reconcile correlated worker evidence

A result or cancellation response must be decoded by the node protocol and
bound to the authenticated current peer, original request ID, owner, node,
host-key, execution family and exact persisted profile. A result for a
Reserved, expired-before-dispatch, or proven rejected request contradicts the
ledger; fail without changing it. Do not accept compact gateway-unavailable
responses, arbitrary result strings, or start acknowledgements as worker
result evidence.

An active worker observation establishes delivery, even when the original
claim is still Dispatching or its outcome is Uncertain. Store the strongest
active observation (Queued, Running) and historical cancellation-requested
evidence. A cancellation request or active cancellation flag is evidence of
the request, not of terminal cancellation. Terminal state is immutable once
observed: another distinct terminal state, or an active result after terminal,
is contradictory. A cancel-only terminal status can gain terminal result
evidence and later an expired result tombstone; an out-of-order earlier result
cannot reopen an expired tombstone. None of these evidence classes promises
that node output is currently available, and raw output is not persisted here.
A delayed confirm or uncertain dispatch acknowledgement cannot demote a
stronger result; a contradictory rejection is rejected. Re-observing identical
or weaker evidence leaves the durable state and timestamp unchanged.

The unshipped development schema 3 adds worker evidence and cancellation
observation columns to schema 2. This does not install or migrate any actual
store. A pending cancellation's transport dispatch and restart/writer lifecycle
remain separate tasks; do not dispatch another command or infer non-delivery
from the absence of a reply. R3c will address historical import and recovery.
