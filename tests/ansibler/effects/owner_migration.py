"""Fixed laboratory wrapper around the owning Rust transition."""

import json
import re
import subprocess
from pathlib import Path

ROOT = Path("/lab")
LEDGER = ROOT / "owner/legacy/ledger.sqlite"
BACKUP = ROOT / "owner/snapshot/ledger.sqlite"


def apply(ledger_id, backup_sha256):
    if not re.fullmatch("[0-9a-f]{32}", ledger_id) or not re.fullmatch(
        "[0-9a-f]{64}", backup_sha256
    ):
        raise ValueError("a5_upgrade_identity")
    result = subprocess.run(
        [
            ROOT / "gway-remote", "provider", "upgrade",
            "--ledger", LEDGER, "--backup", BACKUP,
            "--source-schema", "11", "--ledger-id", ledger_id,
            "--backup-sha256", backup_sha256, "-j",
        ],
        env={}, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL, timeout=20, check=True,
    )
    receipt = json.loads(result.stdout)
    if receipt != {"status": "catalog_current", "schema": 14, "changed": True}:
        raise ValueError("a5_upgrade_receipt")
