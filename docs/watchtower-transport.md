# Watchtower execution transport

The Watchtower gateway owns authentication and admission. Call the adapter
with the current authenticated principal, after the existing admission
decision. The owner configures a dedicated enrolled Rust node ID, host key and
separate SSH port. Keep the Python dispatcher as the default for existing
enrolled IDs. The Rust endpoint requires ordinary execution on a managed
node. Profile negotiation, elevation and typed execution context remain
outside this transport increment.

1. Open the authoritative gateway ledger before serving. Consult durable
   ownership before interpreting the protected installation configuration.
   Commit first ownership before returning a dispatch route. A new Python ID
   gets one dispatch decision. A prior Python ID returns only a reconciliation
   reference. Retained Rust ownership denies a new dispatch if the selector or
   enrollment is missing.
2. Authenticate the actual pinned SSH connection. The gateway revalidates
   enrollment and the current principal through its existing authority. Bind
   the request from that connection, then commit the reservation and the
   single dispatch claim through the existing writer. Release the writer
   during SSH operations.
3. Persist the correlated observation. On lost or uncertain evidence, look
   up the original request ID using its committed gateway ownership and reconcile with the original backend. Backend selection
   for followups is an ownership decision, never an availability fallback.
   Preserve Rust ownership and its enrolled route through admission closure
   and drain. If the owner or enrollment no longer matches, fail closed.
4. Return the projected durable receipt. Carry its recorded state and any
   observed exit code independently. This adapter exposes receipts only.
   Output delivery requires its own expiry and cursor integration.

This library supplies the client channel and ledger transitions. Wiring the
public Watchtower entry point, opening a pilot listener through Watchtower,
and changing any production configuration are separate changes.


## Remote lab and later field pilot

The hosted Linux lab uses two network namespaces joined by a veth pair. Their
private addresses are on the pair, with no default routes. A disposable
OpenSSH client authenticates the pinned server on the far endpoint. The test
rejects a foreign key, loses a dispatch observation, reopens the gateway ledger,
removes the Rust selector, then restores the route to reconcile the original
ID. It also runs the broker deadline through the same network.

A field run requires an independently reviewed coordinator and a separate
activation decision. Inventory the existing Python routes and confirm that
historic Python IDs are represented in the authoritative ownership source
before enabling dual dispatch. A legacy ledger with unclassified ownership
requires an explicit cutover decision and remains ineligible for automatic
adoption.

For 004, agree the exact private endpoint, approved Watchtower source and
separate enrolled host key. Limit access to that source, install the dedicated
gateway identity without changing Python credentials, and preview the official
004 listener change. Admit one synthetic request and verify its transport,
terminal receipt, timeout and cancellation alongside a healthy Python route.
If the listener or peer cannot be verified, close Rust admission and keep the
ownership ledger and pins available for reconciliation. Reverse only the
dedicated listener and its access rule after draining the pilot. Retain stable
IDs and receipts for uncertain dispatches.
