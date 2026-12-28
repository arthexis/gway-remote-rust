# Contract vocabulary

| Term | Meaning |
|---|---|
| Principal | A stable canonical operator/service identity. A bearer or session credential is not a new principal. |
| Enrollment | Initial registration, verified peer identity and capabilities of a node. Preserve them on migration. |
| Authority | Current, centrally established right of a principal to use an enrolled node. Automatic revalidation is not another human approval. |
| Scope | Read or execute class on the authenticated request; provider policy and OS permissions still apply. |
| Capability | Verified feature/support of a node or provider. Availability, health and permission are separate. |
| Admission | Decision based on authority, supported contract, destination and actual available resources. It is not a completion receipt. |
| Preview | Non-mutating information, not permission, token for dispatch or reservation. |
| Request ID | Canonical 128-bit logical request identity. Bound to principal, node, operation and immutable arguments; not a Git ID or JSON-RPC ID. |
| Receipt | Durable evidence for a request and its stage/outcome. Accepted is not succeeded. |
| Reconcile | Resolve or preserve uncertainty for the same request ID without re-executing it. |
| Provider | Independently installed MCP executable, discovered from its owner-controlled manifest. |
| Deployment | Owner-declared application revision and runner; not a general shell invocation. |
| Resource lock | Local lock for real conflicting operations, not a lease on a node because a chat or read-only check exists. |
| Legacy wire | JSON-over-stdin request and correlated response, including runtime profile version 2/3. Distinct from public MCP and future wire negotiation. |
| Cutover | Switching one active writer/receiver to a verified new implementation; rollback is evidence-based, not replay. |
| Shadow | Non-mutating comparison of observed/synthetic data with the reference. Never dispatch a second live mutation. |

Keep this vocabulary consistent across CLI, MCP, logs, tests and errors.
