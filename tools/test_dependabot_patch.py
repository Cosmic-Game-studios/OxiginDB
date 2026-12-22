"""Local synthetic lockfiles only. No Cargo commands or network requests."""

import contextlib
from io import StringIO
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

from dependabot_patch import LIMIT, REGISTRY, Rejected, main, validate


def fixture(version="1.2.9", digest="b"):
    return f'''version = 4
[[package]]
name = "oxigindb"
version = "0.7.0-pre-preview"
dependencies = ["core-kit", "lib 1.1.0", "lib {version}"]
[[package]]
name = "lib"
version = "1.1.0"
checksum = "{"a" * 64}"
source = "{REGISTRY}"
[[package]]
name = "lib"
version = "{version}"
checksum = "{digest * 64}"
source = "{REGISTRY}"
[[package]]
name = "core-kit"
version = "0.3.2+spec-1.0"
checksum = "{"c" * 64}"
source = "{REGISTRY}"
dependencies = ["lib {version}"]
'''


class PatchPolicyTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.before = Path(tmp.name, "old.lock")
        self.after = Path(tmp.name, "new.lock")
        self.before.write_text(fixture(), encoding="utf-8")
        self.good = fixture("1.2.10", "d")

    def check(self, data):
        self.after.write_text(data, encoding="utf-8")
        return validate(self.before, self.after)

    def test_numeric_patches_build_metadata_and_qualified_edges(self):
        self.assertEqual(self.check(self.good), 1)
        both = self.good.replace("0.3.2+", "0.3.3+").replace("c" * 64, "e" * 64)
        both = both.replace('"core-kit",', f'"core-kit 0.3.3+spec-1.0 ({REGISTRY})",')
        self.assertEqual(self.check(both), 2)

    def test_graph_changes_and_dangling_ambiguous_or_duplicate_edges(self):
        for ref in ["lib", "lib 1.2.9", "lib 1.1.0", "lib 1.2.10 (git+x)", "missing"]:
            with self.subTest(ref=ref), self.assertRaises(Rejected):
                self.check(self.good.replace('["lib 1.2.10"]', json.dumps([ref])))
        with self.assertRaises(Rejected):
            self.check(self.good.replace('["lib 1.2.10"]', '["lib 1.2.10", "lib 1.2.10"]'))
        with self.assertRaises(Rejected):
            self.check(self.good.replace('"core-kit", ', ""))

    def test_noop_downgrades_unstable_and_non_patch_changes(self):
        with self.assertRaises(Rejected):
            self.check(fixture())
        for v in ("1.2.8", "1.2.09", "1.2.9+new", "1.2.10-rc.1", "1.3.0", "2.0.0"):
            with self.subTest(version=v), self.assertRaises(Rejected):
                self.check(fixture(v))
        self.before.write_text(fixture("0.0.1"), encoding="utf-8")
        with self.assertRaises(Rejected):
            self.check(fixture("0.0.2"))

    def test_sources_checksums_additions_removals_and_local_package(self):
        record = self.good.split("[[package]]")[1:]
        for bad in (
            self.good.replace(REGISTRY, "git+https://example.invalid", 1),
            self.good.replace(REGISTRY, REGISTRY + "-other"),
            self.good.replace("a" * 64, "f" * 64),
            self.good.replace("d" * 64, "g" * 64),
            self.good.replace("d" * 64, ""),
            self.good.replace("0.7.0-pre-preview", "0.7.1-pre-preview"),
            self.good.replace('name = "oxigindb"', 'name = "other"'),
            self.good.replace("version = 4", "version = 3"),
            self.good.replace("version = 4", "version = 4\nextra = true"),
            self.good + "[[package]]" + record[1],
            self.good + "[[package]]" + record[1].replace("1.1.0", "1.2.11"),
            self.good.split("[[package]]")[-1],
            self.good.rsplit("[[package]]", 1)[0].replace('"core-kit", ', ""),
            " " * (LIMIT + 1),
        ):
            with self.subTest(length=len(bad)), self.assertRaises(Rejected):
                self.check(bad)

    def test_untrusted_input_is_not_logged_and_cli_fails_closed(self):
        for data in (b"\xff", b"::warning::sensitive-marker", b'version=4\npackage=[0]'):
            self.after.write_bytes(data)
            err = StringIO()
            with contextlib.redirect_stderr(err):
                self.assertNotEqual(main([self.before, self.after]), 0)
            self.assertLess(len(err.getvalue()), 128)
            self.assertNotIn("sensitive-marker", err.getvalue())
        script = Path(__file__).with_name("dependabot_patch.py")
        self.after.write_text(self.good, encoding="utf-8")
        for args, code in (([], 2), ([self.before, self.after], 0), ([self.before] * 2, 1)):
            result = subprocess.run([sys.executable, script, *args], capture_output=True)
            self.assertEqual(result.returncode, code)


if __name__ == "__main__":
    unittest.main()
