"""Synthetic, local-only checks for sqlite_bundle.py and the optional CLI handoff."""

import contextlib
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import tempfile
import unittest

from sqlite_bundle import convert


class BundleTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.dir = Path(temp.name)
        self.source = self.dir / "fresh #1.sqlite"
        self.output = self.dir / "new.jsonl"

    def fixture(self):
        with contextlib.closing(sqlite3.connect(self.source)) as db:
            db.executescript("""
                CREATE TABLE books (id INTEGER PRIMARY KEY, title TEXT NOT NULL COLLATE BINARY,
                                    price REAL, size INT) STRICT;
                CREATE UNIQUE INDEX ix ON books(title);
                CREATE TABLE empty (x INT);
            """)
            db.executemany("INSERT INTO books VALUES (?, ?, ?, ?)",
                           ((i, f"Ω\n東京 {i}", 1.0000000000000002, None if i else 2**63 - 1)
                            for i in range(261)))
            db.commit()
        before = self.source.read_bytes()
        convert(self.source, self.output)
        self.assertEqual(self.source.read_bytes(), before)
        self.assertEqual(set(self.dir.iterdir()), {self.source, self.output})

    def test_roundtrip_types_counts_and_protected_output(self):
        self.fixture()
        saved = self.output.read_bytes()
        header, first, second, end = map(json.loads, saved.splitlines())
        self.assertEqual(header["tables"][0]["indexes"], [["ix", "title", True]])
        self.assertEqual(first["rows"][0], [
            {"Int": 0}, {"Text": "Ω\n東京 0"}, {"Real": 1.0000000000000002},
            {"Int": 2**63 - 1},
        ])
        self.assertEqual(len(first["rows"]), 256)
        self.assertEqual(second["rows"][0][-1], "Null")
        self.assertEqual(end, {"end": True, "counts": [261, 0]})
        with self.assertRaises(ValueError):
            convert(self.source, self.output)
        with self.assertRaisesRegex(ValueError, "sidecar"):
            convert(self.source, Path(str(self.source) + "-wal"))
        self.assertEqual(self.output.read_bytes(), saved)

    def test_reject_incompatible_schemas_values_and_unfinished_writes(self):
        for i, sql in enumerate([
            "PRAGMA encoding='UTF-16'; CREATE TABLE t(x INT)",
            "CREATE TABLE t(s TEXT COLLATE NOCASE)",
            "CREATE TABLE t(s TEXT PRIMARY KEY)",
            "CREATE TABLE t(s TEXT); CREATE INDEX ix ON t(s COLLATE RTRIM)",
            "CREATE TABLE t(s TEXT); CREATE INDEX ix ON t(s) WHERE s IS NOT NULL",
            "CREATE TABLE t(x INT CHECK (x >= 0))",
            "CREATE TABLE t(x INT); INSERT INTO t VALUES (1), ('bad')",
            "CREATE TABLE t(x REAL); INSERT INTO t VALUES (1e999)",
            "CREATE TABLE t(x TEXT); INSERT INTO t VALUES (x'00')",
            "CREATE TABLE t(x NUMERIC)",
            "CREATE TABLE t(x INT); CREATE VIEW v AS SELECT * FROM t",
        ]):
            with self.subTest(sql=sql):
                source = self.dir / f"case{i}.sqlite"
                with contextlib.closing(sqlite3.connect(source)) as db:
                    db.executescript(sql)
                files = set(self.dir.iterdir())
                with self.assertRaises(ValueError):
                    convert(source, self.output)
                self.assertEqual(set(self.dir.iterdir()), files)
        self.source.write_bytes(source.read_bytes())
        Path(str(self.source) + "-wal").touch()
        with self.assertRaisesRegex(ValueError, "sidecar"):
            convert(self.source, self.output)
        self.assertFalse(self.output.exists())

    @unittest.skipUnless(os.environ.get("OXIGIN_BRIDGE_EXE"), "Set OXIGIN_BRIDGE_EXE for CLI checks")
    def test_bridge_review_then_migrate(self):
        self.fixture()
        exe = Path(os.environ["OXIGIN_BRIDGE_EXE"]).resolve(strict=True)

        def cli(*args, ok=True):
            result = subprocess.run(
                [exe, *args, "--json"], cwd=self.dir, capture_output=True, timeout=30,
                env={
                    **os.environ,
                    "OXIGIN_IMPORT_BUNDLE": str(self.output),
                    "OXIGIN_MIGRATE_MYSQL_URL": "bad-secret-url",
                    "OXIGIN_MIGRATE_POSTGRES_URL": "bad-secret-url",
                    "OXIGIN_MYSQL_URL": "bad-secret-url",
                },
            )
            self.assertEqual(result.returncode, 0 if ok else 1, result.stderr)
            self.assertEqual(result.stderr if ok else result.stdout, b"")
            data = json.loads(result.stdout if ok else result.stderr)
            if not ok:
                self.assertIn("error", data)
                self.assertNotIn("bad-secret-url", data["error"])
            return data

        for source in ("mysql", "postgres"):
            cli("preview", source, "--out", "never.json", ok=False)
            self.assertFalse((self.dir / "never.json").exists())
        plan = cli("preview", "bundle", "--out", "plan.json")
        self.assertEqual(plan, json.loads((self.dir / "plan.json").read_bytes()))
        cli("preview", "bundle", "--out", "plan.json", ok=False)
        changed = dict(plan, warnings=plan["warnings"] + ["unapproved"])
        (self.dir / "changed.json").write_text(json.dumps(changed), encoding="utf-8")
        cli("migrate", "bundle", "--plan", "changed.json", "--out", "db", ok=False)
        self.assertFalse((self.dir / "db").exists())
        report = cli("migrate", "bundle", "--plan", "plan.json", "--out", "db")
        self.assertEqual(report, {"tables": 2, "rows": 261, "indexes": 1})
        self.assertTrue((self.dir / "db").is_file())
        cli("migrate", "bundle", "--plan", "plan.json", "--out", "db", ok=False)


if __name__ == "__main__":
    unittest.main()
