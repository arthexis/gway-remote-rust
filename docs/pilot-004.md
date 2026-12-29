# Remote Rust pilot on 004

The pilot exercises synthetic requests alongside Remote Python. Its scope is the enrolled test node 004, confirmed by the coordinator before any host action. Keep the Python listener, configuration, ledger and routing active. Use a separate Rust endpoint, unit, private ledger and protected cgroup v2 subtree. Never share request IDs across the two endpoints or route production requests to the Rust endpoint.

## Activation prerequisites

- Pin the reviewed and merged commit, target architecture, release artifact and its SHA-256. Verify the artifact through the official installation route for 004. The current workspace builds libraries. It does not yet provide an installable broker, service unit or privilege-separated local handoff. Until those exist and the official route is verified, there is no artifact to deploy on 004.
- Revalidate that 004 is reachable and that the enrolled host key matches the expected identity. Stop if the identity, official route or host readiness cannot be verified.
- The unprivileged SSH forced command and the broker have distinct roles. The former needs an authenticated local handoff to the broker. The broker owns a stable protected cgroup v2 subtree with working `cgroup.kill` and uses a dedicated non-root workload account that cannot migrate tasks. Keep the broker's ledger and handoff inaccessible to workloads. Verify the approved host installation before enabling either component.
- Record a read-only baseline of Python and other services, active routes and existing receipts. Confirm available capacity, a backup for the isolated Rust ledger, and a rollback rehearsal on a disposable Linux VM.

## Pilot and rollback

1. Install the pinned Rust artifact through the verified route and start only the separate Rust pilot endpoint. Keep production routes unchanged.
2. Submit isolated synthetic commands from an enrolled test client. Check duplicate submit correlation, exit code with empty output, a deadline, cancellation with descendants, and restart recovery without replay. Verify Python availability and the unrelated service baseline after each restart.
3. On a failed check or at the end of the pilot, disable Rust test admission. Stop the pilot unit and drain only its verified request cgroups. Leave unresolved requests in the Rust ledger with their original evidence. Preserve its receipts and backup for reconciliation. Never send the same requests to Python during rollback.
4. Remove or disable the dedicated Rust endpoint through the same installation route. Verify the original Python service and routes against the baseline. Retain the pilot evidence and artifact identity before closing the pilot.
