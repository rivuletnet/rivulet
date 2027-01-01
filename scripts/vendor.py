"""Shared implementation of the vendor-*.sh entry points. Never build a candidate."""

import argparse
import hashlib
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile


PINS = {
    "quinn-proto": ("0.11.19", "0e750cca55fe4f0439a15d0bb529da9651e79993e8e72c61a899a36d462befbe"),
    "boring-sys": ("5.6.0", "30c5445059ff90c02d95d05345f2b5f13c135150eb8ac6432ea182d47420799e"),
}
ROOT = Path(__file__).resolve().parents[1] / "third_party"


def unpack(work, crate, version, checksum):
    name = f"{crate}-{version}"
    archive = work / f"{name}.crate"
    home = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo"))
    cached = next((home / "registry/cache").glob(f"index.crates.io-*/{archive.name}"), None)
    if cached:
        shutil.copyfile(cached, archive)
    else:
        subprocess.run(["curl", "-q", "--fail", "--silent", "--show-error", "--location",
                        f"https://static.crates.io/crates/{crate}/{archive.name}",
                        "--output", archive], check=True)
    actual = hashlib.sha256(archive.read_bytes()).hexdigest()
    if actual != checksum:
        raise SystemExit(f"{archive.name}: SHA-256 mismatch: expected {checksum}, got {actual}")
    print(f"{archive.name}: SHA-256 OK {actual}")

    # Only ordinary files in this crate. Do not extract links or Git metadata.
    with tarfile.open(archive, "r:gz") as tar:
        for entry in tar:
            path = Path(entry.name)
            if (not path.parts or path.parts[0] != name or ".." in path.parts
                    or any(part.lower() == ".git" for part in path.parts)
                    or not (entry.isdir() or entry.isfile())):
                raise SystemExit(f"Unexpected archive entry: {entry.name!r}")
            if entry.isfile():
                dest = work / path
                dest.parent.mkdir(parents=True, exist_ok=True)
                with tar.extractfile(entry) as src, dest.open("xb") as out:
                    shutil.copyfileobj(src, out)
                dest.chmod(0o755 if entry.mode & 0o111 else 0o644)
    return work / name


def manifest(root, *, local=False):
    files = {}

    def visit(directory):
        for path in directory.iterdir():
            if path.is_symlink():
                raise SystemExit(f"Unexpected symlink: {path}")
            if path.is_dir():
                # Standalone Cargo tests put their build products here.
                if not (local and path == root / "target"):
                    visit(path)
                continue
            if not path.is_file():
                raise SystemExit(f"Unexpected file type: {path}")
            files[path.relative_to(root)] = (
                bool(path.stat().st_mode & 0o111), hashlib.sha256(path.read_bytes()).digest()
            )

    visit(root)
    return files


def apply(source, patch, fix=False):
    if not patch.is_file():
        print(f"{patch.name}: missing patch")
        return False
    env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
    env.update(GIT_CEILING_DIRECTORIES=str(source.parent), GIT_CONFIG_NOSYSTEM="1",
               GIT_CONFIG_GLOBAL=os.devnull)
    git = shutil.which("git")
    if not git:
        raise SystemExit("git is required to check patches")
    cmd = [Path(git).absolute(), "apply", "--whitespace=fix" if fix else "--whitespace=warn"]
    result = subprocess.run([*cmd, patch], cwd=source, env=env, capture_output=True)
    if result.returncode == 0:
        print(f"{patch.name}: applies")
        return True
    reverse = subprocess.run([*cmd, "--reverse", "--check", patch],
                             cwd=source, env=env, capture_output=True)
    if reverse.returncode == 0:
        print(f"{patch.name}: reverse applies, possibly already present. Review and test.")
    else:
        print(f"{patch.name}: conflict\n{result.stderr.decode(errors='replace').rstrip()}")
    return False


def patch_build(build):
    # The default source is already patched. Only an explicit alternate source
    # needs the upstream build-time PQ patch.
    before = '''    println!("cargo:warning=applying post quantum crypto patch to boringssl");
    apply_patch(config, "boring-pq.patch")?;'''
    after = '''    // Rivulet vendors the default source with the PQ and REALITY patches applied.
    if config.env.source_path.is_some() || config.is_bazel {
        println!("cargo:warning=applying post quantum crypto patch to boringssl");
        apply_patch(config, "boring-pq.patch")?;
    }'''
    original = build.read_text() if build.is_file() else ""
    # An extra call can omit the log line or span several lines. Require the
    # patch name to occur only in the exact block we know how to replace.
    matches = original.count("boring-pq.patch")
    if matches == 1 and before in original:
        build.write_text(original.replace(before, after))
        print("build/main.rs: applies")
        return True
    if matches == 1 and after in original:
        print("build/main.rs: replacement already present. Review and test.")
    else:
        print("build/main.rs: conflict, expected the original call and exactly one "
              f"reference to boring-pq.patch (found {matches})")
    return False


