# ADR 0001: independent typed control plane

See [design status](design-status.md) for the integrated baseline, preview
limits, and pending runtime decisions.

Status: accepted for implementation; no fleet cutover.

## Boundaries

- `remote-protocol`: typed IDs, operation DTOs, limits, state/error variants,
  serialization and documented legacy encoding. No I/O or provider imports.
- Integrated libraries: auth (identity, policy and read-side adapters) and
  ledger (single-writer durable state and historical projection).
- Planned crates: transport (authenticated SSH bridge), federation (manifest,
  discovery and MCP invocation), runtime (OS-specific worker, artifacts and
  generic deployment runner).
- Binaries: Watchtower gateway, node agent, CLI. Rust core should run with no
  application installed; provider executables can use any language.
- Watchtower authenticates, routes and reconciles; it does not manipulate
  application databases, perform app-specific operations or replace external
  service credentials. Preserve actual OS privileges and restricted-node
  capabilities.

## Authority

One initial, operator-owned node enrollment and a canonical principal.
Validate the same current authority and authenticated endpoint binding on
subsequent requests; do not invent per-provider or per-operation approval
systems. Credential rotation/revocation, scope, peer identity, ownership,
request integrity, actual resource constraints and external service permissions
remain meaningful checks. Preview is informational. No generalized capability
expansion for restricted relays.

## Delivery

One request identity and payload binding across hops. Persist before dispatch
and at acceptance; reconcile uncertain delivery using the same ID. Never
automatically resend a possibly executed mutation. Preserve historical receipts.
Only resource-incompatible operations serialize; routine health reads and cloud
CI do not reserve a node. Externally visible error shapes distinguish rejected
before dispatch from uncertain outcome. Rollback software does not roll back
external effects.

## Providers

Installers own their manifests, release revision, executable and metadata.
Discover and validate dynamically, route by provider/node, honor declared
capability and ownership. The core does not carry imports, hardcoded
application choices, installation recipes or signing/publication workflows for
Android, Box, OCPP, Odoo, Repo, Arthexis, or other providers.

## Versions

Preserve public MCP/HTTP and existing internal wire protocol first. Legacy
wire profiles 2/3 are not protocol-v2 negotiation. Use authenticated capability
negotiation before sending a different envelope, never fallback after a
mutation may have been accepted.
