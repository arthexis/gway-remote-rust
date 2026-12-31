# Local provider catalog

R9b adds a local installer operation over the existing exclusive ledger
writer. The candidate catalog-capable shape is a fresh, explicit opt-in
built from the existing schema 11 DDL and the ordered forward addition
`migrations/provider-catalog-v1/001_catalog.sql`. Its draft schema marker
is 14. Initialization and validation are one transaction. Existing shapes
10, 11 and 13 keep their readers and never run this SQL on open. An in-place
upgrade from a deployed image requires the evidenced release, tested
forward path, backup and writer fence from
[#66](https://github.com/arthexis/gway-remote-rust/issues/66).

On Linux, from the protected installation owner's account:

```sh
gway-remote provider init --ledger /protected/ledger.sqlite -j
gway-remote provider register --ledger /protected/ledger.sqlite --if-generation 0 provider.json -j
gway-remote provider list --ledger /protected/ledger.sqlite -j -M
gway-remote provider status example --ledger /protected/ledger.sqlite -j
gway-remote provider unregister example --ledger /protected/ledger.sqlite --if-generation 1 -j
```

The parent directory and ledger are protected and stationary. Paths are
explicit. The writer lease refuses overlap with an active writer. Read
operations use a read-only SQLite snapshot and reject non-standalone or
unverifiable input. Mutating operations refuse `--no-mutate` before opening
anything. This entrypoint has no provider execution, gateway or remote
transport. An installer first publishes a verified stable alias and holds
its owner-side publication boundary until registration completes.

Register validates the manifest using [R9a](provider-manifest-v1.md).
Before mutation and again before commit, it verifies the installed
artifact and compares the same protected path and file evidence. The writer
atomically commits the provider identity, private canonical revision,
derived tool bindings and activation event. Registration also checks
the existing writer's admission headroom. A failed recheck rolls back every
row. An exact active retry returns the current generation without a write.
An alias retarget with different evidence under the same active declaration
fails closed. A changed catalog for the same artifact digest and audit
revision is a conflict in this version.

A compare-and-swap generation starts at zero. Every activation and
withdrawal consumes the next generation. Withdrawal is an immutable
event, keeps all previous revisions and is idempotent when already absent.
Re-registering after withdrawal requires the tombstone generation and
creates a new generation. No historical generation silently becomes active.
Only active rows appear in the deterministic catalog, sorted by source
and local tool name. The projection checks the stored digest and tool
scopes against the canonical declaration before returning output. Neither
the artifact paths, argv nor digests of the artifact are in catalog output.
The catalog declares tool scope, which confers no permission.

SQLite uses the existing writer policy, hard file ceiling, immutable
tables with foreign keys, and schema verification on open. A read that
cannot establish a coherent image refuses it. It does not repair a hot
journal or replay an interrupted mutation. Tests exercise CAS, lock
contention, withdrawal, reopen, tampering attempts, and rollback when
verification fails after writes have been staged. A future deployed
upgrade and any hard-death recovery remain separate release gates.

Optional W3C trace context is validated as operation metadata. Static
diagnostic codes report refusal without manifest fields, paths or raw
SQLite errors. This increment emits no spans and adds no secret storage.
Node publication, invocation, immutable execution handles, the full
portable ACL contract and appliance rollout are separate increments.
