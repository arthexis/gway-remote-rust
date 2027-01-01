# Distributed tracing and diagnostic retention (proposal)

Tracking: [#69](https://github.com/arthexis/gway-remote-rust/issues/69).
Status: architecture proposal; not implemented, no fleet intervention.

## Separation of responsibilities

The durable ledger proves lifecycle and execution evidence under the existing
authority contract; traces are diagnostic observations, not authorization,
execution receipts or a substitute for reconciliation. Telemetry can fail,
expire or restart without changing a request or its result.

```mermaid
flowchart LR
    Chat --> WT[Watchtower ingress/router]
    WT --> Node[Remote node]
    Node --> Provider[MCP provider]
    Provider --> API[Downstream API]
    WT -. OTLP .-> T[Central trace receiver]
    Node -. OTLP .-> T
    Provider -. OTLP .-> T
    T --> S[Bounded diagnostic store]
    S --> Q[Authenticated query / UI]
    WT --> L[Durable ledger]
    Node --> NL[Local durable ledger]
```

The collector may run on a separate server. ABB is the initial hosting
candidate, not a required node or hardcoded identity. Keep the OCPP collector
unchanged and separate from the telemetry service. Verify routing, TLS,
authentication, capacity and firewall policy on each permitted sender. No new
public ingest port or cross-node forwarding by assumption. An unreachable
receiver must not impede real work.

## Trace contract

- Start a trace at the first instrumented ingress; extract valid W3C
  `traceparent` / `tracestate` where supported. Carry the same trace ID and
  parent span in explicitly negotiated transport metadata over HTTP,
  authenticated SSH/node adapters, MCP and stdio; never put them in tool
  arguments. Do not change old wire contracts or retry uncertain mutations.
- Each observed hop creates spans for ingress, routing, transport, provider
  invocation and observed downstream calls. Use service/operation, opaque
  request correlation, span/parent IDs, timestamps/duration, status, and
  bounded typed error origin. Distinguish rejection, timeout, transport
  uncertainty and downstream HTTP status. Capture an external request ID
  only when safe; do not pretend to instrument external systems internally.
- Missing or legacy hops yield incomplete observations; a trace or incoming
  identifier does not prove authority. Never export command payloads,
  credentials, tokens, authorization headers, raw errors/stderr/stdout or
  private tool arguments. Use a fixed allowlist, bounded size and cardinality;
  scrub at source and receiver. Correlate request ID across stores logically,
  never as a cross-database foreign key.
- Use batched asynchronous export with bounded memory and time; surface
  drops and gaps. No per-success node disk writes. Tail sampling can retain
  failed traces preferentially and sample successes, within explicit memory
  and waiting-time bounds; late or dropped spans are marked incomplete.
  Head sampling alone cannot guarantee failed-trace retention.

## Error sampling acceptance

Jaeger 2.23 supports its native tail-sampling processor; begin with that
pipeline before adding a separate Collector solely for sampling. Keep the
standard HTTP span status semantics: server-side 4xx may leave span status
unset and a JSON-RPC/MCP domain failure may be transported with HTTP 200.
Use bounded typed operation outcome attributes when selecting failed traces.
Include synthetic gateway-only 403, upstream 403 / MCP error with HTTP 200
and a failure from late reconciliation beyond the decision window. The
late activity may use a new trace linked to the earlier trace and correlated
by request ID; missing/evicted original trace must not alter the ledger.
Validate drops and incomplete traces under the configured bounds. Do not
require one in-flight trace for the lifetime of a long job.

The independent MCP-only Jaeger setup should explicitly disable the embedded
assistant integration (`agent_url: ""`) to avoid an additional dependency.

Sources: [Jaeger tail sampling](https://www.jaegertracing.io/docs/2.23/architecture/sampling/#tail-based-sampling),
[HTTP span status](https://opentelemetry.io/docs/specs/semconv/http/http-spans/#status),
[Jaeger MCP](https://www.jaegertracing.io/docs/2.23/ai/mcp-server/).

## Backend and lifetime

Evaluate Jaeger v2 all-in-one with embedded Badger as the preferred initial
candidate vs a separate SQLite diagnostic store. Jaeger already accepts OTLP
directly and offers query APIs, UI and MCP. It is an independent executable,
not a required Rust or Python library. A separate OpenTelemetry Collector is
optional if stronger processing/sampling is needed; confirm the pinned
distribution supports the required processor configuration before selecting.
Badger supports one instance and modest volumes. Pure in-memory storage is
for lab checks and transient buffering, not reliable retention across restart.
Retained errors should expire on a defined short TTL; bound disk use and
measure compaction. Purging or losing telemetry never erases ledger evidence.
Do not add a second durable operational ledger merely for observations.

Use native checksum-verified Linux amd64 and arm64 Jaeger release binaries
(no Go compiler or Docker expected). Confirm actual linkage and kernel/OS
compatibility on isolated Ubuntu 24.04 amd64 and Bookworm arm64. Python SDK
currently supports 3.10+; verify the actual interpreter/SDK lock in each
provider. Rust builds the OTel SDK with the existing application. Pin versions
and verify the full chain, including a legacy hop.

## Deployment and security

Use configurable, stable endpoint aliases and resource policies; no
hardcoded ABB or other node-specific branches (#68). OTLP HTTP traces use
`/v1/traces` (usual port 4318); gRPC uses its service (usual port 4317).
Bind to protected connectivity and use TLS/authentication; constrain ingest
to enrolled senders, apply separate query authorization and expose only
sanitized diagnostics. Deploy ingestion independently of the control plane.
Do not install anything on ABB or Watchtower before isolated benchmark,
reviewed migration/rollback per #66 and explicit operational approval.

## Declarative telemetry enrollment (proposal)

Jaeger normally derives service names from incoming spans; a service
name is not a credential or an admission allowlist. Treat telemetry
ingest as a protected, independent service. The deployment configuration
declares the installation/enrollment ID, registered provider ID, allowed
service namespace, destination, and approved telemetry policy. Derive
these from protected node/provider records (#67/#68), not a name-specific
playbook or arbitrary caller labels.

Ansible owns the initial exporter setup and subsequent idempotent
updates: provision references to the trust roots and narrowly scoped
sender credentials through the approved enrollment path, configure OTLP
and bounded export policy, verify authenticated connectivity, and remove
or revoke the registration on decommission. A provider deployment can
declare its instrumentation and register alongside its catalog; do not
place tokens or private keys in manifests or logs. Rotate/revoke sender
identity independently of query credentials and honor the existing node
authority; this does not add per-tool grants.

Proposed baseline is a protected OTLP receiver using mTLS plus an explicit
authorized sender/namespace inventory. The central configuration is generated
from enrollment data, not manually edited per provider. Evaluate whether
Jaeger's native receiver can enforce the required identity binding; if not,
apply the check at an authenticated ingress/collector in front of Jaeger.
Do not mistake a trusted CA, an IP allowlist, or a client-declared
`service.name` for provider authorization. Reject unenrolled/revoked
senders, or mismatched namespace, before accepting telemetry. In an agent
aggregation design, the node can authenticate export on behalf of providers
only if local provenance is verified; otherwise record node-level origin
rather than claim individual provider identity.

Keep ingestion distinct from independent read-only MCP query. Use stable
endpoint aliases, configurable approved network routes, strict allowlisted
attributes, and no public unauthenticated listener. A telemetry enrollment
failure disables/degrades observability without granting additional
execution permissions or breaking the control plane. Validate new,
replayed, spoofed and revoked sender identities and an idempotent deployment
in isolation. No production certificate issuance, route or firewall change
is authorized by this design.

## Independent diagnostic access

Prefer Jaeger's native query MCP as a separate, authenticated read-only
connection, rather than making the only route to observability itself
a federated Remote provider. Its Streamable HTTP query endpoint is
`/api/ai/mcp/` (on the configured query listener). A separate operator
connection may query existing traces even if Watchtower or the normal
Remote route is down, provided the independent network path and Jaeger
remain available. It cannot recover spans never delivered.

Keep query and ingestion permissions separate; bind the query service
behind an authenticated TLS reverse proxy that is independently reachable
and does not rely on Watchtower for authorization or routing. Configure
the credentials supported by the client or a compatible identity-aware
proxy; never assume native OAuth challenge support. Protect UI, MCP, HTTP
and gRPC query interfaces, preserve host-header protections, and apply
consistent access policy to the same trace data. No embedded assistant
required. A federated alias may be optional convenience, never the
only diagnostic route. Validate access with Remote unavailable as part
of the isolated acceptance test, and confirm only sanitized observations
are exposed. No new public endpoint is authorized by this proposal.

See [Jaeger MCP](https://www.jaegertracing.io/docs/2.23/ai/mcp-server/) and
[query security](https://www.jaegertracing.io/docs/2.23/deployment/security/).

## Acceptance

1. Synthetic multi-hop trace with downstream 403: identify exact observed
   failure origin without conflating it with gateway authorization.
2. Verify compatible old transport, missing context and unresponsive
   telemetry system: request and receipt stay identical; no replay.
3. Demonstrate no sensitive fields, bounded queues/retention/cardinality
   and explicit incomplete traces or dropped samples.
4. Compare idle/load CPU, RSS, storage growth, expiry/compaction, restart
   and query latency on both target architectures. Validate protected routes
   separately before choosing a host/backend; measure OCPP impact if ABB
   is eventually approved. No production deployment in this design phase.

## References

- [OpenTelemetry trace model](https://opentelemetry.io/docs/specs/otel/trace/data-model/)
- [W3C Trace Context](https://www.w3.org/TR/trace-context/)
- [OTLP exporter configuration](https://opentelemetry.io/docs/specs/otel/protocol/exporter/)
- [Sampling](https://opentelemetry.io/docs/concepts/sampling/)
- [Jaeger deployment](https://www.jaegertracing.io/docs/2.23/deployment/)
- [Jaeger APIs](https://www.jaegertracing.io/docs/2.23/architecture/apis/)
- [Jaeger security](https://www.jaegertracing.io/docs/2.23/deployment/security/)
- [Release binaries](https://github.com/jaegertracing/jaeger/releases/)
- [Python SDK support](https://opentelemetry.io/docs/languages/python/)
