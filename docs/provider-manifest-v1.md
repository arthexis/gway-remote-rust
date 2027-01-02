# Provider manifest v1 and offline validation

R9a establishes the complete provider declaration and validates it without
starting a provider, performing discovery, opening a ledger or registering
anything. Owners will explicitly register the full declaration at install
time. The catalog and its verified projections remain one SQL authority in
R9b. Schema numbers and applicable deployed migration paths are owned by
[#66](https://github.com/arthexis/gway-remote-rust/issues/66).

```sh
gway-remote provider validate ./provider.json
gway-remote provider validate --manifest ./provider.json --json --no-mutate
gway-remote provider validate - -j < provider.json
```

The manifest may come from a regular file or stdin. Default output is
readable. JSON success is one object on stdout with the source identifier,
manifest digest, tool counts, artifact verification and `changed: false`.
A refusal is nonzero, leaves stdout empty and reports a static diagnostic
on stderr. JSON refusal has only status and code. Neither mode prints paths,
arguments, descriptions, schema data, credentials or raw parser errors.
The CLI has no gateway or network dependency. Pipeline context binding and
global CLI timing are outside this standalone validation increment.

## Complete declaration

The [structural schema](../contracts/provider-manifest-v1.schema.json)
covers the envelope. The Rust validator also checks duplicate keys before
typed decoding, 512 KiB input, 32 JSON container levels, 64 tools, object and
array depth and size through the envelope bounds, and 16 KiB per compact
input/output schema. The transport is stdio with an absolute normalized
stable entrypoint, a lowercase SHA-256 digest and up to 32 literal argv
strings of at most 4096 bytes each. The first argument is the entrypoint
itself. Relative paths, traversal, Windows UNC/device paths, historical
release directories and the rollback-only `previous` alias are refused.
Shell-looking characters in argv remain data. Owners must keep secrets out
of the manifest and use their existing protected installation custody.

Names follow the existing lowercase ASCII source and local-tool shapes
(2–40 and 1–64 bytes). Source IDs reserve embedded `__` and trailing underscores to keep the
first federation separator unambiguous. Tools retain their legacy spelling. Tools are unique and locally named. The provider-level public
name is `source__tool`. Node-specific aliases and the compatibility mapping
are configured authority data in R9c. No hardcoded node labels are used.
Revision is optional, exact lowercase Git SHA, and retained only as audit
metadata.

The supported JSON Schema subset is typed object, array, string, integer,
number, boolean and null; named properties and required keys, boolean
additionalProperties, homogeneous array items, string and item count
bounds, bounded scalar enum and bounded title or description. Both MCP
schema roots are objects. The output schema is optional. Unknown and
type-incompatible keywords fail validation. All references fail, including
local references. Numeric bounds, uniqueItems, default annotations, the reviewed ASCII
repository/digest and fixed key/cursor patterns and the UUID format are supported. The
opaque ASCII cursor requires an explicit 1–768 character bound. Defaults are
never inserted. Other regexes, formats, definitions and combinators remain
outside this subset. Integer bounds are retained exactly as signed 64-bit
declarations, including GitHub ID ceilings; the existing interoperable
invocation limit of 2^53−1 is unchanged. Number bounds stay within that
interoperable range. This phase compiles declarations. Checking invocation
values and result structured content against a bound declaration is R9d.

Tools require `execute` unless `readOnlyHint` is explicitly true and
`destructiveHint` is absent or false. A contradictory pair requires
execute. Tool annotations and schema records must be named JSON objects.
Positional sequences, non-boolean hints and unknown fields are rejected.
Every transport and schema `type` uses an exact JSON string tag.
Externally tagged enum objects and other representations are refused. These classifications
are never grants and do not change existing restricted-node ceilings.

## Artifact and diagnostic boundaries

The Linux CLI verifies the explicitly named entrypoint against its digest.
It checks root-owned, non-group/world-writable ancestors and alias links,
a regular executable without set-ID bits, a 512 MiB read limit, and
unchanged path-chain and file evidence across hashing. Only managed
`current` directory links or a final executable alias are followed.
There is no search path, directory scan, provider invocation, or
`tools/list` fallback. Ownership and evidence are an offline check.
R9b must revalidate under the installer and single-writer authority, and
R9d must execute the exact immutable artifact binding without an alias
switch race. Windows drive syntax is validated offline. The CLI refuses
to certify a Windows artifact until the platform ACL/custody contract
is implemented.

Canonical private content is compact JSON with recursively sorted object
keys and tool declarations ordered by local name. Other arrays retain order.
The SHA-256 covers those bytes. This is the exact v1 representation, not a
general JSON canonicalization standard or proof of semantic equivalence.
The manifest never contains tracing metadata. The CLI can validate optional
W3C traceparent v00 separately (`--traceparent`). Trace and parent IDs must
be nonzero and canonical lowercase hex. Malformed context gets a static
code. Neither user-supplied context nor annotations authenticate anything.
This increment emits no spans, contacts no exporter and adds no backend
dependency. Registration and later invocation can use bounded, redacted
diagnostic origin, request correlation and provider revision under
[#69](https://github.com/arthexis/gway-remote-rust/issues/69).

### Bounded string maps

A homogeneous object with exactly `additionalProperties: {"type":"string"}`
and no named properties or required keys is recognized for the existing
workflow-input shape. It is not unconstrained additional properties: at
most ten entries, ASCII input names (letter/underscore followed by letters,
digits, underscore or hyphen, up to 64 bytes) and string values up to 200
characters. Other schema-valued maps remain refused. This constraint does not
authorize dispatch, select repositories, change review policy or suppress
provider-side authorization, ref and application-specific input checks.
