# Canonical request authority (R2)

See [design status](design-status.md) for the integrated baseline, preview
limits, and pending runtime decisions.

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

## R2b: legacy read-only credential adapter

The Linux gateway's protected installation configuration supplies the absolute
registry path and expected writer UID; the API never takes these from an MCP
request. Reuse the existing credential table and, where present, delegation
and singleton operator tables. A single read-only SQLite transaction performs
the lookup, SHA-256 digest check with constant-time comparison, and the pure
R2a policy. No table creation, schema normalization, token issuance, grant
rewrite, WAL replay override, or fallback to a different store. The adapter
checks the immediate store directory and file owner/permissions, refuses links
and opens with SQLite READONLY/NOFOLLOW. Connection-local query-only and
trusted-schema settings do not alter the persisted registry. The service
account and trusted configuration remain deployment responsibilities. In WAL
mode normal SQLite read access requires valid sidecar access; never mark a
changing registry immutable just to open it.

The legacy credential uses the `gwr_` prefix, lowercase 24-hex identifier and
ASCII secret. Preserve underscores in the secret. Accept bounded historical
ASCII secret lengths (1–256 bytes); issued secrets are 43 bytes. Invalid or
oversized inputs, missing rows, malformed digests, SQL failure, unexpected
partially installed identity tables and invalid operator links do not grant
anything. Dedicated service credentials remain outside core execution. Owner
mapping must match the singleton operator record; older unmapped roots
retain their stable identity. The legacy bridge's historical read-leaf
identity projection is a separate compatibility concern for R4, not an
alternate grant. The existing OAuth issue/refresh service remains responsible
for credential creation and revocation until its own reviewed migration.

The adapter is Unix-only, because the protected current registry is hosted on
Linux; Windows builds still compile the pure authority and wire contracts.
The lockfile pins the SQLite binding and bundled SQLite library, RustCrypto
SHA-256 and subtle constant-time comparison. R2b exercises only synthetic
local stores; no connection to production. Actual packaging, ABI,
store permissions and service-account integration belong to the pilot gate.

## R2c: current enrollment, peer binding and request ownership

The gateway's canonical enrollment source provides the current attested node,
private endpoint, host-key fingerprint, identity validity, and installed
runtime boundary. The old eligibility projection is a migration input, not a
new flag to authorize each tool; an unverified, expired, revoked or previously
ineligible enrollment is not promoted merely because a syntactic node name
exists. Live reachability and resource reservations are not new human approval
gates. The selected route is computed from the already authenticated
principal's core access and the node's actual class.

- Managed endpoint: generic execution and supported routes. The restricted
  relay retains ordinary *unprivileged relay* execution, not managed
  administration or profiled execution. Its provider and deployment routing
  remain subject to the existing restricted ceilings in R9/R10. A provider-only
  endpoint (legacy Windows integration) routes providers only.
- A prospective route carries the trusted node endpoint and fingerprint, not
  a caller-supplied address. Immediately before invocation the transport must
  supply actually authenticated peer evidence and check that the current
  enrollment still matches. This is verification of the existing trust
  relationship, not a second node enrollment or approval. R4 must implement
  the cryptographic transport boundary; the pure types do not assert that a
  handshake occurred. No provider invocation or deployment is authorized by
  routing alone.
- Request ownership binds request ID, stable authenticated principal, node,
  enrolled host-key fingerprint and request family. Follow-up result/cancel
  or deployment status checks these against the current authenticated route.
  The existing durable identity is independent of an authorized address
  change; a changed fingerprint is a mismatch even at the same address. R3
  adds the immutable payload digest and actual request state, distinguishing
  ownership from permission to replay and preserving the original runtime.
  Return the exact persisted binding; do not reconstruct missing ownership.

This is pure authority policy and trusted adapter contract. No actual nodes,
inventory files, keys, provider lookups or transport are used by this PR.
The next adapter must use the protected existing enrollment and pin sources,
validate their age and integrity, and preserve restricted-node boundaries.

## R2d: read existing protected enrollment and pins

The Linux compatibility adapter reads the current root-published inventory
projection and private pin configuration from installation-owned paths.
These are the existing canonical enrollment artifacts, not a newly issued
approval. Both files are bounded, owner/mode checked on the opened descriptor,
and opened read-only without following final symlinks. The existing source
marker, active registration, identity verification, projection age (120 s
with 60 s clock-skew tolerance), eligibility, and address agreement with the
private pin remain required. A previously unverified or ineligible enrollment
does not become attested. The legacy explicitly disabled configuration is
respected during coexistence, not reintroduced as a Rust operation-level
flag. No new credential or capability is created. Fresh reads are performed
on resolution and pre-invocation recheck; actual fingerprint verification by
the SSH adapter is R4.

