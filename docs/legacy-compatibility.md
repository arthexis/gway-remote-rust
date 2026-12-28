# Compatibility inventory

Baseline (source, not live deployment):
[arthexis/gway-remote @ 0731157f7281f8be82d7766f3c5ebc1bc39cd50f](https://github.com/arthexis/gway-remote/tree/0731157f7281f8be82d7766f3c5ebc1bc39cd50f).
The [machine-readable inventory](../contracts/legacy-inventory.json) contains
source-declared receiver operations with exact field sets, including owner-bound
and coordination operations, plus client bindings observed in the architecture
review (not current live eligibility). All entries are pending in this repo.
No live registration data, credentials, requests or provider contents were read.

Contract references from that baseline:

- [node_exec_protocol.py](https://github.com/arthexis/gway-remote/blob/0731157f7281f8be82d7766f3c5ebc1bc39cd50f/gway_remote/node_exec_protocol.py)
  one JSON request per legacy Linux receiver, byte bound, exact per-op fields.
- [node_exec_contract.py](https://github.com/arthexis/gway-remote/blob/0731157f7281f8be82d7766f3c5ebc1bc39cd50f/gway_remote/node_exec_contract.py)
  identifiers, output/cursor, profiles, state transitions and relay restrictions.
- [node_exec_internal_wire.py](https://github.com/arthexis/gway-remote/blob/0731157f7281f8be82d7766f3c5ebc1bc39cd50f/gway_remote/node_exec_internal_wire.py)
  owner-bound and coordination payloads.
- [mcp-provider-manifest-contract-v1.md](https://github.com/arthexis/gway-remote/blob/0731157f7281f8be82d7766f3c5ebc1bc39cd50f/docs/mcp-provider-manifest-contract-v1.md)
  provider manifest. [Native node contract](https://github.com/arthexis/gway-remote/blob/0731157f7281f8be82d7766f3c5ebc1bc39cd50f/docs/native-node.md)
  Windows/foreground node.
- [Operator commands](https://github.com/arthexis/gway-remote/blob/0731157f7281f8be82d7766f3c5ebc1bc39cd50f/docs/operator-commands.md)
  CLI, enrollment and diagnostics; [MCP authentication](https://github.com/arthexis/gway-remote/blob/0731157f7281f8be82d7766f3c5ebc1bc39cd50f/docs/mcp-authentication.md)
  and [Watchtower recovery](https://github.com/arthexis/gway-remote/blob/0731157f7281f8be82d7766f3c5ebc1bc39cd50f/docs/watchtower-supervised-recovery.md).

## Start with the legacy execution contract

Synthetic request (not a real node or receipt):

```json
{"operation":"submit","node":"gway-999","request_id":"0123456789abcdef0123456789abcdef","command":"hostname"}
```

Ordinary execution: 60 s, 128 MiB; explicit profiles standard 300 s,
extended 900 s. Profile wire v2 retains 128 MiB; profile wire v3 carries
memory_max_bytes (512 MiB standard or 1024 MiB extended). These are contract
limits, not proof that a particular node/profile is admitted. Legacy internal
result cursor is a nonnegative integer; public output cursor is a distinct
wire value. The 32 lowercase hexadecimal request ID is strict and never
repaired. Do not treat JSON-RPC ID, receipt ID or Git SHA as request ID.

## Open evidence before any cutover

- Fixture corpus: valid/invalid per operation, schema and exact outputs,
  old client API and CLI behavior, owner binding, recipient routing.
- Complete runtime-discovered catalog and API schemas in an authorized
  environment; date, revision, consumer inventory and explicit unknowns.
- Confirm exact ledger, credentials and binding migrations; compare four
  Python/Rust peer combinations and test rollback on disposable fixtures.
- Hosted build/checks are not node deployment or physical acceptance.

## R1a: typed execution codec

The first implemented subset is the eight scalar operations `submit`,
`result`, `cancel`, `limits`, `runtime_profiles`, `submit_profile`,
`result_profile`, `cancel_profile`. Other operations are explicitly
unsupported until their typed, independently reviewed adapters are added.
No decoder side effects, no node admission, and no provider-specific policy.
Frame syntax is checked before transport; decoding errors have stable
sanitized codes, not a proof of rejection by another server.

Deliberate tightening: reject repeated top-level keys rather than Python
JSON's last-wins behavior. The generic NodeId permits canonical lowercase
host names but does not grant ownership, eligibility, shell access or
support for a previously unknown node. The legacy Linux endpoint's exact
identity/capability checks must be preserved by the authority and transport
increments. Internal output offsets must be 0..=1,048,576, matching the Python worker
for both result and result_profile; out-of-range values are rejected, not
truncated (including through the public LegacyCursor constructor). The
canonical wire is UTF-8 JSON without a BOM (current Watchtower sender emits
UTF-8). Python accepts additional encodings such as UTF-16/32 and a BOM;
Rust deliberately rejects noncanonical encodings. Check actual consumers
for this difference before cutover; do not introduce fallback dispatch. Client-visible status/receipt shapes and provider/deploy
operations are planned next; this crate cannot dispatch anything.

## R1b: correlated execution replies

The pure node reply decoder takes the original validated request, requires its
node, request ID and profile binding, and separates start, cancel and worker
result. Rejection with the exact capacity/admission reason is represented
separately from worker-readiness uncertainty. A cancellation acknowledgement
is not terminal cancellation. Active results cannot carry process exit codes,
terminal results carry optional exit/time evidence (available succeeded must
have exit code zero), and expired result tombstones do not produce output or
a complete receipt. Decoder failure after send never means not sent. A received
node snapshot is not independently verified application completion. Transport
authentication and durable evidence are R2–R4 responsibilities.

This increment targets canonical worker reply shapes for the six
submit/result/cancel operations; limits/capabilities, external gateway start
and unavailable-result shapes, provider/deploy receipts and other operations
remain separate typed adapters. Queued launch failure is a valid transition:
worker source sets failed from queued on launch failure, despite the older pure
transition table omitting it. Preserve canonical RFC3339 timestamp text,
decimal bounded cursor and byte-bounded output; Python accepts some
noncanonical timestamp/offset/extension forms. Detect them in corpus/consumer
inventory rather than interpreting an unrecognized remote reply as successful.

### Output and correlation corrections

The raw worker output slice is 16,384 bytes. Python decodes malformed UTF-8
with replacement; a 16,384-byte slice can legitimately expand to 49,152
decoded UTF-8 bytes. The codec bounds the minimum possible source bytes
(decoded UTF-8 bytes minus two per replacement character) plus diagnostics,
and retains the reply frame cap. This is a conservative
syntax bound, not evidence of original bytes. Cursor values are offsets
in the original byte stream, not the decoded text. Never advance from text
length. Validate next/resume offsets against the request; the resume offset
cannot regress or exceed both the requested offset and the reported
available bytes, and a present next cursor must match progress resume.
A request past the current end remains valid. Reject duplicate object keys
at every nesting level; do not accept a last-wins progress value.

## R1c: capabilities and public execution arguments

The two remaining scalar request types (limits and runtime_profiles) now have
a correlated observational reply codec. Recognize canonical profile v2
offers and the complete optional v3 memory group, exact named profile
runtime/memory combinations, bounded slot counts and identity. A capability
snapshot is not evidence of authority, availability, actual current capacity
or permission to start work. New wire versions must be negotiated before
dispatch and are not interpreted as known versions.

Public node_exec arguments are parsed separately from internal receiver
requests, using strict field sets, a 0..10-second inline wait, typed positive
minima for auto, no minima on explicit/ordinary requests, and the exact
ordered legacy/default/standard/extended candidate calculation. No unknown
principal, caller-selected identity, implicit fallback, reservations or
admission decision. Automatic/explicit-profile requests use the asynchronous
contract. The body is bounded and duplicate keys at all levels are rejected.

### R1d: public execution payloads

`node_result` and `node_cancel` accept the original request ID; a result
cursor is an integer byte offset (default zero, maximum 1,048,576). The
caller cannot supply a principal, a node, or profile metadata to a follow-up.
The observed binding is a separate value, not an authorization proof; the
authenticated ledger must supply it on the serving side.

A public start reply can be a bare gateway ledger snapshot, a proven typed
rejection, an inline ordinary worker receipt, or a compact unavailable terminal
observation. A ledger's terminal state is not proof that output is available.
Correlate the node and request ID; for a profiled start correlate the profile,
runtime/version and any advertised memory to the requested alternatives.
Follow-ups validate the original binding and reuse the node receipt codec.
Compact `node_result_unavailable` replies may lack profile fields, as the
legacy gateway emits only the known ledger state with `result_available:false`.
Do not treat this as cancellation, a lost job, or permission to retry.
Capacity/admission and pre-claim deadline rejections require the exact known
reason and matching profile evidence. Expired worker results remain distinct.

This codec covers the correlated JSON payload inside MCP content, not the
outer JSON-RPC/MCP envelope, signed bridge, diagnostic or recovery metadata.
Opaque outer failures and invalid/unmatched payloads do not establish whether
dispatch happened. The transport and ledger phases must preserve that
uncertainty. No execution or authentication is implemented in R1d.
