# ADR: Local deployment through the existing Ansibler launcher

Status: proposed for implementation, [#79](https://github.com/arthexis/gway-remote-rust/issues/79).
Revised after operator review: no Deploy Coordinator component or mandatory
Watchtower connection. Supersedes no installed recipe yet.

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
| Product repository | Committed `deploy.sh` generated before deployment, release declaration, assets, typed domain hooks, migration lineage and app readiness | Node address, identity, credentials, gateway catalog, generic fencing/recovery logic |
| Ansibler | Launcher generator during development, structural and typed effect checks, local plan/admission, resource locks, release staging/publication, service/timer fencing, backup/recovery, typed adapters, independent evidence and authoritative deployment receipt | GitHub credentials, fleet enrollment, app-specific rules, arbitrary command effects |
| Remote Rust CLI / node handler | Thin local adapter: canonical repo/revision, resolve GitHub using existing credential, invoke the existing deploy.sh, project local result and request identity | Separate coordinator, duplicated plan/locks/attempt history, product-specific scripts, deployment-specific secrets |
| Watchtower | Optional authenticated ingress and routing for a remote MCP/API request; queries the same node-local receipt later | Local deployment admission, initiating or supervising a local lifecycle, mandatory callback or connectivity during/after delivery |
| Node authority/supervisor | Effective identity, inventory and paths from protected node state, platform/capacity, approved engine, exact admitted artifact, process containment, independent readback | Permissive fallback, ad hoc shell routes or duplicate control-plane installs |
| GWay Repo/GitHub | Repository/ref/artifact access through existing credential and GitHub protection; CI evidence | Host admission or field mutation |

A repository list used by CI Base for audit is not a deployment authorization
list. The operator's GitHub credential must be able to read the requested
repository/artifact; the authenticated Remote operator must be authorized on
the selected enrolled node. Product identity and supported typed contracts are
integrity/compatibility checks, not a second allowlist. Never grant privileges
solely from repository access, source declarations or an unreviewed module.

## One explicit deployment operation

The command `gway-remote deploy` is a thin convenience interface, not a new
component. A local invocation needs the current authorized local operator,
GitHub access and the already-installed trusted Ansibler engine, not
Watchtower. A remote invocation uses Watchtower only to deliver an authenticated
request to the node. Once delivered, the exact same node-local implementation
runs independently. It never calls Watchtower for a second decision, plan,
checkout, lease, progress, completion or recovery. If the ingress disappears,
the accepted local operation continues; after reconnection the gateway reads
the same existing receipt. No speculative redispatch.

For new deployments the local request identifies canonical repository, exact
revision and operation. A human-facing `main` selector is resolved once using
the existing authorized GitHub route. The product repository MUST contain its
generated executable `deploy.sh` and reviewed release declaration **at the
selected commit**. The generator runs during product development and updates;
CI validates the committed launcher and contract before publication. Deployment
never constructs, rewrites or repairs the launcher, and never downloads a
second installer based on repository name. If the committed launcher is
missing/incompatible, refuse before mutation.

The local adapter retrieves the pinned repository/artefact, hands the existing
launcher and request to Ansibler under the installed authority/supervisor, and
returns the engine's result. Ansibler owns the plan, attempt, lifecycle resource
conflicts and durable receipt; Remote does not implement another coordinator,
plan model, lock manager, state machine or release-history database. The
handler may validate typed references and correlate its existing generic
request/transport receipt with the local Ansibler receipt; it does not replace
the latter. No new work on merge or push.

Local authority checks exact artifact provenance, platform/architecture,
engine and typed effect compatibility and effective resource/rights. Repo
metadata cannot supply arbitrary root commands, URLs, options, paths,
credentials or new effect definitions. Protected node configuration is the
source of inventory and resource identity; no hardcoded node-specific branches.
Only conflicting mutating attempts serialize. A GitHub credential is not
a host privilege grant.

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

The one authoritative Ansibler deployment receipt is durable on the node.
Track the stable request/attempt, revision, artifact digest, contract/version
and local installation identity before mutation: what was installed and where.
Record the actual effective OS execution account (Unix username and numeric
UID on Linux) observed by the local engine. Include it in the persistent local
installation record and the immutable attempt receipt; never accept it as a
caller-supplied identity. The product contract may declare a required service
account or role, not the observed executing account.
Do not persist an authority/authorization reference, MCP principal, OAuth token
or Watchtower pointer in the deployment contract or receipt. Authentication and
authorization belong to the transport at delivery; local OS permissions and
installation integrity checks remain effective. The existing Remote transport
receipt only correlates a remote request to that local deployment receipt.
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

1. **D1**: thin versioned typed invocation and receipt reference in
   `remote-protocol`; use the existing Remote request correlation for remote
   delivery, and leave lifecycle plan/attempt/evidence to Ansibler. No process launches.
2. **D2**: local supervised adapter to an accredited Ansibler launcher. A pre-existing
   committed launcher is mandatory. Both direct CLI and delivered MCP use the
   same node-local entry; demonstrate no Watchtower connection in the runner. Fake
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
   local adapter and shared engine. Retire obsolete product-specific Python Remote recipes and
   redundant static tests after the matching coverage is demonstrated. No dual
   production route, surprise migration or automatic deployment.

Each product's PR CI calls the shared Ansibler validator on its full contract
and relevant typed extensions using a pinned engine. Do not add handwritten
assertions that merely duplicate generic static checks. Keep product runtime,
framework migration, recovery and security tests: passing static checks does
not prove successful real execution. Keep tests against unsupported legacy
contracts until their entrypoints are retired.

### D1 native wire scope

The `LocalDeployRequest` contains only schema version, request ID and a
closed operation. `plan` / `apply` supply a canonical GitHub coordinate and
`main` or an exact SHA; `main` is resolved once at the node. `status` uses the
existing request ID and must not launch a process. `recover` / `rollback`
are new explicit requests with a different ID, referencing a prior receipt.
The optional remote envelope adds only a canonical target node and is stripped
after authenticating delivery and verifying the independently observed endpoint.
No `principal`, authority reference, execution user, token, custom installer
path, command, environment or force flag is accepted. `DeployReceiptRef`
correlates the same request ID and optional terminal receipt digest; it does
not duplicate Ansibler's lifecycle model. D1 is I/O-free, not a deploy command
implementation and not proof of a live installation.

## Owner clarification (2027-01-01)

Remote Rust itself is a consumer of the autonomous native Ansible bundle. Its
committed `deploy.sh` is prepared with the exact package and controller wheels;
it does not require an installed Ansibler CLI or Python Remote. Other product
repositories are supported only when they ship an existing `deploy.sh`; no
other installer model or fallback is implemented for now. Local source execution
requires no GitHub, Git metadata, checkout preflight or Watchtower. Remote's
separate acquisition operation may resolve an explicit commit, branch, tag or
default branch HEAD under its existing authorized GitHub access. The product
launcher must own lifecycle and result; do not invent a second orchestrator.
Remote Rust owns the versioned MCP provider registration module and typed effect
descriptor. Ansibler validates and bundles that independently reviewed contract;
it does not own the Remote registration API or loosen its authority checks.
