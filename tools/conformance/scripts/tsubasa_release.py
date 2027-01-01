"""Select an upstream server to exercise, without advancing any repository pins."""
import argparse
import gzip
import hashlib
import io
import json
import os
from pathlib import Path
import re
import tarfile
from urllib.request import urlopen

import upstream

REPO = "AFK-in-RL/tsubasa"
LIMIT = 64 * 1024 * 1024


def asset(version):
    if not re.fullmatch(r"[0-9]{1,6}\.[0-9]{1,6}", version):
        raise ValueError("unexpected Tsubasa version")
    return f"tsubasa-{version}-linux-amd64"


def download_url(version):
    return f"https://github.com/{REPO}/releases/download/v{version}/{asset(version)}.tar.gz"


def candidate(metadata, force):
    version = upstream.tsubasa_latest(metadata)[1:]
    release = json.loads(metadata)
    if release["draft"] is not False or release["prerelease"] is not False:
        raise ValueError("not a stable release")
    name = asset(version) + ".tar.gz"
    entry, = (a for a in release["assets"] if a["name"] == name)
    if entry["browser_download_url"] != download_url(version) or entry["state"] != "uploaded":
        raise ValueError("unexpected release asset")
    digest = upstream.match(r"\Asha256:([a-f0-9]{64})\Z", entry["digest"])
    pins = {row["version"]: row["server"]["amd64"] for row in upstream.tsubasa_releases()}
    last = max(pins, key=upstream.version_key)
    if version in pins and digest != pins[version]:
        raise ValueError("upstream replaced a verified Tsubasa archive")
    if version != last and upstream.version_key(version) <= upstream.version_key(last):
        raise ValueError("latest Tsubasa release moved backwards or changed spelling")
    return version, digest, force or version != last


def extract(data, version, digest):
    if len(data) > LIMIT or hashlib.sha256(data).hexdigest() != digest:
        raise ValueError("Tsubasa archive digest mismatch")
    contents = gzip.GzipFile(fileobj=io.BytesIO(data)).read(2 * LIMIT + 1)
    if len(contents) > 2 * LIMIT:
        raise ValueError("oversized release")
    # Read one exact regular member. No paths, links, owners or modes are extracted.
    with tarfile.open(fileobj=io.BytesIO(contents), mode="r:") as archive:
        member, = (m for m in archive if m.name == asset(version) + "/tsubasa-tun")
        if not member.isfile() or member.issparse() or not 0 < member.size <= LIMIT:
            raise ValueError("invalid server binary")
        return archive.extractfile(member).read()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--force", action="store_true", help="also exercise the current verified release")
    parser.add_argument("--download", nargs=3, metavar=("VERSION", "SHA256", "PATH"))
    args = parser.parse_args()
    if args.download:
        version, digest, destination = args.download
        with urlopen(download_url(version), timeout=60) as response:
            binary = extract(response.read(LIMIT + 1), version, digest)
        path = Path(destination)
        with path.open("xb") as f:
            f.write(binary)
        path.chmod(0o700)
        return
    metadata = upstream.fetch(f"{upstream.GITHUB}{REPO}/releases/latest")
    version, digest, run = candidate(metadata, args.force)
    print(f"## [Tsubasa v{version}](https://github.com/{REPO}/releases/tag/v{version})\n")
    benchmark = upstream.tsubasa_benchmark()
    print(f"默认测速使用 Tsubasa 和 Yamabiko v{benchmark}。")
    if benchmark != version:
        print(f"v{version} 尚未加入测速配对清单。核对配套客户端、服务端和归档摘要后，"
              "更新 `tools/ruler/tsubasa-releases.json`。")
    if not run:
        print("服务端已在互通矩阵内，跳过重复构建。")
        return
    print(f"候选服务端 linux-amd64，SHA-256 `{digest}`。测试结果不会自动更新基准。")
    if "GITHUB_OUTPUT" in os.environ:
        with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as out:
            print(f"version={version}\ndigest={digest}", file=out)


if __name__ == "__main__":
    main()
