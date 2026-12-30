"""Exercise receipt-only recovery with independently seeded SQLite files.

The private temporary directory stands in for protected maintenance storage.
The synthetic admission owner serializes fence transitions and snapshot
publication with the same SQLite writer lock the lookup holds.
"""

from contextlib import closing, contextmanager
from dataclasses import astuple
import hashlib
from pathlib import Path
import runpy
import sqlite3
import tempfile
import unittest


model = runpy.run_path(str(Path(__file__).with_name("pilot-legacy-restart-model.py")))
baseline = model["baseline"]
Receipt = model["Receipt"]
require = model["require"]
MAX_SNAPSHOT = 1024 * 1024


@contextmanager
def hold_authority(path):
    with closing(sqlite3.connect(path.as_uri() + "?mode=rw", uri=True, timeout=0)) as db:
        db.execute("BEGIN IMMEDIATE")
        try:
            yield db
        finally:
            db.rollback()


class ReceiptReader:
    def __init__(self, authority, snapshot, binding, decision):
        self.authority = authority
        self.snapshot = snapshot
        self.binding = binding
        self.decision = decision
        self._open = False

    def start(self):
        self._open = False
        self._checked_lookup()
        self._open = True

    def query(self, node, principal, operation, request_id, deliver=lambda receipt: receipt):
        require(self._open, "receipt gate closed")
        require(operation == "result", "receipt-only endpoint")
        require(node == self.binding.node, "wrong node")
        try:
            return self._checked_lookup((request_id, principal, node), deliver)
        except (OSError, sqlite3.Error, ValueError):
            self._open = False
            raise
    def _checked_lookup(self, identity=None, deliver=None):
        with hold_authority(self.authority) as authority:
            generation, closed, drained, stopped = authority.execute(
                "SELECT generation, closed, drained, stopped FROM fence WHERE singleton=1"
            ).fetchone() or (None, 0, 0, 0)
            require(closed == drained == stopped == 1, "admission fence lost")
            with closing(sqlite3.connect(":memory:")) as snapshot:
                proposal = self._collect(authority, snapshot, generation)
                require(self.decision is not None, "exact approval required")
                baseline["recheck"](proposal, self.decision, proposal.observation)
                if identity is not None:
                    row = snapshot.execute(
                        "SELECT request_id, principal, node, kind, state, exit_code"
                        " FROM receipts WHERE request_id=? AND principal=? AND node=?", identity
                    ).fetchone()
                    if row is not None:
                        return deliver(Receipt(*row))
        if identity is not None:
            raise LookupError("no observed receipt for the caller")

    def _collect(self, authority, snapshot, generation):
        retained_at, reference = authority.execute(
            "SELECT retained_at, reference FROM manifest WHERE generation=?", (generation,)
        ).fetchone() or (0, "")
        limits = []
        exports = []
        inventory = authority.execute(
            "SELECT lane, high_water FROM inventory"
            " WHERE generation=? ORDER BY lane", (generation,)
        )
        for lane, high_water in inventory:
            limits.append(model["LaneLimit"](lane, high_water))
        orphan = authority.execute(
            "SELECT 1 FROM exports AS e WHERE e.generation=? AND NOT EXISTS"
            " (SELECT 1 FROM export_sources AS s WHERE s.generation=e.generation"
            " AND s.lane=e.lane) LIMIT 1", (generation,)
        ).fetchone()
        require(orphan is None, "export row without an independent source")
        export_sources = authority.execute(
            "SELECT lane, source_ref FROM export_sources"
            " WHERE generation=? ORDER BY lane", (generation,)
        )
        for lane, source_ref in export_sources:
            rows = authority.execute(
                "SELECT ordinal, request_id, principal, node, kind, state, exit_code"
                " FROM exports WHERE generation=? AND lane=? ORDER BY ordinal",
                (generation, lane),
            )
            exports.append(model["LaneExport"](lane, source_ref, tuple(
                (ordinal, Receipt(*row)) for ordinal, *row in rows
            )))
        census = model["ClosedCensus"](reference, str(generation), retained_at,
                                       tuple(limits), tuple(exports))
        evidence = model["PriorEvidence"]("retained-deployment", "retained-enrollment", "",
                                          self.binding, (), 0, False)
        require(not self.snapshot.samefile(self.authority), "candidate is the authority file")
        require(not any(Path(str(self.snapshot) + suffix).exists()
                        for suffix in ("-journal", "-wal", "-shm")),
                "snapshot has SQLite sidecars")
        with self.snapshot.open("rb") as file:
            image = file.read(MAX_SNAPSHOT + 1)
        require(0 < len(image) <= MAX_SNAPSHOT, "snapshot exceeds fixture bounds")
        snapshot.deserialize(image)
        snapshot.execute("PRAGMA query_only=ON")
        ledger_id, observed_at = snapshot.execute(
            "SELECT ledger_id, observed_at FROM identity"
        ).fetchone()
        rows = snapshot.execute(
            "SELECT request_id, principal, node, kind, state, exit_code FROM receipts"
        )
        observation = model["Observation"](
            "sqlite-candidate", self.binding, ledger_id, hashlib.sha256(image).hexdigest(),
            tuple(Receipt(*row) for row in rows), str(generation), True, True, True, True,
            observed_at,
        )
        return model["proposal_from_census"](census, evidence, observation)


