# Legacy contract map and ownership

Pinned public Python reference:
[0731157f7281f8be82d7766f3c5ebc1bc39cd50f](https://github.com/arthexis/gway-remote/tree/0731157f7281f8be82d7766f3c5ebc1bc39cd50f).
The owner names below are design boundaries, not statements of the live
deployment. Inspect actual consumers/versions before migration.

| Surface | Current source/document | Consumer to verify | Target owner / blocker |
|---|---|---|---|
| CLI | `gway_remote/__main__.py`, `docs/operator-commands.md` | Operator CLI, scripts, systemd/Ansible entry points | Thin Rust CLI; capture complete help/args/output fixtures, inventory scripts. |
| HTTP + identity | `docs/mcp-authentication.md`, `docs/mcp-oauth-refresh.md`, the gateway and enrollment ledgers | Android client, operator, MCP clients; OAuth discovery/authorize/token/refresh/connect and /mcp | Auth + Watchtower; retain issuer, stable principal, WebAuthn, scopes and revocation; actual client/schema/session fixtures still pending. |
| MCP tools | `gway_remote/mcp_bearer_gateway.py`, `docs/mcp-node-routing-716.md`, `docs/mcp-owner-bound-providers-777.md` | ChatGPT MCP, SDK and app connectors; 223 historical observed bindings in inventory | Watchtower + federation generic adapter; query actual tools/list and alias consumers with authorized read-only checks later. |
| Node wire | `gway_remote/node_exec_protocol.py`, `node_exec_internal_wire.py`, `node_exec_contract.py`, `docs/native-node.md` | Existing Watchtower, Linux forced-command receiver, Windows native bridge | Protocol + transport; 40 source-declared op field sets, eight scalar fixtures initially; other operation semantics/results pending. |
| Execution and receipts | `gway_remote/node_exec_worker.py`, `docs/executor-runtime-profiles-981.md`, `docs/deployment-evidence-contract-v1.md` | MCP result/cancel/diagnostic, UI feed, recovery tooling | Ledger + runtime; preserve correlation, cursor shape, state, profile version, limits and tombstones; migration/negative fixtures pending. |
| Enrollment & release | `gway_remote/watchtower_enrollment_ledger.py`, `docs/initial-node-authority.md`, `docs/watchtower-supervised-recovery.md` | Enrolled nodes, normal deployment operator | Auth/runtime/ledger; no reenrollment, prove release compatibility and recovery, preserve private identities/receipts. |
| Provider manifests | `docs/mcp-provider-manifest-contract-v1.md`, `docs/mcp-node-owned-manifest-lifecycle.md`, `docs/mcp-node-deploy.md` | Android Ops, Box, Repo, Odoo, OCPP, Arthexis, other owners | Provider owns install/deploy/behavior, federation validates and routes. No dependency on vendor-specific app logic. |
| Files/artifacts/feed | `docs/artifact-store.md`, `docs/node-file-upload.md`, `docs/activity-feed.md` | Android, CLI, MCP and provider clients | Generic artifact and event contract; preserve owner, TTL, digest, external dimensions and public shape. |

## First sanitized corpus

`crates/remote-protocol/tests/fixtures/legacy_exec_requests.jsonl` contains
eleven synthetic requests independently prepared from the public baseline.
They use a made-up test host, request identity and harmless text. They exercise
eight operations and both runtime profile versions; not a transcript of
production use. The adjacent-independent test suites may grow the corpus in
subsequent PRs. The SHA-256 ledger `contracts/corpus.sha256` binds the initial
corpus and source-declared inventory, and is refreshed by an intentional,
reviewed contract change. Verify from the repository root:

```sh
sha256sum -c contracts/corpus.sha256
```

R0 captures the baseline, owner map, known consumers and gaps; it does not
certify all live client aliases or old/new peer pairings. The independent
oracle executes only mocked/authenticated-boundary-free fixtures in a clean
checkout of the pinned public Python source; no host, real credentials or
provider service is needed.
