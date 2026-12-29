"""Use the pinned Python request authority on a private synthetic ledger."""

from datetime import datetime, timedelta, timezone
from functools import partial
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, patch
import sqlite3
import sys

from gway_remote.watchtower_exec_transport import RequestLedger
from gway_remote.mcp_health_probe_execution import ProbeExecution
from gway_remote.mcp_health_probe_contract import NODE, nonce_command
from gway_remote import periodic_execution_health as periodic

path, action = Path(sys.argv[1]), sys.argv[2]
ledger = RequestLedger(path)
fence = "fa" * 16
pin = "aa" * 32
timer_node, timer_slot = "gway-880007", 42
probe_id, probe_principal = "12" * 16, "13" * 12
probe_args = {"node": NODE, "request_id": probe_id, "command": nonce_command(probe_id), "wait_seconds": 0}


def probes():
    transport = Mock()
    execution = SimpleNamespace(ledger=ledger, relay=SimpleNamespace(transport=transport))
    probe = ProbeExecution(execution)
    probe._check = Mock(return_value=pin)
    return probe, transport


def lab_fences():
    # The pinned baseline supplies the ordinary and periodic insert fences.
    # These guards represent the still-unwired admission/retention contract.
    with ledger.connection() as db:
        db.execute("BEGIN IMMEDIATE")
        for name, operation, table in (
            ("health_probe_admission_closed", "INSERT", "health_probe_requests"),
            ("periodic_history_retention_closed", "DELETE", "periodic_health_receipts"),
        ):
            db.execute(f"""CREATE TRIGGER {name} BEFORE {operation} ON {table}
                WHEN EXISTS (SELECT 1 FROM request_admission_gate)
                BEGIN SELECT RAISE(ABORT, 'gateway health admission closed'); END""")
    with ledger.connection():
        pass


def reserve(number):
    ledger.reserve(
        request_id=f"{number:02x}" * 16,
        node=f"gway-{880000 + number}",
        command="echo CUTOVER_SYNTHETIC_COMMAND",
        principal=f"{number:02x}" * 12,
        host_key_sha256="aa" * 32,
        expires_at=(datetime.now(timezone.utc) + timedelta(minutes=15)).isoformat(),
    )


if action in {"prepare", "baseline", "collision", "tampered"}:
    for number in range(1, 5):
        reserve(number)
    assert ledger.claim_dispatch("02" * 16)
    ledger.mark_dispatched("02" * 16, confirmed=False)
    assert ledger.claim_dispatch("03" * 16)
    assert ledger.claim_dispatch("04" * 16)
    ledger.record_result_state("04" * 16, "failed")
    required = ("reserved", "uncertain", "dispatching", "failed")
    assert tuple(ledger.get(f"{n:02x}" * 16)["state"] for n in range(1, 5)) == required
    assert periodic.claim(ledger, timer_node, timer_slot, pin)
    probe, transport = probes()
    transport.invoke.return_value = {"node": NODE, "request_id": probe_id, "status": "accepted"}
    assert probe.start(probe_principal, probe_args)["status"] == "dispatched"
    transport.invoke.assert_called_once_with(
        {"operation": "health_probe_submit", "node": NODE, "request_id": probe_id}
    )
    if action == "collision":
        with ledger.connection() as db:
            db.execute("UPDATE health_probe_requests SET request_id=? WHERE request_id=?",
                       ("01" * 16, probe_id))
    if action != "baseline":
        lab_fences()
    if action == "tampered":
        with ledger.connection() as db:
            db.execute("BEGIN IMMEDIATE")
            db.execute("DROP TRIGGER periodic_admission_closed")
            db.execute("""CREATE TRIGGER periodic_admission_closed
                BEFORE INSERT ON periodic_health_receipts WHEN 0
                BEGIN SELECT RAISE(ABORT, 'periodic admission closed'); END""")
elif action == "freeze":
    ledger.freeze_admission(fence)
elif action == "reserve":
    reserve(5)
elif action in {"health_fenced", "health_locked"}:
    ledger.connection = partial(ledger.connection, timeout=0)
    fresh = "14" * 16
    args = probe_args | {"request_id": fresh, "command": nonce_command(fresh)}
    probe, transport = probes()
    for operation, expected in (
        (lambda: probe.start("15" * 12, args), "gateway health admission closed"),
        (lambda: periodic.claim(ledger, timer_node, timer_slot + 1, pin), "periodic admission closed"),
    ):
        try:
            operation()
        except sqlite3.OperationalError as error:
            assert action == "health_locked" and error.sqlite_errorcode == sqlite3.SQLITE_BUSY
        except sqlite3.IntegrityError as error:
            assert action == "health_fenced" and str(error) == expected
        else:
            raise AssertionError("concurrent health claim admitted")
    transport.invoke.assert_not_called()
elif action == "reconcile_health":
    probe, transport = probes()
    terminal = {"node": NODE, "request_id": probe_id, "schema": 1, "status": "succeeded", "nonce_match": True}
    transport.invoke.return_value = terminal
    assert probe.result(probe_principal, {"request_id": probe_id}) == terminal
    transport.invoke.assert_called_once_with(
        {"operation": "health_probe_result", "node": NODE, "request_id": probe_id}
    )
    assert probe.start(probe_principal, probe_args) == terminal
    assert transport.invoke.call_count == 1
    with patch.object(periodic, "_invoke", return_value="succeeded") as receipt:
        execution = SimpleNamespace(ledger=ledger)
        assert periodic._result(execution, timer_node, pin, timer_slot) == "succeeded"
        receipt.assert_called_once_with(execution, timer_node, pin, timer_slot, "periodic_health_result")
    with ledger.connection() as db:
        assert db.execute("SELECT state FROM periodic_health_receipts").fetchone()[0] == "succeeded"
        assert db.execute("SELECT count(*) FROM request_admission_gate").fetchone()[0] == 1
        try:
            db.execute("DELETE FROM periodic_health_receipts")
        except sqlite3.IntegrityError as error:
            assert str(error) == "gateway health admission closed"
        else:
            raise AssertionError("periodic IDs could be pruned while fenced")
elif action in {"locked", "fenced", "claim_fenced"}:
    ledger.connection = partial(ledger.connection, timeout=0)
    try:
        if action == "claim_fenced":
            ledger.claim_dispatch("01" * 16)
        else:
            reserve(5)
    except sqlite3.OperationalError as error:
        assert action == "locked" and error.sqlite_errorcode == sqlite3.SQLITE_BUSY
    except sqlite3.IntegrityError as error:
        errors = {"fenced": "gateway admission closed", "claim_fenced": "gateway dispatch closed"}
        assert str(error) == errors[action]
    else:
        raise AssertionError("concurrent Python assignment or dispatch was admitted")
else:
    raise AssertionError("unknown fixture action")
