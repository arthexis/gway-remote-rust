# R9c local publication and gateway projection

The Rust publisher exports one version 1 JSON snapshot from a single verified
read-only ledger transaction. Its installation identifier is the ledger ID.
The epoch is the sum of the latest per-source generations, including
withdrawals. Each source carries its generation and either public tool
declarations or a tombstone. Tools and sources have a stable order.
No executable path, argv, artifact evidence, private digest or command
payload is exported. The publisher uses the registered catalog and performs
no discovery or provider invocation.

`remote_transport::publish_catalog` writes one complete catalog to a writer.
`remote_transport::receive_catalog` consumes a dedicated EOF-delimited
message from a deadline-bounded reader. An embedding must bind that reader
to the same fresh ProviderRead decision and authenticated endpoint passed
to the receiver. It obtains the installation pin independently from
protected enrollment data. A stream, timeout or validation failure has
no projection effect. Send the current full snapshot on change or reconnect.
The receiver applies incremental transactions only for a newer, valid
generation. It treats an identical retransmission as acknowledgment and
rejects stale epochs, equivocation, removed tombstones and regressed source
generations. Skipping unobserved node updates is allowed. The receiver
retains the snapshots it actually accepted.

The separate SQLite projection is a gateway cache under a protected
stationary directory. Its append-only rows are bound to the authenticated
node and host key and expected installation. The cache accepts at most
2 MiB per message, 32 sources, 64 tools per source, 128 accepted snapshots
per node and 512 total, with a 64 MiB logical SQLite ceiling. Capacity
refusal preserves the previous state. Normal open refuses hot sidecars.
Cache loss or restoration to an old copy requires independent reconciliation
before accepting updates. Enrollment or installation changes require a
reviewed rebind procedure. The cache has no automated history eviction,
reset or rebind path.

A W3C traceparent can accompany delivery outside the canonical snapshot.
It is validated separately, never stored in history and never authorizes
a route. Diagnostics are fixed codes. No OTLP exporter is installed here.

The Rust test uses a synthetic enrollment, fresh disposable ledgers and
the public publisher and receiver functions. The Watchtower adapter still
needs the official authenticated transport framing and deadline, protected
pin source, lease and freshness handling, and public name mapping using
authoritative registry data. A cached declaration confers no permission
to invoke tools. No Python changes, service rollout, SSH command wiring or
R9d invocation are part of this increment.
