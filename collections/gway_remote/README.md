# Remote Rust-owned Ansible collection

`gway.remote.provider_register` is the product-owned successor to the
existing `ansibler.gway.provider_register` adapter. The initial implementation
is taken from the reviewed Ansibler main `1e1a994` at
`extensions/gway/plugins/modules/provider_register.py`, with only ownership
and FQCN documentation changes. Its check mode, pinned executable digest,
non-root execution, bounded protocol, generation compare-and-swap, exact
readback and uncertain outcome behavior remain unchanged. No provider is
launched by the module, and no registry initialization or service control is
added. An authenticated, trusted local controller remains responsible for
artifact custody, the actual quiescence fence and authorized generation.

The versioned `effects/provider_register.v1.json` is the semantic contract
for independent pinning by Ansibler. It declares observation, registration
and withdrawal effects and their deployment phases. This descriptor is not
runtime admission: the existing adapter uses `state`, `generation`, and
Ansible check mode rather than `operation/resource` fields. A reviewed
controller binding must connect those inputs and enforce the evidence
requirements before a real consumer gate accepts it. Do not reinterpret
check mode, claim phase admission, bypass the previous collection, or permit
untrusted manifests or executables. Existing consumers retain their old
pinned module until migration has independently passed.

A product that publishes an MCP provider can bundle this collection and the
reviewed effect descriptor with its offline deployment package. No installed
Ansibler executable is required. Remote Rust owns behavior and protocol;
Ansibler owns static checking, contract binding, lifecycle and evidence.

The initial collection test installs its archive locally, dispatches the
unchanged module only against an inert synthetic CLI and fixture state, and
checks the existing validation/refusal, check mode, no-op and uncertain
outcome behavior. No real ledger, provider, service, enrollment or network
is used. The real Rust fixture binding and consumer-by-consumer switch
remain separate prerequisites.
