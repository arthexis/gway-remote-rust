# Missing phase contracts for the Remote Rust consumer

A5 uses the pinned Ansibler engine and installed collection. The isolated
container exercises the owning Rust operations directly to gather evidence
where the deployment checker must refuse. Its success does not admit an
Ansibler cut. R9d code and simulated invocation tests come from main.
The A5 container does not call or launch providers.

## Pinned checker behavior

| Rule | Location under ansible/ | Reason |
| --- | --- | --- |
| PHASE002 | `hooks/cut/tasks/main.yml:3` | The checker has no trusted mutation effect for `ansibler.gway.provider_register`. Having an installed module with argument documentation is insufficient. The digest, generation and manifest also arrive through unproven templates. |
| PHASE002 | `migrations/r9c/ledger/main.yml:3` | The task is a general command with templated arguments. A literal argv prefix and disabled argument expansion do not certify the conditional owner migration or its effect. |
| PHASE003 | `migrations/r9c/ledger/main.yml:21` and `:22` | The `changed_when` and `failed_when` expressions override Ansible's success and change interpretation. The checker cannot verify their execution context or treat them as evidence of phase completion. |

The pinned lifecycle catalog verifies its own packaged SQLite migration
module for its supported contract. It cannot confer phase authority on the
GWay extension or replace Remote's conditional ledger upgrade. A5 keeps
the original tasks and requires the exact four refusals. A future approved
adapter gets a separate positive fixture while these legacy cases continue
to refuse.

## Proposed declarative interfaces

The following are proposed operation families, not accepted YAML keys or
implemented module names. A consumer selects an approved versioned
operation, declared resource references and intent. Only the registered
implementation translates those fields to a fixed local owner operation.

| Field | Catalog registration v1 | Owner SQLite transition v1 |
| --- | --- | --- |
| Phase and effect | Cut only. Change the catalog attached to exactly one declared store, with read-only status in check or reconciliation. | Declared migration entry in cut only. Change exactly one declared store from a reviewed source to target shape, with read-only preflight and reconciliation. |
| Consumer inputs | Protected store ref, provider ID, present or absent, expected generation, complete validated manifest ref for present, approved owner adapter and release evidence refs. | Store ref, exact typed source and target markers, migration operation ID, owner adapter and release evidence refs, protected backup ref and its independent digest and ledger ID. |
| Runtime evidence | Current attempt and fence, protected executable identity and digest, stationary alias and artifact, current catalog status and expected generation. | Current attempt and fence, quiescence of declared writers, exact source shape and release, stationary standalone backup, matching digest and ledger identity, capacity and reviewed restore pair. |
| Result | Typed unchanged, applied, refused or uncertain. Correlate source, observed generation, canonical manifest digest and operation attempt. Read-only status alone cannot verify private artifact continuity. | Typed unchanged, applied, refused or uncertain. Correlate attempt, before and after marker, ledger ID, backup and source fingerprint. Confirm target validation with the owning CLI. |
| Interruption | Reconcile with protected evidence and current status. Do not replay a mutation whose outcome is uncertain. | Reconcile source or complete target before any further action. Retain a hot journal and backup under the fence. Never restore a stale image over newer writes. |

Ansibler owns a reviewed effect catalog with trusted extension admission,
exact version and digest binding, and enforcement over phase reachability,
check mode and resource scope. It owns typed reference resolution from
protected authority and attempt-bound evidence, not general templating.
The generic controller enforces fencing, release and backup prerequisites,
bounded result decoding, sanitized diagnostics and explicit reconciliation.
Result meanings belong to the trusted operation contract. Consumer
predicates cannot override them. Unknown versions, arbitrary executable
or argv inputs, undeclared stores, phase changes via inherited modifiers,
and unavailable or mismatched evidence must refuse.

Remote Rust declares the store, its owners, writer services and timers,
the allowed version pair and adapter, along with protected references
to release, manifest and backup evidence. Remote remains responsible for
catalog validation, compare-and-swap, exact SQLite schema and identity,
and transactional updates through its writer. The consumer cannot
self-register new mutation effects or ask the checker to trust an
arbitrary executable. No runtime provider invocation participates.

## Acceptance before the real cut

Exercise only a separately reviewed positive adapter in a disposable
environment. Verify write-free check mode and completed retry, rejection
of mismatched pins or stale attempts, unresolved modifiers, phase and
store mismatches, and interrupted pre- and post-commit recovery. Keep
the same negative checks for the generic command and untrusted module.
The source 11 fixture is synthetic. The deployed package, observed schema,
durable service fence and matched backup restore from
[#66](https://github.com/arthexis/gway-remote-rust/issues/66) remain pending.
