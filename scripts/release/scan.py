#!/usr/bin/env python3
"""Scan a clean checkout or staged artifacts. Report locations, never matched values."""
import argparse
import base64
import getpass
import hashlib
import io
import json
import lzma
import os
from pathlib import Path
import plistlib
import re
import socket
import subprocess as sp
import sys
import tarfile
import tempfile
import zipfile
import zlib


def terms(path):
    if path.resolve().is_relative_to(Path(__file__).resolve().parents[2]):
        raise ValueError("the private word list must be outside the repository")
    words = {line.strip() for line in path.read_text().splitlines() if line.strip()}
    if not words:
        raise ValueError("empty private word list")
    host = socket.gethostname()
    words.update([host, host.split(".")[0], str(Path.home())])
    # Hosted workers use generic login names that are ordinary source words.
    # Still reject their absolute paths, Git settings and explicit list entries.
    hosted = os.environ.get("GITHUB_ACTIONS") == "true"
    if not hosted:
        words.add(getpass.getuser())
    for key in ("user.name", "user.email"):
        result = sp.run(["git", "config", "--get-all", key], capture_output=True, text=True)
        if result.returncode not in (0, 1):
            raise ValueError("cannot read Git identity")
        words.update(result.stdout.splitlines())
    for role in (() if hosted else ("AUTHOR", "COMMITTER")):
        identity = sp.check_output(["git", "var", "GIT_" + role + "_IDENT"], text=True)
        words.update(re.match(r"(.*) <(.+)> ", identity).groups())
    return {w.strip() for w in words if w.strip()}