def rebuild(destination, vendor):
    if destination.name == "quinn-proto":
        ok = True
        for name in ("datagram-pacing.patch", "bbr.patch", "max-data.patch", "writer-turns.patch"):
            shutil.copyfile(destination / name, vendor / name)
            ok &= apply(vendor, vendor / name)
        for name in ("LICENSE-MIT", "LICENSE-APACHE"):
            if not (vendor / name).is_file():
                raise SystemExit(f"Missing {name}")
        return ok

    source = vendor / "deps/boringssl"
    if not source.is_dir():
        raise SystemExit("Missing deps/boringssl source directory")
    reality = vendor / "boringssl-reality.patch"
    shutil.copyfile(destination / reality.name, reality)
    before = manifest(source)
    ok = apply(source, vendor / "patches/boring-pq.patch", fix=True)
    # Inspect actual changed files, never use paths parsed out of a patch for writes.
    changed = manifest(source)
    ok &= apply(source, reality)
    patched = manifest(source)
    ok &= patch_build(vendor / "build/main.rs")
    if not ok:
        return False
    # Apache 2.0, section 4(b): modified files say so. obj_mac.num has no comments.
    for path, value in patched.items():
        if path.suffix == ".num" or before.get(path) == changed.get(path) == value:
            continue
        mark = "#" if path.suffix == ".txt" else "//"
        notice = f"{mark} Modified: see third_party/boring-sys/README.md in Rivulet.\n"
        file = source / path
        file.write_bytes(notice.encode() + file.read_bytes())
    (vendor / "README.md").rename(vendor / "readme-upstream.md")
    return True


def compare(destination, vendor):
    actual, expected = manifest(destination, local=True), manifest(vendor)
    for file in sorted(actual.keys() | expected.keys()):
        if file not in actual:
            print(f"Missing: {file}")
        elif file not in expected:
            print(f"Unexpected: {file}")
        elif actual[file] != expected[file]:
            print(f"Content or executable bit differs: {file}")
    if actual != expected:
        raise SystemExit("Rebuild differs from the vendored tree")
    print(f"Rebuild matches all {len(actual)} vendored files")


def install(destination, vendor):
    # A failed rollback must survive cleanup of the temporary build directory.
    # Reserve a sibling directory so a retry cannot overwrite an old backup.
    backup = destination.with_name(f".{destination.name}.previous")
    try:
        backup.mkdir()
    except FileExistsError:
        raise SystemExit(f"Check existing backup before retrying: {backup}")
    previous = backup / destination.name
    try:
        destination.rename(previous)
        vendor.rename(destination)
    except BaseException:
        if previous.exists() and not destination.exists():
            try:
                previous.rename(destination)
            except OSError as error:
                raise SystemExit(f"Restore failed. Original tree saved at {previous}: {error}") from error
        if not previous.exists():
            backup.rmdir()
        raise
    shutil.rmtree(previous)
    backup.rmdir()


def main(crate, args):
    parser = argparse.ArgumentParser(
        prog=f"scripts/vendor-{crate}.sh", allow_abbrev=False,
        description="VERSION SHA256 replaces the vendored tree. Use --check or --probe for read-only checks.",
    )
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--check", action="store_true", help="compare the pinned rebuild, read only")
    mode.add_argument("--probe", action="store_true", help="check a candidate's patches, read only")
    parser.add_argument("version", nargs="?")
    parser.add_argument("sha256", nargs="?")
    options = parser.parse_args(args)
    if options.check:
        if options.version is not None:
            parser.error("--check uses the pinned release. Use --probe VERSION SHA256 for candidates")
        version, digest = PINS[crate]
    else:
        version, digest = options.version, options.sha256
        if (not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version or "")
                or not re.fullmatch(r"[0-9a-f]{64}", digest or "")):
            parser.error("expected VERSION SHA256 (writes the tree unless --probe is given)")

    template = sys.stdin.read()
    if not template.startswith(f"# {crate}\n") or "@checksum@" not in template:
        parser.error("missing README template. Use the vendor shell script")
    write = not (options.check or options.probe)
    destination = ROOT / crate
    with tempfile.TemporaryDirectory(dir=ROOT if write else None) as temp:
        work = Path(temp).resolve()
        vendor = unpack(work, crate, version, digest)
        if not rebuild(destination, vendor):
            raise SystemExit("Review required. Later patches were tried without failed steps. No files installed.")
        manual = template.replace("@version@", version).replace("@checksum@", digest)
        (vendor / "README.md").write_text(manual)
        if options.check:
            compare(destination, vendor)
        if write:
            install(destination, vendor)
        if options.probe:
            print("Candidate not installed. Behavior still needs review and tests.")


if __name__ == "__main__":
    if len(sys.argv) < 2 or sys.argv[1] not in PINS:
        raise SystemExit("Use scripts/vendor-quinn-proto.sh or scripts/vendor-boring-sys.sh")
    try:
        main(sys.argv[1], sys.argv[2:])
    except (OSError, tarfile.TarError, subprocess.CalledProcessError) as error:
        raise SystemExit(str(error))
