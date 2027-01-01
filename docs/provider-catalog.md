# Local provider catalog

R9b adds a local installer operation over the existing exclusive ledger
writer. The candidate catalog-capable shape is a fresh, explicit opt-in
built from the existing schema 11 DDL and the ordered forward addition
`migrations/provider-catalog-v1/001_catalog.sql`. Its draft schema marker
is 14. Initialization and validation are one transaction. Ordinary opens
of shapes 10, 11 and 13 never run this SQL. The explicit offline upgrade
below preserves the exact base capabilities.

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
derived tool bindings and activation event. Registration and withdrawal check free volume space before mutation and
reserve page headroom for pending request events before commit. Exact retries
and repeated absence still leave the image untouched. A failed recheck rolls back every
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

## Explicit offline upgrade

The forward migration adds the same ordered SQL to each exact source shape.
Target markers preserve distinct base capabilities.

| Source | Target | Existing capabilities retained |
| --- | --- | --- |
| 10 | 15 | Base without native output retention |
| 11 | 14 | Base and native output retention |
| 13 | 16 | Native output and profiled resources |

After installing the candidate tool in a disposable protected environment,
fence all serving writers and drain work. Retain a standalone, protected
backup and independently capture its expected digest, bound ledger ID and
source release. The command checks this exact backup and source under the
writer lease. It refuses unresolved work, unknown shapes and mismatched
identities before DDL. The data, marker and exact target validation share an
SQLite transaction. A completed retry with the same backup is a no-op.

```sh
gway-remote provider upgrade --ledger /protected/ledger.sqlite \
  --backup /protected-backup/source.sqlite --source-schema 11 \
  --ledger-id "$ledger_id" --backup-sha256 "$backup_sha256" -j
```

This command is the ledger step inside the offline maintenance fence. It
does not stop units, attest deployed releases or publish an installation.
The 11 and 13 fixtures use the current legacy writer entrypoints. The 10
fixture is checked against the exact legacy DDL. All retain synthetic
requests, receipts and applicable output and profile fields. Production
support for a source release requires its correlated installation and
on-disk shape, archived package, matched backup/restore rehearsal and
reviewed writer fence under [#66](https://github.com/arthexis/gway-remote-rust/issues/66).
The deployed pilot gate is still pending. Restore must preserve newer work.

## Interruption

SQLite uses the existing writer policy, hard file ceiling, immutable
tables with foreign keys, and schema verification on open. A read that
cannot establish a coherent image refuses it. Ordinary writer and catalog opens
refuse a hot journal. Linux tests kill the actual writer before commit and
after commit but before acknowledgment. In the first case the fixture
retains the DB and hot journal under an exclusive maintenance lease and
lets SQLite recover the prior generation. In the second, retry returns the
already committed generation. The test also checks integrity, the original
ledger identity and the absence of a partially visible revision. A second subprocess test kills the 13 → 16 upgrader at the same two
boundaries. The old marker and exact old bytes return before commit. After
commit the target opens with the same identity and upgrade retry changes
nothing. The retained backup is byte-identical in both cases. This exercises
rollback-mode recovery only. WAL input, automated repair,
power-loss and deployed-package recovery remain outside this increment.

Optional W3C trace context is validated as operation metadata. Static
diagnostic codes report refusal without manifest fields, paths or raw
SQLite errors. This increment emits no spans and adds no secret storage.
Node publication, invocation, immutable execution handles, the full
portable ACL contract and appliance rollout are separate increments.

### Command-line interface

The public CLI uses Clap's declarative command tree. The installed provider
operations retain their existing local validation and ownership boundaries.
Use `gway-remote provider --help` or a specific operation's `--help`.
Global `-j/--json` selects the same machine-readable results, `-t/--timed`
writes elapsed operation time to stderr, and `-M/--no-mutate` retains the
existing refusal before catalog writes. The default provider list is a readable
table. Generate (but do not install) completion scripts with
`gway-remote completions bash` (also zsh, fish, powershell and elvish).
The pilot receiver's protocol entry point and authorization are unchanged.