class DurableReceiptRecovery(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)
        self.authority = root / "independent-authority.sqlite"
        self.snapshot = root / "candidate.sqlite"
        self.node = "gway-987654321"
        self.binding = model["Binding"](self.node, "1" * 64, "2" * 64, "3" * 40,
                                        "4" * 64, "5" * 64)
        self.ok = Receipt("1" * 32, "fixture-owner", self.node, "legacy_v1", "succeeded", 0)
        self.seed_authority()
        self.seed_candidate()
        with hold_authority(self.authority) as authority, closing(sqlite3.connect(":memory:")) as db:
            proposal = self.reader(None)._collect(authority, db, 1)
        self.decision = model["Decision"](baseline["CLASSIFICATION"],
                                          baseline["proposal_digest"](proposal), 200)

    def seed_authority(self):
        with closing(sqlite3.connect(self.authority)) as db, db:
            db.executescript("""
                CREATE TABLE fence(singleton INTEGER PRIMARY KEY, generation INTEGER,
                    closed INTEGER, drained INTEGER, stopped INTEGER);
                INSERT INTO fence VALUES (1, 1, 1, 1, 1);
                CREATE TRIGGER fence_no_replace BEFORE INSERT ON fence
                WHEN EXISTS(SELECT 1 FROM fence)
                BEGIN SELECT RAISE(ABORT, 'fence already exists'); END;
                CREATE TRIGGER fence_no_delete BEFORE DELETE ON fence
                BEGIN SELECT RAISE(ABORT, 'fence cannot be removed'); END;
                CREATE TRIGGER fence_no_reuse BEFORE UPDATE ON fence
                WHEN NEW.singleton != OLD.singleton OR typeof(NEW.generation) != 'integer'
                     OR NEW.generation < OLD.generation
                     OR ((OLD.closed=1 AND OLD.drained=1 AND OLD.stopped=1)
                         AND (NEW.closed IS NOT 1 OR NEW.drained IS NOT 1 OR NEW.stopped IS NOT 1)
                         AND NEW.generation = OLD.generation)
                BEGIN SELECT RAISE(ABORT, 'fence generation cannot be reused'); END;
                CREATE TABLE manifest(generation INTEGER PRIMARY KEY, retained_at INTEGER,
                    reference TEXT);
                INSERT INTO manifest VALUES (1, 100, 'sealed-route-manifest');
                CREATE TABLE inventory(generation INTEGER, lane TEXT, high_water INTEGER,
                    PRIMARY KEY(generation,lane));
                INSERT INTO inventory VALUES (1, 'operator', 1), (1, 'maintenance', 0);
                CREATE TABLE export_sources(generation INTEGER, lane TEXT, source_ref TEXT,
                    PRIMARY KEY(generation,lane));
                INSERT INTO export_sources VALUES (1, 'operator', 'operator-admission-journal'),
                    (1, 'maintenance', 'maintenance-admission-journal');
                CREATE TABLE exports(generation INTEGER, lane TEXT, ordinal INTEGER,
                    request_id TEXT, principal TEXT, node TEXT, kind TEXT, state TEXT,
                    exit_code INTEGER, PRIMARY KEY(generation,lane,ordinal));
            """)
            db.execute("INSERT INTO exports VALUES (1, 'operator', 1, ?, ?, ?, ?, ?, ?)", (
                "1" * 32, "fixture-owner", self.node, "legacy_v1", "succeeded", 0
            ))

    def seed_candidate(self):
        with closing(sqlite3.connect(self.snapshot)) as db, db:
            db.executescript("""
                CREATE TABLE identity(ledger_id TEXT, observed_at INTEGER);
                CREATE TABLE receipts(request_id TEXT PRIMARY KEY, principal TEXT,
                    node TEXT, kind TEXT, state TEXT, exit_code INTEGER);
            """)
            db.execute("INSERT INTO identity VALUES (?, 200)", ("6" * 32,))
            db.execute("INSERT INTO receipts VALUES (?, ?, ?, ?, ?, ?)", astuple(self.ok))

    def reader(self, decision):
        return ReceiptReader(self.authority, self.snapshot, self.binding, decision)

    def lookup(self, reader, principal="fixture-owner", operation="result", request_id="1" * 32):
        return reader.query(self.node, principal, operation, request_id)

    def mutate(self, path, sql):
        # Every fixture transition, including publication, participates in
        # the owning admission authority lock.
        with closing(sqlite3.connect(self.authority, timeout=0)) as authority, authority:
            authority.execute("BEGIN IMMEDIATE")
            if path == self.authority:
                authority.execute(sql)
            else:
                with closing(sqlite3.connect(path)) as file, file:
                    file.execute(sql)

    def test_real_select_respects_owner_and_is_cold_after_reopen(self):
        reader = self.reader(self.decision)
        old_bytes = self.snapshot.read_bytes()
        reader.start()
        self.assertEqual(self.lookup(reader), self.ok)
        with self.assertRaisesRegex(LookupError, "no observed"):
            self.lookup(reader, principal="other-owner")
        with self.assertRaisesRegex(LookupError, "no observed"):
            self.lookup(reader, request_id="9" * 32)
        for operation in ("submit", "cancel"):
            with self.assertRaisesRegex(ValueError, "receipt-only"):
                self.lookup(reader, operation=operation)
        self.assertEqual(self.snapshot.read_bytes(), old_bytes)
        restarted = self.reader(self.decision)
        with self.assertRaisesRegex(ValueError, "gate closed"):
            self.lookup(restarted)
        restarted.start()
        self.assertEqual(self.lookup(restarted), self.ok)

    def test_independent_export_omission_fails_even_when_snapshot_is_valid(self):
        self.mutate(self.authority, "DELETE FROM exports")
        with self.assertRaisesRegex(ValueError, "range is incomplete"):
            self.reader(self.decision).start()

    def test_missing_empty_export_is_not_inferred_from_the_manifest(self):
        self.mutate(self.authority, "DELETE FROM export_sources WHERE lane='maintenance'")
        with self.assertRaisesRegex(ValueError, "lane inventory"):
            self.reader(self.decision).start()

    def test_unregistered_export_is_rejected(self):
        self.mutate(self.authority, "UPDATE exports SET lane='unregistered'")
        with self.assertRaisesRegex(ValueError, "without an independent source"):
            self.reader(self.decision).start()

    def test_unapproved_start_is_closed(self):
        reader = self.reader(None)
        with self.assertRaisesRegex(ValueError, "exact approval"):
            reader.start()
        with self.assertRaisesRegex(ValueError, "gate closed"):
            self.lookup(reader)

    def test_committed_fence_loss_closes_open_reader_and_survives_restart(self):
        reader = self.reader(self.decision)
        reader.start()
        self.mutate(self.authority, "UPDATE fence SET closed=0, generation=2")
        with self.assertRaisesRegex(ValueError, "fence lost"):
            self.lookup(reader)
        self.mutate(self.authority, "UPDATE fence SET closed=1")
        with self.assertRaisesRegex(ValueError, "gate closed"):
            self.lookup(reader)
        with self.assertRaises(ValueError):
            self.reader(self.decision).start()

    def test_lost_fence_cannot_be_rolled_back_or_replaced(self):
        for statement in (
            "UPDATE fence SET closed=0",
            "DELETE FROM fence",
            "INSERT OR REPLACE INTO fence VALUES(1,1,1,1,1)",
        ):
            with self.subTest(statement=statement), self.assertRaises(sqlite3.IntegrityError):
                self.mutate(self.authority, statement)
        self.mutate(self.authority, "UPDATE fence SET drained=0, generation=2")
        with self.assertRaises(sqlite3.IntegrityError):
            self.mutate(self.authority, "UPDATE fence SET drained=1, generation=1")
        self.mutate(self.authority, "UPDATE fence SET drained=1")
        with self.assertRaises(ValueError):
            self.reader(self.decision).start()

    def test_delivery_holds_fence_against_competing_revocation(self):
        reader = self.reader(self.decision)
        reader.start()

        def deliver(receipt):
            with self.assertRaisesRegex(sqlite3.OperationalError, "locked"):
                self.mutate(self.authority, "UPDATE fence SET stopped=0, generation=2")
            return receipt

        self.assertEqual(reader.query(self.node, self.ok.principal, "result", self.ok.request_id, deliver),
                         self.ok)
        self.mutate(self.authority, "UPDATE fence SET stopped=0, generation=2")
        with self.assertRaisesRegex(ValueError, "fence lost"):
            self.lookup(reader)

    def test_changed_snapshot_with_identical_receipts_revokes_open_reader(self):
        reader = self.reader(self.decision)
        reader.start()
        self.mutate(self.snapshot, "PRAGMA user_version=1")
        with self.assertRaisesRegex(ValueError, "decision does not cover"):
            self.lookup(reader)
        with self.assertRaisesRegex(ValueError, "gate closed"):
            self.lookup(reader)

    def test_busy_transition_returns_no_receipt_and_clears_gate(self):
        reader = self.reader(self.decision)
        reader.start()
        with hold_authority(self.authority):
            with self.assertRaisesRegex(sqlite3.OperationalError, "locked"):
                self.lookup(reader)
        with self.assertRaisesRegex(ValueError, "gate closed"):
            self.lookup(reader)


if __name__ == "__main__":
    unittest.main()