class Scanner:
    def __init__(self, words, public=None):
        self.public = public
        self.words = set()
        self.hits = set()
        for word in words:
            for encoding in ("utf8", "utf-16-le", "utf-16-be"):
                self.words.add(word.lower().encode(encoding))
        self.words = sorted(self.words, key=len, reverse=True)

    def check(self, name, data):
        data = data.lower()
        if self.public:
            # The exact public repository URL also appears in embedded source notices.
            encodings = ("utf8", "utf-16-le", "utf-16-be")
            remaining = data
            for encoding in encodings:
                remaining = remaining.replace(self.public["url"].lower().encode(encoding), b"")
            if any(self.public["name"].lower().encode(enc) in remaining for enc in encodings):
                self.hits.add(name)
        for word in self.words:
            if word in data:
                self.hits.add(name)
                break

    def blob(self, name, data):
        self.check(name, name.encode())
        # A layout straight from Finder names a directory and volumes of the Mac that made it.
        if data[4:8] == b"Bud1" and (b"var/folders/" in data or b"pBBk" in data):
            self.hits.add(name + " (Finder layout, see Support/dmg/window.py)")
        # Release builds strip debug symbols. Native and managed binaries
        # must not retain absolute checkout paths from a different worker.
        native = data[:4] in (b"\x7fELF", b"\xcf\xfa\xed\xfe") or data[:2] == b"MZ"
        if native or name.endswith("-setup.exe/payload"):
            # control::paths::next_home stores these four lookup strings
            # together. Exclude one exact table from the path check only.
            table = b"/Users//home/" + b"\\\\Users\\\\" + b"\\Users\\"
            paths_data = data.replace(table, b"\0", 1)
            for marker in (b"/Users/", b"/home/", b"\\Users\\", b"/private/tmp/"):
                if marker.decode().encode("utf-16-le") in data:
                    self.hits.add(name + " (build path)")
                if marker not in paths_data:
                    continue
                # Unmodified Windows App SDK and Wintun binaries contain the
                # vendors' own build paths. Pin the full multiset, so even one
                # additional or changed path requires review. Private terms
                # are always checked, including inside these paths.
                if marker == b"\\Users\\" and name.endswith("-setup.exe/payload"):
                    paths = sorted(re.findall(rb"\\Users\\[^\0]{0,1024}\0", paths_data))
                    if (len(paths) == paths_data.count(marker)
                            and hashlib.sha256(b"".join(paths)).hexdigest()
                            == "8409e399ca2c9d6fc900e3a1cf3b0c28da959bc4f19fd4e65856738f2fa7438f"):
                        continue
                self.hits.add(name + " (build path)")
        # Scan expanded content instead of matching random bytes inside a
        # compressed stream. gzip -n has no original name or comment.
        if name.endswith((".tar.gz", ".tgz")):
            if data[:4] != b"\x1f\x8b\x08\x00":
                raise ValueError("expected gzip -n")
        elif name.endswith("-setup.exe"):
            self.check(name, data[:data.index(b"zlb\x1a")])
        elif not name.endswith(".dmg") and not data.startswith(b"PK\x03\x04"):
            self.check(name, data)
        # Compressed PNG text is invisible to strings, including inside an ICO.
        pos = 0
        while (pos := data.find(b"\x89PNG\r\n\x1a\n", pos)) >= 0:
            pos += 8
            while pos + 12 <= len(data):
                size = int.from_bytes(data[pos:pos + 4], "big")
                tag = data[pos + 4:pos + 8]
                body = data[pos + 8:pos + 8 + size]
                pos += size + 12
                if tag == b"zTXt":
                    self.check(name, zlib.decompress(body.split(b"\0", 1)[1][1:]))
                if tag == b"iTXt":
                    body = body.split(b"\0", 1)[1]
                    if body[0]:
                        self.check(name, zlib.decompress(body[2:].split(b"\0", 2)[2]))
                if tag == b"IEND":
                    break
        if data.startswith(b"bplist00"):
            self.check(name, repr(plistlib.loads(data)).encode())
        for der in re.findall(rb"-----BEGIN CERTIFICATE-----\s*([A-Za-z0-9+/=\s]{128,})-----END CERTIFICATE-----", data, re.S):
            self.check(name, base64.b64decode(der))
        if data.startswith(b"PK\x03\x04") or name.endswith((".jar", ".apk", ".zip")):
            with zipfile.ZipFile(io.BytesIO(data)) as archive:
                self.check(name, archive.comment)
                for entry in archive.infolist():
                    self.check(name, entry.comment + entry.extra)
                    self.blob(name + "/" + entry.filename, archive.read(entry))
        if name.endswith((".tar.gz", ".tgz", ".tar.xz", ".tar")):
            with tarfile.open(fileobj=io.BytesIO(data)) as archive:
                for entry in archive:
                    self.check(name, repr(entry.get_info()).encode())
                    self.check(name, repr(entry.pax_headers).encode())
                    if entry.isfile():
                        self.blob(name + "/" + entry.name, archive.extractfile(entry).read())

    def inno_tables(self, name, data):
        # Inno Setup 7.1.1: fixed header, then two tables and the setup
        # executable. Each compressed stream has CRC-framed 4 KiB chunks.
        if not data.startswith(b"Inno Setup Setup Data (7.1.1)\0"):
            raise ValueError("unexpected Inno version")
        self.check(name, data[:117])
        offset = 117
        for part in ("metadata", "locations", "engine"):
            header = data[offset:offset + 13]
            if (len(header) != 13 or header[-1] != 1
                    or zlib.crc32(header[4:]) != int.from_bytes(header[:4], "little")):
                raise ValueError("invalid Inno header")
            offset += 13
            end = offset + int.from_bytes(header[4:12], "little")
            if end > len(data):
                raise ValueError("truncated Inno table")
            stream = bytearray()
            for pos in range(offset, end, 4100):
                chunk = data[pos + 4:min(end, pos + 4100)]
                if not chunk or zlib.crc32(chunk) != int.from_bytes(data[pos:pos + 4], "little"):
                    raise ValueError("invalid Inno chunk")
                stream.extend(chunk)
            if stream[:5] != b"\x5d\0\0\x20\0":
                raise ValueError("unexpected Inno compression")
            decoder = lzma.LZMADecompressor(format=lzma.FORMAT_RAW, filters=[
                {"id": lzma.FILTER_LZMA1, "dict_size": 1 << 21}])
            table = decoder.decompress(stream[5:], max_length=64 << 20)
            if not decoder.eof or decoder.unused_data:
                raise ValueError("invalid Inno stream")
            self.blob(name + "/" + part, table)
            offset = end
        if offset != len(data):
            raise ValueError("unexpected Inno trailer or signature")

    def file(self, path, name):
        if path.is_symlink():
            self.check(name, (name + os.readlink(path)).encode())
            return
        if path.is_dir():
            for item in path.iterdir():
                if item.name != ".git":
                    self.file(item, name + "/" + item.name)
            return
        self.blob(name, path.read_bytes())
        if path.name.endswith("-setup.exe"):
            # Inno Setup 7, SolidCompression=yes and Compression=lzma2/max.
            # The solid block is followed by the installer tables. Fail closed
            # if the packaging format changes.
            data = path.read_bytes()
            offset = data.index(b"zlb\x1a") + 4
            props = data[offset]
            if props > 30:
                raise ValueError("unexpected Inno LZMA2 dictionary")
            size = (2 | (props & 1)) << (props // 2 + 11)
            decoder = lzma.LZMADecompressor(format=lzma.FORMAT_RAW, filters=[
                {"id": lzma.FILTER_LZMA2, "dict_size": size}])
            payload = decoder.decompress(data[offset + 1:], max_length=1024**3)
            if not decoder.eof or not decoder.unused_data.startswith(b"Inno Setup Setup Data"):
                raise ValueError("unexpected installer layout")
            self.inno_tables(name, decoder.unused_data)
            self.blob(name + "/payload", payload)
        if path.suffix == ".apk":
            sdk = Path(os.environ["ANDROID_HOME"])
            tools = max((sdk / "build-tools").glob("*/apksigner"), key=lambda p: p.parent.name).parent
            cert = sp.check_output([tools / "apksigner", "verify", "--print-certs", path])
            self.check(name, cert)
            if re.findall(rb"certificate DN: (.+)", cert) != [b"CN=Rivulet"]:
                raise ValueError("missing release certificate")
            self.check(name, sp.check_output([tools / "aapt2", "dump", "badging", path]))
        if path.suffix == ".dmg":
            self.check(name, sp.check_output(["hdiutil", "imageinfo", "-plist", path]).replace(
                str(path).encode(), b""))
            if sp.run(["codesign", "-dv", path], stderr=sp.DEVNULL).returncode == 0:
                raise ValueError("unexpected disk image signature")
            with tempfile.TemporaryDirectory() as mount:
                sp.run(["hdiutil", "attach", "-quiet", "-readonly", "-nobrowse", "-noautoopen",
                        "-mountpoint", mount, path], check=True)
                try:
                    self.file(Path(mount), name)
                    app = Path(mount) / "Rivulet.app"
                    sp.run(["codesign", "--verify", "--strict", "--deep", app], check=True)
                    for binary in [app, *list((app / "Contents/Helpers").iterdir())]:
                        info = sp.check_output(["codesign", "-dvv", binary], stderr=sp.STDOUT)
                        self.check(name, info)
                        if b"Signature=adhoc" not in info or b"TeamIdentifier=not set" not in info:
                            raise ValueError("expected ad-hoc signing only")
                finally:
                    sp.run(["hdiutil", "detach", "-quiet", mount], check=True)

    def finish(self):
        if self.hits:
            for name in sorted(self.hits)[:30]:
                if any(w in name.lower().encode() for w in self.words):
                    name = "[redacted path]"
                print("private identifier in", name, file=sys.stderr)
            raise SystemExit(f"blocked: {len(self.hits)} locations")
        print("Identifier scan passed")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("list", type=Path)
    parser.add_argument("inputs", nargs="+", type=Path)
    parser.add_argument("--profile", type=Path)
    opts = parser.parse_args()
    scanner = Scanner(terms(opts.list), json.loads(opts.profile.read_text()) if opts.profile else None)
    for item in opts.inputs:
        scanner.file(item, item.name)
    scanner.finish()
