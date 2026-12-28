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
