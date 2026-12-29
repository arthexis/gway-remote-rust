"""Use the pinned Python request authority on a private synthetic ledger."""

from datetime import datetime, timedelta, timezone
from functools import partial
from pathlib import Path
import sqlite3
import sys

from gway_remote.watchtower_exec_transport import RequestLedger

path, action = Path(sys.argv[1]), sys.argv[2]
ledger = RequestLedger(path)
fence = "fa" * 16


def reserve(number):
    ledger.reserve(
        request_id=f"{number:02x}" * 16,
        node=f"gway-{880000 + number}",
        command="echo CUTOVER_SYNTHETIC_COMMAND",
        principal=f"{number:02x}" * 12,
        host_key_sha256="aa" * 32,
        expires_at=(datetime.now(timezone.utc) + timedelta(minutes=15)).isoformat(),
    )


if action == "prepare":
    for number in range(1, 5):
        reserve(number)
    assert ledger.claim_dispatch("02" * 16)
    ledger.mark_dispatched("02" * 16, confirmed=False)
    assert ledger.claim_dispatch("03" * 16)
    assert ledger.claim_dispatch("04" * 16)
    ledger.record_result_state("04" * 16, "failed")
    required = ("reserved", "uncertain", "dispatching", "failed")
    assert tuple(ledger.get(f"{n:02x}" * 16)["state"] for n in range(1, 5)) == required
elif action == "freeze":
    ledger.freeze_admission(fence)
elif action == "reserve":
    reserve(5)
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
