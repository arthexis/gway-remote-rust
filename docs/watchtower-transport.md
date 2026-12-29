# Watchtower execution transport

The Watchtower gateway owns authentication and admission. Call the adapter
with the current authenticated principal, after the existing admission
decision. The owner configures a dedicated enrolled Rust node ID, host key and
separate SSH port. Keep the Python dispatcher as the default for existing
enrolled IDs. The Rust endpoint requires ordinary execution on a managed
node. Profile negotiation, elevation and typed execution context remain
outside this transport increment.

1. Resolve the backend using the protected installation configuration. The
   caller supplies the existing execution arguments. The Rust decision also
   checks the encoded request limit before it admits a reservation.
2. Authenticate the actual pinned SSH connection. The gateway revalidates
   enrollment and the current principal through its existing authority. Bind
   the request from that connection, then commit the reservation and the
   single dispatch claim through the existing writer. Release the writer
   during SSH operations.
3. Persist the correlated observation. On lost or uncertain evidence, look
   up the original request ID using the gateway's existing ownership
   information and reconcile with the original backend. Backend selection
   for followups is an ownership decision, never an availability fallback.
   Preserve Rust ownership and its enrolled route through admission closure
   and drain. If the owner or enrollment no longer matches, fail closed.
4. Return the projected durable receipt. Carry its recorded state and any
   observed exit code independently. This adapter exposes receipts only.
   Output delivery requires its own expiry and cursor integration.

This library supplies the client channel and ledger transitions. Wiring the
public Watchtower entry point, opening a pilot listener through Watchtower,
and changing any production configuration are separate changes.
