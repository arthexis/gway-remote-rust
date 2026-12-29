"""Drive the real Python 7 authority on a disposable synthetic database."""
from datetime import datetime, timedelta, timezone
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, patch
import sqlite3
import sys

from gway_remote import periodic_execution_health as periodic
from gway_remote.mcp_health_probe_contract import NODE, nonce_command
from gway_remote.mcp_health_probe_execution import ProbeExecution
from gway_remote.periodic_health_contract import RETENTION, request_id
from gway_remote.watchtower_exec_transport import RequestLedger, TransitionOwnershipMismatch

path, action = Path(sys.argv[1]), sys.argv[2]
timer_node, other = "gway-880007", "gway-880008"
ledger = RequestLedger(path, timer_nodes=(timer_node, other, NODE))
fence, pin = "fa" * 16, "aa" * 32
slot = RETENTION + 1
next_slot = slot + RETENTION + 1
principal, rid = "13" * 12, "12" * 16
probe_args = {"node": NODE, "request_id": rid, "command": nonce_command(rid), "wait_seconds": 0}


def ordinary(candidate):
    return ledger.reserve(
        request_id=candidate, node=other, command="echo V7_SYNTHETIC_PAYLOAD",
        principal="01" * 12, host_key_sha256=pin,
        expires_at=(datetime.now(timezone.utc) + timedelta(minutes=15)).isoformat(),
    )


def probe():
    transport = Mock()
    execution = SimpleNamespace(ledger=ledger, relay=SimpleNamespace(transport=transport))
    adapter = ProbeExecution(execution)
    adapter._check = Mock(return_value=pin)
    return adapter, transport


if action in {"prepare", "prepare_alternate"}:
    # Only the old timer clock survived. Its history below slot 1 is unknown.
    with sqlite3.connect(path) as old:
        old.execute("CREATE TABLE periodic_health_clock (singleton INTEGER PRIMARY KEY CHECK(singleton=1), slot INTEGER NOT NULL)")
        old.execute("INSERT INTO periodic_health_clock VALUES(1,?)", (slot,))
    path.chmod(0o600)
    future = request_id(timer_node, next_slot + 1)
    try:
        ordinary(future)
    except PermissionError:
        pass
    else:
        raise AssertionError("ordinary admission consumed another node's future timer ID")
    historical = ("01" if action == "prepare" else "02") * 16
    assert ordinary(historical)["state"] == "reserved"
    assert ledger.claim_dispatch(historical)
    ledger.mark_dispatched(historical, confirmed=False)
    assert periodic.claim(ledger, timer_node, slot, pin)
    assert periodic.claim(ledger, timer_node, next_slot, pin)
    adapter, transport = probe()
    transport.invoke.return_value = {"node": NODE, "request_id": rid, "status": "accepted"}
    assert adapter.start(principal, probe_args)["status"] == "dispatched"
    ledger.freeze_for_gateway_cutover(fence)
elif action == "scale":
    # One full node-year. Batch the generation so WAL use can be sampled
    # without conflating it with unbounded fixture transaction growth.
    count, batch_size = 105120, 4096
    with ledger.connection() as db:
        db.execute("PRAGMA journal_mode=WAL")
        db.execute("PRAGMA wal_autocheckpoint=0")
        wal = path.with_name(path.name + "-wal")
        peak_wal = 0
        for start in range(0, count, batch_size):
            end = min(start + batch_size, count)
            db.execute("BEGIN IMMEDIATE")
            db.executemany(
                "INSERT INTO periodic_health_receipts VALUES (?,?,?,?,'succeeded','synthetic')",
                ((timer_node, i, request_id(timer_node, i), pin) for i in range(start, end)),
            )
            db.execute("INSERT OR REPLACE INTO periodic_health_clock VALUES(1,?)", (end - 1,))
            db.execute("DELETE FROM periodic_health_receipts WHERE slot<?", (end - 1 - RETENTION,))
            db.commit()
            peak_wal = max(peak_wal, wal.stat().st_size)
            db.execute("PRAGMA wal_checkpoint(TRUNCATE)")
        assert db.execute("SELECT count(*) FROM gateway_request_id_ownership").fetchone()[0] == count
        pages = dict(db.execute("SELECT name,sum(pgsize) FROM dbstat GROUP BY name"))
        db.execute("PRAGMA journal_mode=DELETE")
        main = path.stat().st_size
        assert 0 < peak_wal < 16 * 1024 * 1024
        assert main < 32 * 1024 * 1024
        print(f"cutover_source rows={count} main_bytes={main} peak_wal_bytes={peak_wal} pages={pages}")
    ledger.freeze_for_gateway_cutover(fence)
elif action == "reconcile":
    try:
        ledger.thaw_admission(fence)
    except TransitionOwnershipMismatch:
        pass
    else:
        raise AssertionError("legacy transition released cutover hold")
    adapter, transport = probe()
    terminal = {"node": NODE, "request_id": rid, "schema": 1, "status": "succeeded", "nonce_match": True}
    transport.invoke.return_value = terminal
    assert adapter.result(principal, {"request_id": rid}) == terminal
    transport.invoke.assert_called_once_with({"operation": "health_probe_result", "node": NODE, "request_id": rid})
    assert adapter.start(principal, probe_args) == terminal
    assert transport.invoke.call_count == 1
    with patch.object(periodic, "_invoke", return_value="succeeded") as result:
        execution = SimpleNamespace(ledger=ledger)
        assert periodic._result(execution, timer_node, pin, next_slot) == "succeeded"
        result.assert_called_once_with(execution, timer_node, pin, next_slot, "periodic_health_result")
    assert ledger.get("01" * 16)["state"] == "uncertain"
else:
    raise AssertionError(f"unknown fixture action {action}")
