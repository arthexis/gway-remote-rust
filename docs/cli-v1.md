# Proposed public GWay Remote Rust CLI v1

Status: design for review; not a statement of implemented commands.
References: [local deployment ADR](deployment-coordinator.md), [contract
vocabulary](glossary.md), [legacy contract map](contract-map.md).

## Baseline and compatibility policy

The Python public parser at [de4850e3](https://github.com/arthexis/gway-remote/tree/de4850e37f0a647cb2a2d0eaa21bfdd278a9ef94/gway_remote/cli)
registers 29 top-level names. Its entry point additionally dispatches
13 special CLI aliases/operations and an internal bridge. The current Rust
`gway-remote` binary exposes provider validation and local provider catalog
administration, not this whole contract. The Rust pilot receiver has a
separate restricted entry point. The following is a proposed retained surface,
based on that inventory and known active callers; not a proven zero-consumer
audit of every legacy alias.

Use **operation** for invocations and **topic** for groups. Keep the
`gway-remote` executable and familiar direct commands. No parallel public
Python/Rust command dialect. A compatibility alias must invoke the same typed
operation, preserve its effects and exit semantics, and have a tested migration
path. Do not make an old alias silently mean a different mutation or target.
Keep internal service entry points out of ordinary help, and retire them only
after their actual consumers migrate.

## Proposed top-level help

```text
gway-remote <operation|topic> [arguments] [flags]

Core
  status             Local installation and execution health
  doctor             Non-mutating cross-check of local installation
  hardware           Local hardware observation
  network            Local network observation
  logs               Read bounded local diagnostics
  deploy             Apply an exact repo revision locally
  deployments        List installed releases and receipts
  node               Enrolled-node inspection and explicit remote operations
  provider           Local provider registration and catalog
  register           Initial node enrolment and status/revocation
  wireguard          Local WireGuard observation/configuration
  bearer             Operator credential administration (local console)
  request            Operator request topic; existing contract retained
  feed               Local activity feed
  notify             Explicit notification emission
  watchdog           Explicit local hardware-watchdog topic
  watchtower         Gateway-server administration on its own host

Global flags
  -j, --json         Machine-readable output; pretty text by default
  -t, --timed        Timing diagnostics for each executed operation
  -M, --no-mutate    Refuse state changes; supported preview where defined
  -h, --help         Topic / operation-specific help
```

No Watchtower contact for local observations or deployments. Explicit node
routing is separate and never implied by the default. Preserve current
transport authentication on remote calls, and verify local product/host
permissions independently. Topic `--help` enumerates actual implemented
operations, with unsupported operations clearly marked or absent; do not
advertise mock functionality as available.

## Signatures and effects

The examples below describe the **target** CLI, not currently installed syntax.

| Signature | Effect and result |
| --- | --- |
| `status` / `doctor [--checkout PATH]` | Read-only; local identity, runtime health, installed revisions and bounded diagnostic observations. No remote probes by default. |
| `hardware [--extended] [--filesystem PATH ...]` / `network [--interface NAME ...] [--topology]` | Read-only known hardware/network observation. No configuration changes. |
| `logs [COMPONENT] [--lines N]` | Bounded read; typed/sanitized diagnostics. |
| `deploy REPOSITORY [REVISION]` | Local apply. Exact `owner/name`, revision defaults to `main` resolved once to SHA. Invokes the committed launcher; no GitHub workflow dispatch. |
| `deploy plan REPOSITORY [REVISION]` | Read-only Ansibler plan. `deploy REPOSITORY --no-mutate` is exactly this effect, or refuses if no supported plan. |
| `deploy status REQUEST_ID [--follow]` | Read existing node-local receipt; follow only polls. No retry, new attempt or mutation. |
| `deploy recover RECEIPT_ID` / `deploy rollback RECEIPT_ID` | Explicit reconciled operation through Ansibler under installed local authority; new request ID linked to prior receipt. |
| `deployments [REPOSITORY]` / `deployments retention [REPOSITORY]` | Read installed product identities and actual local receipts; compare/prune preview only. Actual retention mutation, if needed, belongs to Ansibler. |
| `node list` / `node status NODE` / `node doctor NODE` | Inspect current enrolment and observed health; no deployment permission inferred from the inventory. |
| `node verify NODE` | Explicit bounded read-only endpoint/identity/health probe. |
| `node exec NODE -- COMMAND` | Explicit remote execution only under current transport rights; submit one request, return receipt. Do not reinterpret Python's old top-level `exec` (which administers eligibility) as command execution. |
| `node result NODE REQUEST_ID` / `node cancel NODE REQUEST_ID` | Query the existing execution; cancellation is a separate mutating operation. Never blindly resend. |
| `node deploy NODE REPOSITORY [REVISION]` | Deliver authenticated deployment request, then execute the same local Ansibler invocation on the target. No callback to gateway. |
| `node deploy-status NODE REQUEST_ID` | Retrieve the target's existing local receipt through authenticated transport. |
| `provider validate MANIFEST` / `provider list` / `provider status [SOURCE]` | Read-only; use trusted installed local context by default. No new executable invocation on discovery. |
| `provider register MANIFEST` / `provider unregister SOURCE` | Local owner installation operations; versioned atomic catalog replacement. Internal migration operations remain available only in the supported maintenance contract. |
| `register NODE` / `register status [NODE]` / `register history [NODE]` / `register revoke SESSION_ID` | Preserve initial enrollment lifecycle and console-only sensitive output. Reset, repair, renew and replace remain explicit maintenance actions when implemented. |
| `wireguard endpoint show` / `wireguard endpoint set ENDPOINT` / `wireguard public-key` | Preserve useful local operations; set is mutating. |
| `bearer issue` / `bearer revoke PUBLIC_ID` | Existing private console administrator scope; no token logging, no deploy dependency. Other credential operations tied to surviving service use. |
| `watchdog show` / `watchdog enable` / `watchdog disable` | Existing semantics; explicit privileged configuration only, never changed by deploy. |
| `request …` / `feed …` / `notify …` | Preserve supported mobile/LCD/activity and notification semantics. Move implementation to existing owners if needed without breaking consumers. |
| `watchtower …` | Only gateway administration, enrollment and operational recovery where actually needed. No use in the local deploy path. |

For repository and revision, support either positional or explicit named forms
(e.g. `deploy arthexis/arthexis main` and
`deploy --repository arthexis/arthexis --revision main`). An explicitly
named Remote destination is expressed under `node deploy`, not inferred from
a missing argument; any compatibility `deploy ... --node NODE` alias must
be documented as remote routing and refuse ambiguity. Never default to 001.

## Global conventions

* `-j` / `--json` standardizes JSON on stdout, and `-t` / `--timed`
  records elapsed instrumentation on stderr around each invocation, including
  failure. No uppercase `-J`. Neither flag changes arguments/effects or
  context. Pretty output is default.
* `-M` / `--no-mutate` is enforced at invocation and nested dispatch.
  Read-only operations continue. A mutating operation may produce its
  documented read-only plan (deploy), otherwise refuse; never turn an
  unsupported mutation into a misleading successful no-op. Inhibit cancellation,
  provider registration, enrollment changes, notification emission and
  any other actual effect unless a validated preview explicitly exists.
* A status, follow or diagnostic operation never implicitly starts, repairs,
  restarts, polls an unrelated mutation or changes a node. Reserve retries
  to explicit operations with reconciled prior evidence.
* The native Remote CLI is not yet the full Gway expression/pipeline
  interpreter. Do not claim Python supports all Gway pipelines. Define
  meaningful names in typed operations so a future Gway adapter can bind
  producer context by parameter name. Explicit positional/named values win;
  reject conflicting duplicate explicit inputs. Default only absent
  values; no implicit coercion or arbitrary shell evaluation. Preserve
  `-` pipeline and `;` independent-chain semantics in the separate Gway
  interpreter, not by inventing parsing in this native executable.
* Exit 0 only for successful operation/result; nonzero for invalid arguments,
  unsupported, failed or uncertain; no fake success for a field rollout.
  Query of a failed receipt may itself succeed and faithfully report that
  receipt. JSON state distinguishes accepted/running from successful final
  verification. Preserve existing API/transport codes in compatibility
  projection; define fine-grained exit codes only after consumer audit.

## Legacy consolidation (all 29 parser names)

| Python operation(s) | Decision for Rust |
| --- | --- |
| status, hardware, network, doctor, logs, watchdog | Retain familiar direct/topic names; unify formatter/flags. |
| diagnose, report-bundle | Consolidate into `doctor` and bounded diagnostic export; keep aliases until consumer audit. |
| deploy, deployments, retention, reconcile, deploy-targets | Consolidate into local deploy and deployments topics. Reconcile becomes receipt-driven observation/recovery, targets no longer a hardcoded deployment authorization catalog. Retain explicit compatible read-only aliases temporarily. |
| deploy-batch, run, watch | Retire bespoke dispatcher and automatic eligibility/batch mutation after consumer cutover. Maintain temporary exact compatibility adapters for current manual workflow operations. Read-only watch can remain observation if useful; no `watch --apply` automatic deployment. Never map `--all` to blanket deployment/force. |
| node, exec, inspection-host-pin, inspection-host-rotate, host-key | Node inspection and identity/access topics; preserve existing host-key and eligibility behavior until explicit migration. Top-level exec previously administered eligibility, not execution: no silent semantic repurpose. |
| bearer, wireguard, register, watchtower | Retain actual enrollment/credential/transport functions in appropriate roles. Simplify duplicated options only with tests. |
| mcp | Consolidate local provider check into provider topic; retain MCP compatibility alias for existing consumers. |
| probe-csms | Move to CSMS provider/owner, not core Remote. |
| codex | Move AgentOps/worker-specific task operations to owning provider, not core Remote. |
| api | Service entry point, not routine human CLI; preserve existing installed consumers until replaced. |

Special dispatch outside parser: `request`, `request-mcp`, `notify`,
`feed`, `feed-provision`, `feed-maintenance`, `broker-generation`,
`broker-history`, `agentops-status-channel`, `observer-renew`,
`lcd-renew-prepare`, `bearer-renewal`, `probe-provision` plus internal
LCD bridge. Audit service and script dependencies; keep human-facing
request/feed/notify, move provider-specific helpers to owner packages,
and consolidate remaining provisioning/maintenance under internal reviewed
entrypoints. No removal just because a name looks unused.

Observed active sources: `appliance-deploy.yml` invokes
`deploy-batch --all --target` for eight products;
`remote.yml` invokes `run system-health` and pinned deployment tasks;
`watch-cli-freeze-repair.yml` references `watch`;
`install-mobile-api-wireguard.sh` expects the legacy API unit. Those are
concrete migration gates, not reasons to keep bespoke installers permanently.

## Acceptance sequence

1. Approve this command map and then inventory exact help, arguments, aliases,
   exit/JSON shapes and observed real consumers. Store fixtures without secrets.
2. Implement a shared typed parser/dispatcher/formatter for the supported
   subset; keep the receiver's special entrypoint independent.
3. Wire D1 local deployment request, native provider operations and existing
   receipt queries; test direct and named forms, global flags, collisions,
   pretty/JSON consistency, timing, local-only path and remote routing. Prove
   unsupported or read-only operations cannot become mutations.
4. Implement other core topics incrementally; run compatibility fixtures
   against the old Python source before migration. Do not add a parallel
   state-history DB or recreate app-specific control logic.
5. Only after equivalent consumers and rollback are proven, retire obsolete
   interfaces and aliases in an explicitly reviewed cutover. No deployment
   is implied by the CLI design or parser tests.
