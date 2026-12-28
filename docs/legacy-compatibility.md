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
