#!/usr/bin/env python3
"""Seal only the expected files. A failed or partial build must not have a checksum manifest."""
import argparse
import hashlib
import json
import time
from pathlib import Path
import subprocess


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    buffer = memoryview(bytearray(128 << 10))
    with path.open("rb", buffering=0) as stream:
        while size := stream.readinto(buffer):
            digest.update(buffer[:size])
    return digest.hexdigest()


parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("out", type=Path)
parser.add_argument("notes", type=Path)
parser.add_argument("--signing-key", type=Path, help="local Ed25519 PEM, never sent to workers")
args = parser.parse_args()
version = subprocess.check_output(["scripts/version.sh"], text=True).strip()
notes = args.notes.read_bytes()
if not notes.decode().strip():
    raise SystemExit("missing release notes")
names = {f"Rivulet-{version}-{part}" for part in (
    "source.tar.gz", "linux-x86_64.tar.gz", "linux-arm64.tar.gz",
    "windows-x86_64-setup.exe", "macos-arm64.dmg", "android-arm64.apk")}
files = {item.name for item in args.out.iterdir()}
if files != names:
    raise SystemExit(f"unexpected or missing artifacts: {files ^ names}")
minimum = {"linux-x86_64": "glibc 2.28", "linux-arm64": "glibc 2.28",
           "windows-x86_64": "Windows 10 21H2 (build 19044)", "macos-arm64": "macOS 27",
           "android-arm64": "Android 12"}
artifacts = {}
lines = []
for name in sorted(names | {"RELEASE.md"}):
    path = args.out / name
    if name == "RELEASE.md":
        path.write_bytes(notes)
    if path.is_symlink() or not path.is_file() or not path.stat().st_size:
        raise SystemExit(f"empty or invalid file: {name}")
    digest = sha256_file(path)
    lines.append(f"{digest}  {name}\n")
    for platform, requirement in minimum.items():
        if name.startswith(f"Rivulet-{version}-{platform}"):
            artifacts[platform] = dict(filename=name, size=path.stat().st_size,
                                       sha256=digest, minimum_os=requirement)
if args.signing_key:
    if artifacts.keys() != minimum.keys() or any(item["size"] > 512 << 20 for item in artifacts.values()):
        raise SystemExit("missing update package or package exceeds 512 MiB")
    key = args.signing_key.resolve()
    if key.is_relative_to(Path.cwd()) or key.is_relative_to(args.out.resolve()):
        raise SystemExit("keep the signing key outside the source and release directories")
    public = subprocess.check_output(["openssl", "pkey", "-in", key, "-pubout", "-outform", "DER"])
    # RFC 8410 SubjectPublicKeyInfo for id-Ed25519 and a 32-byte public key.
    if len(public) != 44 or not public.startswith(bytes.fromhex("302a300506032b6570032100")):
        raise SystemExit("expected an Ed25519 key")
    source = json.loads(Path("crates/engine/src/app_update/source.json").read_text())
    if source["keys"] and public[-32:].hex() not in source["keys"]:
        raise SystemExit("signing key is not trusted by this build")
    kernel = Path("apps/macos/build/Rivulet.app/Contents/Helpers/rivulet")
    if kernel.is_symlink() or not kernel.is_file() or not 0 < kernel.stat().st_size <= 512 << 20:
        raise SystemExit("missing or invalid signed macOS kernel")
    artifacts["macos-arm64"]["kernel"] = dict(
        size=kernel.stat().st_size, sha256=sha256_file(kernel))
    prefix, marker, _ = source["url"].partition("/releases/latest/download/")
    if marker:
        for item in artifacts.values():
            item["url"] = f"{prefix}/releases/download/v{version}/{item['filename']}"
    manifest = dict(version=version, published=int(time.time()),
                    summary=notes.decode().strip()[:2048], artifacts=artifacts)
    path = args.out / "update.json"
    path.write_bytes((json.dumps(manifest, ensure_ascii=False, separators=(",", ":")) + "\n").encode())
    if path.stat().st_size > 64 << 10:
        raise SystemExit("update manifest exceeds 64 KiB")
    signature = subprocess.check_output(["openssl", "pkeyutl", "-sign", "-rawin",
                                         "-inkey", key, "-in", path])
    if len(signature) != 64:
        raise SystemExit("invalid signature size")
    (args.out / "update.json.sig").write_bytes(signature)
    for item in ("update.json", "update.json.sig"):
        lines.append(f"{sha256_file(args.out / item)}  {item}\n")
(args.out / "SHA256SUMS").write_text("".join(lines))