The existing single-pin and multi-node configuration shapes are supported.
Only a legacy numbered managed node, the existing restricted relay identity,
or an explicit valid Windows provider-only entry maps to its corresponding
runtime boundary. Duplicate identities and conflicting aliases invalidate the shared pin set.
Individual endpoint details (address, account, paths, fingerprint, class) are
validated only for the selected node; a malformed unrelated pin must not
block healthy routes. The selected malformed pin or identity/address
contradiction fails closed. Provider names and application deployment
allowlists are not embedded here; the migration adapters for those contracts
must preserve restricted ceilings separately.

**Deliberate change:** legacy reachability is a reported health observation,
not a second authorization. An unknown contact does not grant or revoke
identity, and the adapter allows the already authenticated transport to verify
that actual peer rather than treating a stale health observation as a veto.
The connection may still fail; no dispatch is claimed before authenticated
delivery. Existing enabled/eligibility fields are only migration evidence;
the canonical policy has one current enrollment state, no separate
operation approvals. The actual legacy pin files (known_hosts, private key,
account) are not opened by this adapter. R4 will validate the protected
transport materials and preserve legacy identity and security options.

All tests use synthetic files. No production paths or real node keys are read.
The adapter is Unix-only; the common identity/ownership types also build on
Windows.

## Trusted channel contract (integrated in #25)

The adapter must authenticate the pinned peer on the channel used for I/O,
recheck current authority and enrollment, and return that authenticated
call. The exchange checks the original owner, host key, node, family and
request ID before writing. Ledger identity only correlates stores.

Use the earlier of the caller deadline and 15 seconds from exchange entry.
The library checks the clock between phases. The adapter must interrupt
blocking operations, drain bounded stderr separately, enforce clean exit
and reap resources on abort. In-memory conformance tests cannot validate
OpenSSH, key material, OS deadlines or subprocess cleanup.

## Unix SSH material (integrated in #26)

Re-resolve the execution route and compare the principal, intent, endpoint
and class. Read the selected pin again and match endpoint and class. Take
the account and file locations from this pin. The account uses a restricted
Unix name and each absolute canonical path excludes expansion syntax.

The immediate directory must belong to root or the expected owner and deny
group and other writes. Check the opened regular files for the expected
owner, private mode, a single link, distinct device/inode pairs and lengths
from 2 through 131072 bytes. Inspect only identity metadata. Require one
literal alias in known_hosts, match the SHA-256 of the decoded SSH blob and
check the embedded algorithm prefix. Allow Ed25519, ECDSA P-256 or RSA with
SHA-2 signatures. Full key parsing and possession checks belong to OpenSSH.

The plan contains paths. It does not retain descriptors or prevent later
replacement. Protect the entire installation tree, including ancestors,
through the client's separate opens. Discard plans on configuration change.
A future adapter must authenticate the actual peer and recheck authority
on that channel before sending any request.

## Proof on the live connection (integrated in #27)

Require strict host key checking and the positive public-key login diagnostic
from the local OpenSSH process on its dedicated bounded log pipe. The parser
expects the OpenSSH 10.0p2 format, including executable, PID, address and port.
A format mismatch fails closed. Remote stdout carries the receipt. Remote
stderr is discarded.

Recheck current authority, the selected route, the identity inode and ctime,
the verified hosts bytes and the complete plan after login and before writing.
Use a dedicated account, accessible procfs and protected installation inputs.
Rotate key files atomically.

## Authority for initial submit (integrated in #28)

Use the current execution route and authenticated principal to verify the
owner, node, host key, request family and ID. Preserve the exact legacy
profile binding and use only the command read from the protected ledger.
Legacy submit continues to reject requested context and elevation.

## Receiver identity boundary (integrated in #29)

Install a dedicated nonroot account and configure the forced command to
accept only the enrolled gateway. The library checks the configured UID,
exact managed node and reserved periodic health IDs. Linux session setup,
authenticated peer identity, stream deadlines and cleanup belong to the
service providing the channel. Ignore caller-supplied connection settings.

## Durable receiver ownership (PR #30 preview)

Use the installed endpoint and stable principal namespace to bind every
request. Check the original node, host pin, principal, ID and exact profile
before result or cancellation can reach the runtime. The service selects
the namespace from the authenticated forced-command session.
