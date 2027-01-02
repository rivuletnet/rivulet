"""Exercise the release boundary with disposable files and an ephemeral signer."""
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
from tempfile import TemporaryDirectory
import unittest
import xml.etree.ElementTree as ET


class Finish(unittest.TestCase):
    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.tree = self.root / "tree"
        self.out = self.root / "out"
        self.out.mkdir()
        self.notes = self.root / "notes"
        self.notes.write_text("修复一个问题。\n")
        self.source = self.tree / "crates/engine/src/app_update/source.json"
        self.source.parent.mkdir(parents=True)
        (self.tree / "scripts").mkdir()
        scripts = Path(__file__).resolve().parents[1]
        shutil.copy(scripts / "version.sh", self.tree / "scripts")
        (self.tree / "Cargo.toml").write_text('version = "1.2.3"\n')
        self.command = [scripts / "release/finish.py", self.out, self.notes]
        for part in ("source.tar.gz", "linux-x86_64.tar.gz", "linux-arm64.tar.gz",
                     "windows-x86_64-setup.exe", "macos-arm64.dmg", "android-arm64.apk"):
            (self.out / f"Rivulet-1.2.3-{part}").write_bytes(part.encode())

    def test_unsigned(self):
        subprocess.run(self.command, cwd=self.tree, check=True)
        self.assertEqual(len(list(self.out.iterdir())), 8)
        self.assertFalse((self.out / "update.json").exists())

    def test_signed_release_and_versioned_links(self):
        block = bytes(range(256)) * 512
        (self.out / "Rivulet-1.2.3-macos-arm64.dmg").write_bytes(block + block[::-1] + b"tail")
        kernel = self.tree / "apps/macos/build/Rivulet.app/Contents/Helpers/rivulet"
        kernel.parent.mkdir(parents=True)
        kernel.write_bytes(block)
        key = self.root / "signer"
        subprocess.run(["openssl", "genpkey", "-algorithm", "Ed25519", "-out", key], check=True)
        public = subprocess.check_output(["openssl", "pkey", "-in", key, "-pubout", "-outform", "DER"])
        self.source.write_text(json.dumps({
            "url": "https://example.org/owner/repo/releases/latest/download/update.json",
            "keys": [public[-32:].hex()],
        }))
        subprocess.run([*self.command, "--signing-key", key], cwd=self.tree, check=True)
        manifest = self.out / "update.json"
        signature = self.out / "update.json.sig"
        self.assertEqual(signature.stat().st_size, 64)
        subprocess.run(["openssl", "pkeyutl", "-verify", "-rawin", "-inkey", key,
                        "-sigfile", signature, "-in", manifest], check=True)
        data = json.loads(manifest.read_bytes())
        self.assertEqual(data["summary"], self.notes.read_text().strip())
        self.assertEqual(len(data["artifacts"]), 5)
        self.assertEqual(data["artifacts"]["macos-arm64"]["kernel"], {
            "size": kernel.stat().st_size, "sha256": hashlib.sha256(kernel.read_bytes()).hexdigest()
        })
        # The updater must advertise the same minimum build as setup and the app.
        windows = Path(__file__).resolve().parents[2] / "apps/windows"
        setup = (windows / "installer/Rivulet.iss").read_text(encoding="utf-8-sig")
        minimum, = [line.removeprefix("MinVersion=") for line in setup.splitlines() if line.startswith("MinVersion=")]
        project = ET.parse(windows / "App/App.csproj")
        self.assertEqual(project.findtext("PropertyGroup/TargetPlatformMinVersion"), minimum + ".0")
        self.assertIn(f"(build {minimum.split('.')[-1]})", data["artifacts"]["windows-x86_64"]["minimum_os"])
        for release in data["artifacts"].values():
            name = release["filename"]
            body = (self.out / name).read_bytes()
            self.assertEqual(release["size"], len(body))
            self.assertEqual(release["sha256"], hashlib.sha256(body).hexdigest())
            self.assertEqual(release["url"], f"https://example.org/owner/repo/releases/download/v1.2.3/{name}")
        sums = (self.out / "SHA256SUMS").read_text().splitlines()
        self.assertEqual(len(sums), 9)
        for line in sums:
            digest, name = line.split("  ")
            self.assertEqual(digest, hashlib.sha256((self.out / name).read_bytes()).hexdigest())


if __name__ == "__main__":
    unittest.main()
