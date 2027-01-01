"""Exercise the vendor CLI offline, using tiny disposable crates and real git apply."""

import hashlib
import io
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile
import unittest


class Vendor(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        scripts = self.root / "scripts"
        scripts.mkdir()
        for name in ("vendor.py", "vendor-boring-sys.sh", "vendor-quinn-proto.sh"):
            shutil.copy(Path(__file__).with_name(name), scripts)
        self.cache = self.root / "registry/cache/index.crates.io-test"
        self.cache.mkdir(parents=True)
        self.tree = self.root / "third_party/quinn-proto"
        self.tree.mkdir(parents=True)
        self.files = {"LICENSE-MIT": "", "LICENSE-APACHE": ""}
        for name in ("datagram-pacing", "bbr", "max-data"):
            self.files[name] = "before\n"
            (self.tree / f"{name}.patch").write_text(
                f"--- a/{name}\n+++ b/{name}\n@@ -1 +1 @@\n-before\n+after\n"
            )

    def archive(self):
        path = self.cache / f"{self.tree.name}-1.2.3.crate"
        with tarfile.open(path, "w:gz") as archive:
            for name, text in self.files.items():
                entry = tarfile.TarInfo(f"{path.stem}/{name}")
                data = text.encode()
                entry.size = len(data)
                archive.addfile(entry, io.BytesIO(data))
        return hashlib.sha256(path.read_bytes()).hexdigest()

    def invoke(self, *args, status=1):
        result = subprocess.run(
            [self.root / f"scripts/vendor-{self.tree.name}.sh", *args],
            cwd=self.root, env=dict(os.environ, CARGO_HOME=str(self.root)),
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
        )
        self.assertEqual(result.returncode, status, result.stdout)
        return result.stdout

    def test_probe_and_explicit_write(self):
        digest = self.archive()
        self.assertIn("SHA-256 mismatch", self.invoke("--probe", "1.2.3", "0" * 64))
        self.invoke("--probe", "1.2.3", digest, status=0)
        self.assertFalse((self.tree / "max-data").exists())
        self.invoke("1.2.3", digest, status=0)
        self.assertEqual((self.tree / "max-data").read_text(), "after\n")
        self.assertIn(digest, (self.tree / "README.md").read_text())

    def test_review_does_not_skip_or_install(self):
        self.files.update({"datagram-pacing": "after\n", "bbr": "changed\n"})
        digest = self.archive()
        for args in (["--probe"], []):
            report = self.invoke(*args, "1.2.3", digest)
            self.assertIn("datagram-pacing.patch: reverse applies", report)
            self.assertIn("bbr.patch: conflict", report)
            self.assertIn("bbr:1", report)
            self.assertIn("max-data.patch: applies", report)
            self.assertFalse((self.tree / "max-data").exists())

    def test_unsafe_archive(self):
        self.files["../../outside"] = "unsafe"
        self.assertIn("Unexpected archive entry", self.invoke("--probe", "1.2.3", self.archive()))

    def test_build_step_conflict_after_both_patches_apply(self):
        self.tree = self.tree.with_name("boring-sys")
        self.tree.mkdir()
        patch = "--- a/file\n+++ b/file\n@@ -1 +1 @@\n-{}\n+{}\n"
        (self.tree / "boringssl-reality.patch").write_text(patch.format("second", "third"))
        self.files = {
            "deps/boringssl/file": "first\n",
            "patches/boring-pq.patch": patch.format("first", "second"),
            "build/main.rs": "different build step\n",
        }
        report = self.invoke("--probe", "1.2.3", self.archive())
        self.assertIn("boring-pq.patch: applies", report)
        self.assertIn("boringssl-reality.patch: applies", report)
        self.assertIn("build/main.rs: conflict", report)


if __name__ == "__main__":
    unittest.main()
