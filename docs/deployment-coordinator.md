# ADR: Remote as deployment coordinator, Ansibler as lifecycle engine

Status: proposed for implementation, [#79](https://github.com/arthexis/gway-remote-rust/issues/79).
Supersedes no installed recipe yet. This is an elaboration of the existing
architecture/provider boundary, not a new permission or deployment trigger.

## Why the current shape is unreliable

The public Python baseline [de4850e3](https://github.com/arthexis/gway-remote/tree/de4850e37f0a647cb2a2d0eaa21bfdd278a9ef94)
owns Arthexis's 294-line `deploy/abb/arthexis.yml`, guarded activation Python,
Drive units and provider reconciliation. Arthexis owns a separate local
`install.sh`. Both are legitimate but divergence makes source, CI and
production installation different contracts. The Rust pilot's
`quality-deploy` is also a temporary target-specific installer, not a pattern
for every product. A5 under #66 has offline evidence but is not yet a generic
field executor. Do not transfer the app-specific code into Rust.

## One owner per responsibility

| Owner | Owns | Does not own |
| --- | --- | --- |
| Product repository | Versioned generated `deploy.sh`, Ansible release declaration and assets, domain hooks, migration lineage and app readiness | Node address, identity, credentials, gateway catalog, generic fencing/recovery logic |
| Ansibler | Generated launcher, structural and typed effect checks, release staging/publication, service/timer fencing, backup/recovery primitives, typed adapter interface and evidence | GitHub credentials, fleet enrollment, app-specific rules, arbitrary command effects |
| Remote Rust coordinator | Authentication, canonical target, existing permissions, immutable request/attempt, dispatch/reconciliation, resource conflicts, execution progress and durable receipt | Product-specific scripts, database migrations, systemd layouts, repository-specific permission lists, deployment-specific secrets |
| Node authority/supervisor | Effective identity, inventory and paths from protected node state, platform/capacity, approved engine, exact admitted artifact, process containment, independent readback | Permissive fallback, ad hoc shell routes or duplicate control-plane installs |
| GWay Repo/GitHub | Repository/ref/artifact access through existing credential and GitHub protection; CI evidence | Host admission or field mutation |

A repository list used by CI Base for audit is not a deployment authorization
list. The operator's GitHub credential must be able to read the requested
repository/artifact; the authenticated Remote operator must be authorized on
the selected enrolled node. Product identity and supported typed contracts are
integrity/compatibility checks, not a second allowlist. Never grant privileges
solely from repository access, source declarations or an unreviewed module.

## One explicit deployment operation

The existing deployment request/receipt is the public compatibility surface;
use a typed native contract underneath, not a new workflow per repository.
The request identifies canonical repository/product, exact revision, enrolled
node and explicit operation (`plan`, `apply`, `status`, `recover`, `rollback`).
Use the existing request identity and distinguish a new explicit operation from
polling the same accepted one. A `main` convenience selector resolves once to
an immutable revision under the current authorized GitHub route. A plan is
informational, not authorization; no automatic enqueue on merge or push.

The controller obtains an immutable artifact and reviewed release declaration,
checks its provenance and exact revision, platform/architecture compatibility,
controller engine version and approved typed effects. Repository metadata
selects the contract it supports; it cannot supply arbitrary root commands,
URLs, options, paths, credentials or new effect definitions. Inventory and
resource identity come from trusted node authority; do not infer a node from
repo name, host label in source or a hardcoded installer branch. Only one
admitted mutating attempt may own conflicting resources, while unrelated
health and read operations remain available.

Before activation, verify exact staged revision, complete dependencies,
writer/timer scope and coherent backup. Execute only the reviewed shared
lifecycle engine through the node-owned supervisor, outside the application
being replaced. This also lets Remote update itself without relying on the
worker process being replaced. Let product hooks do only typed effects; for
Django, the migration graph and seed remain Django-owned, not reimplemented
as generic raw SQLite migrations. No unverified `command` or `shell` effect
qualifies for phase admission. An unsupported contract blocks the deployment
without mutating the host; keep the already accepted release in service.

## Receipts and evidence

One request ID remains stable across dispatch, node acceptance, progress and
terminal result. Bind the planned and admitted revision, artifact digest,
contract/version, target installation identity and attempt before mutation.
Record the actual release and independent active process/revision, health,
provider catalog generation if applicable, backup/restore outcome and cleanup.
The receipt separates admission, staging, fencing, migration, publication,
verification and cleanup. Success requires independent readback of the exact
requested revision and healthy service; exit zero or a successful GitHub run
alone is not field evidence. Failures before dispatch, failed effects and
uncertain outcomes have distinct dispositions. A later polling request never
causes another invocation. A crash, cancellation or lost result preserves the
fence and evidence; recovery and rollback are explicit reconciled operations.
Never restore an old DB over newer accepted writes. Keep GitHub workflow history
and existing durable receipts, not another competing release-history database.
Use OTEL only as diagnostics, not authorization or receipt evidence.

## Sequencing and tests

1. **D1**: versioned typed request/plan/receipt and compatibility projection in
   `remote-protocol`, durable binding in existing ledger; no process launches.
2. **D2**: generic supervised adapter to an accredited Ansibler contract. Fake
   engine and disposable Linux VM prove resource serialization, exact artifact
   and active revision, stale plan/target, cross-node and wrong identity rejection,
   cancellation and uncertain interruption, no replay, recovery and rollback.
3. **D3**: Remote Rust itself consumes the shared engine under #66/A5, with its
   native ledger and provider registration typed extensions. First actual
   acceptance on disposable equivalent of 004; field 004 needs explicit order.
4. **D4**: Arthexis [#983](https://github.com/arthexis/arthexis/issues/983) is
   the Python/Django consumer. Move actual application unit assets, migrations,
   data backup/restore, pre/post-readiness and provider registration. Rehearse
   fresh install, upgrade, interruption, restore and unchanged non-Arthexis
   services on disposable ABB-equivalent environment. Do not reuse the Python
   Remote installer as the production execution engine behind a different name.
5. **D5**: only after independent evidence and a specific operator publication
   request, switch a single existing product deployment entrypoint to this
   coordinator. Retire obsolete product-specific Python Remote recipes and
   redundant static tests after the matching coverage is demonstrated. No dual
   production route, surprise migration or automatic deployment.

Each product's PR CI calls the shared Ansibler validator on its full contract
and relevant typed extensions using a pinned engine. Do not add handwritten
assertions that merely duplicate generic static checks. Keep product runtime,
framework migration, recovery and security tests: passing static checks does
not prove successful real execution. Keep tests against unsupported legacy
contracts until their entrypoints are retired.
