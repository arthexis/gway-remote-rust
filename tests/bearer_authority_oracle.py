"""Compare pure policy with the pinned Python reader using synthetic registry rows."""

import unittest
from unittest.mock import MagicMock, Mock, patch

NOW = 1799999999
ROOT, FAMILY, LEAF, OPERATOR = (f"{n:024x}" for n in (1, 2, 3, 20))


class BearerAuthorityOracleTest(unittest.TestCase):
    def test_stored_scope_vocabulary_and_core_grants(self):
        from gway_remote import mcp_bearer

        expected = {
            "gway:read": (True, False),
            "gway:execute": (True, True),
            "gway:execute gway:read": (True, True),
            "gway:observer": (True, False),
            "gway:lcd-sound": (False, False),
            "gway:feed-publish": (False, False),
            "gway:request-publish": (False, False),
            "gway:feed-respond": (False, False),
            "gway:health-probe": (False, False),
        }
        for scope, allowed in expected.items():
            with self.subTest(scope=scope):
                self.assertEqual(tuple(
                    mcp_bearer._verification_scope(scope, required)
                    for required in ("gway:read", "gway:execute")
                ), allowed)

    def test_legacy_reader_rechecks_ancestor_currency_but_only_compares_leaf_scope(self):
        from gway_remote import mcp_bearer

        def lookup(rows):
            parents = {LEAF: FAMILY, FAMILY: ROOT}
            path = Mock()
            path.is_file.return_value = True
            path.is_symlink.return_value = False
            path.stat.return_value.st_mode = 0o100600
            path.resolve.return_value = "/synthetic-registry"
            db = MagicMock()
            db.__enter__.return_value = db

            def execute(sql, parameters=()):
                if "FROM sqlite_master" in sql:
                    row = (1,)
                elif "FROM delegations" in sql:
                    parent = parents.get(parameters[0])
                    row = (parent,) if parent else None
                elif sql.startswith("SELECT digest,scope,expires_at,revoked_at"):
                    # _lookup carries the digest through; this test never verifies a secret.
                    row = (None, *rows[parameters[0]]) if parameters[0] in rows else None
                elif sql.startswith("SELECT scope,expires_at,revoked_at"):
                    row = rows.get(parameters[0])
                else:
                    raise AssertionError(f"Unexpected query in pinned verifier: {sql}")
                return Mock(fetchone=Mock(return_value=row))

            db.execute.side_effect = execute
            with (
                patch.object(mcp_bearer, "Path", return_value=path),
                patch.object(mcp_bearer.sqlite3, "connect", return_value=db),
                patch.object(mcp_bearer.time, "time", return_value=NOW),
            ):
                return mcp_bearer._lookup(path, LEAF)

        # Legacy verifies the read leaf against every ancestor independently.
        # R2a additionally rejects this malformed Read -> Execute -> Read edge.
        read = ("gway:read", NOW + 1, None)
        rows = {ROOT: read, FAMILY: ("gway:execute", NOW + 1, None), LEAF: read}
        self.assertEqual(lookup(rows), (None, *read))
        for ancestor in (FAMILY, ROOT):
            with self.subTest(ancestor=ancestor):
                self.assertIsNone(lookup({key: row for key, row in rows.items() if key != ancestor}))
                self.assertIsNone(lookup(rows | {ancestor: ("gway:read", NOW, None)}))
                self.assertIsNone(lookup(rows | {ancestor: ("gway:read", NOW + 1, NOW - 1)}))

    def test_legacy_principal_fallback_depends_on_the_reader_path(self):
        from gway_remote import mcp_bearer

        verifier = mcp_bearer.BearerVerifier("/synthetic-registry")
        placeholder = f"synthetic_{LEAF}_unused"
        with (
            patch.object(verifier, "verify", return_value=True),
            patch.object(verifier, "_feed_root", return_value=ROOT),
        ):
            for mapped in (None, OPERATOR):
                with self.subTest(mapped=mapped), patch.object(mcp_bearer, "_operator_principal", return_value=mapped):
                    self.assertEqual(verifier.execution_principal(placeholder), mapped or ROOT)
                    self.assertEqual(verifier.federated_principal(placeholder, scope="read"), mapped or ROOT)
                    self.assertEqual(verifier.bridge_read_principal(placeholder), mapped or LEAF)
