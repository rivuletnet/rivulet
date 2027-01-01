"""Exercise the vendor CLI offline, using tiny disposable crates and real git apply."""

from contextlib import redirect_stdout
import hashlib
import io
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile
import unittest
from unittest.mock import patch

import vendor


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
        for name in ("datagram-pacing", "bbr", "max-data", "writer-turns"):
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

    def test_interrupt_after_moving_original_restores_it(self):
        rename = Path.rename

        def interrupt(path, target):
            result = rename(path, target)
            if path == self.tree:
                raise KeyboardInterrupt
            return result

        with patch.object(Path, "rename", interrupt), self.assertRaises(KeyboardInterrupt):
            vendor.install(self.tree, self.root / "candidate")
        self.assertTrue((self.tree / "max-data.patch").is_file())
        self.assertEqual(list(self.tree.parent.iterdir()), [self.tree])

    def test_failed_install_and_rollback_preserve_original_outside_staging(self):
        rename = Path.rename

        def fail(path, target):
            if target == self.tree:
                raise PermissionError("locked")
            return rename(path, target)

        with tempfile.TemporaryDirectory(dir=self.tree.parent) as work:
            candidate = Path(work) / "candidate"
            candidate.mkdir()
            with patch.object(Path, "rename", fail), self.assertRaisesRegex(SystemExit, "Original tree saved"):
                vendor.install(self.tree, candidate)
        original = self.tree.parent / ".quinn-proto.previous" / "quinn-proto"
        with self.assertRaisesRegex(SystemExit, "existing backup"):
            vendor.install(self.tree, self.root / "retry")
        self.assertTrue((original / "max-data.patch").is_file())
        self.assertFalse(self.tree.exists())

    def test_check_detects_local_changes_without_replacing_them(self):
        digest = self.archive()

        def run(*args):
            template = io.StringIO("# quinn-proto\n@version@ @checksum@\n")
            with patch("sys.stdin", template):
                vendor.main("quinn-proto", args)

        output = io.StringIO()
        with patch.object(vendor, "ROOT", self.tree.parent), \
                patch.dict(vendor.PINS, {"quinn-proto": ("1.2.3", digest)}), \
                patch.dict(os.environ, CARGO_HOME=str(self.root)), redirect_stdout(output):
            run("1.2.3", digest)
            (self.tree / "target").mkdir()
            (self.tree / "target/build-output").touch()
            run("--check")
            (self.tree / "bbr").chmod(0o755)
            (self.tree / "max-data").write_text("local change")
            (self.tree / "datagram-pacing").unlink()
            (self.tree / "extra").touch()
            with self.assertRaisesRegex(SystemExit, "Rebuild differs"):
                run("--check")
        report = output.getvalue()
        self.assertIn("Content or executable bit differs: bbr", report)
        self.assertIn("Content or executable bit differs: max-data", report)
        self.assertIn("Missing: datagram-pacing", report)
        self.assertIn("Unexpected: extra", report)
        self.assertEqual((self.tree / "max-data").read_text(), "local change")
        self.assertFalse((self.tree / "datagram-pacing").exists())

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

    def boring_archive(self, build):
        self.tree = self.tree.with_name("boring-sys")
        self.tree.mkdir()
        diff = "--- a/file\n+++ b/file\n@@ -1 +1 @@\n-{}\n+{}\n"
        (self.tree / "boringssl-reality.patch").write_text(diff.format("second", "third"))
        self.files = {
            "deps/boringssl/file": "first\n",
            "patches/boring-pq.patch": diff.format("first", "second"),
            "build/main.rs": build,
            "README.md": "upstream",
        }
        return self.archive()

    def test_extra_pq_call_without_log_blocks_probe_and_install(self):
        digest = self.boring_archive(
            '    println!("cargo:warning=applying post quantum crypto patch to boringssl");\n'
            '    apply_patch(config, "boring-pq.patch")?;\n'
            '    apply_patch(config, "boring-pq.patch")?;\n'
        )
        for args in (["--probe"], []):
            report = self.invoke(*args, "1.2.3", digest)
            self.assertIn("build/main.rs: conflict", report)
            self.assertFalse((self.tree / "build").exists())

    def test_build_step_conflict_after_both_patches_apply(self):
        digest = self.boring_archive("different build step\n")
        report = self.invoke("--probe", "1.2.3", digest)
        self.assertIn("boring-pq.patch: applies", report)
        self.assertIn("boringssl-reality.patch: applies", report)
        self.assertIn("build/main.rs: conflict", report)


if __name__ == "__main__":
    unittest.main()
