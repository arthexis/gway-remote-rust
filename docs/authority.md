# Canonical request authority (R2)

No production migration yet. R2a introduces the pure `remote-auth` identity
and current credential policy. The serving adapter must authenticate against a
trusted read-only consistent snapshot of the existing registry, then use the
same stable operator identity throughout the request. A successful decision is
not an extra token, approval, or reusable grant. The receiver and ledger must
check real endpoint identity, binding, revocation, request ownership and
applicable OS privileges; an operation or provider cannot self-authorize.

## Identity and compatibility

- `CredentialId` and `PrincipalId` are distinct 96-bit types, exactly 24
  lowercase hexadecimal digits in legacy storage. Preserve historical root
  identities when no verified canonical operator binding exists. Never
  infer new enrollment from a successful token lookup.
- The operator scope `gway:execute` includes reads, and the old combined
  spelling has the same effective grant. A historical read token or observer
  remains read-only; no automatic promotion occurs during request admission.
  Service-only credentials cannot become a core operator; such services
  are independent providers and are outside this pure core decision.
- Authenticate the presented secret exactly once at the adapter boundary.
  Validate the leaf and each current ancestor's scope, expiry and revocation
  using one consistent snapshot. Missing rows, contradictory identity,
  malformed operator mapping, cycles or lineage longer than 32 fail closed.
  Check both direct parent attenuation and legacy leaf-versus-ancestor
  compatibility; malformed historical delegation edges are rejected rather
  than treated as a grant. The observer cannot delegate.
- Canonical mapping is for a verified full operator root only; otherwise
  historical root identity is stable across credential rotation. Credential
  value, secret and diagnostic source are not logged. The pure policy takes
  the current call's required generic core access, not individual action
  approvals or app-specific exceptions.

## Boundaries and remaining work

R2a does not read SQLite, validate secret digests, issue credentials, manage
OAuth, attest endpoints, authorize providers, or run commands. The
`CredentialSnapshot` interface is restricted to the trusted implementation:
the adapter performs real secret verification (constant time), current protected
registry snapshot reads, and verifies the operator mapping. It must not accept
MCP fields as identity or scope. Tests use mocks, never actual credentials.

Next: implement a read-only adapter against the exact protected legacy
credential store, node enrollment/peer identity and request ownership binding,
and differential migration evidence. The authority stays centralized; don't
copy legacy per-operation gates into independent provider repos and don't
weaken identity, integrity, existing restricted endpoints or resource limits.
Former app permissions aren't reintroduced as duplicate operator approvals.
