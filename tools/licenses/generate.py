"""From the workspace root: python3 tools/licenses/generate.py [--write]."""
import collections
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import xml.etree.ElementTree as ET

here = Path("tools/licenses")
out = here / "generated"
policy = json.loads((here / "policy.json").read_text())
driver = Path("third_party/wintun/amd64/wintun.dll")
if driver.exists() and hashlib.sha256(driver.read_bytes()).hexdigest() != policy["wintun_0.14.1"]:
    sys.exit("Review Wintun prebuilt binary and distribution terms")

for lock in ("package-lock.json", "panel/package-lock.json"):
    for path, entry in json.loads(Path(lock).read_text())["packages"].items():
        if not path:
            continue
        license_id = entry.get("license")
        if license_id == "MPL-2.0" and path.split("/")[-1].split("-")[0] == "lightningcss":
            continue  # Build tool only. The browser bundle has a separate policy.
        if license_id not in policy["npm"]:
            sys.exit(f"Review {lock} {path}: {license_id}")

# Apple currently uses only local targets. A new package needs a reviewed
# inventory and a way to ship its terms on both Apple platforms.
if re.search(r"\.package\s*\(", Path("apps/macos/Package.swift").read_text()) or re.search(
        r"^\s+url:", Path("apps/ios/project.yml").read_text(), re.M):
    sys.exit("Review external Swift package licenses")
for project in ("App", "Core"):
    root = ET.parse(f"apps/windows/{project}/{project}.csproj")
    for package in root.iter("PackageReference"):
        key = f"{package.get('Include')}/{package.get('Version')}"
        if key not in policy["nuget"]:
            sys.exit(f"Review NuGet license for {key}")

targets = {
    "linux": "x86_64-unknown-linux-gnu",
    "macos": "aarch64-apple-darwin",
    "windows": "x86_64-pc-windows-msvc",
    "android": "aarch64-linux-android",
    "ios": "aarch64-apple-ios",
}
mobile = {"android", "ios"}
desktop = targets.keys() - mobile
registry = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo")) / "registry/src"
graph = collections.defaultdict(set)
for platform, triple in targets.items():
    package = "rivulet-embed" if platform in mobile else "rivulet-cli"
    tree = subprocess.check_output([
        "cargo", "tree", "--locked", "--target", triple, "-p", package,
        "-e", "normal,no-proc-macro", "--prefix", "none", "-f", "{p}|{l}|{r}",
    ], text=True)
    if not tree.strip():
        sys.exit(f"Missing Cargo graph for {triple}")
    for line in tree.splitlines():
        package_id, expression, repo = line.removesuffix(" (*)").split("|")
        name, version, *path = package_id.split()
        if path and name.startswith("rivulet-"):
            continue
        graph[name, version[1:], expression, repo.removesuffix(".git")].add(platform)

entries = collections.defaultdict(list)
terms = collections.defaultdict(set)


def add(platforms, name, version, license_id, body, copyright="", source="", group=""):
    if group != "Rivulet":
        body = "\n".join(line.rstrip() for line in body.strip().splitlines())
    start = body.find("Permission is hereby granted")
    if 0 < start < 600 and not body.startswith("/*"):
        copyright = (copyright + "\n" + body[:start].strip()).strip()
        body = body[start:]
    if not body:
        sys.exit(f"Missing license: {name}")
    terms[body].update(platforms)
    entries[frozenset(platforms)].append(dict(
        group=group or name, name=name, version=version, license=license_id,
        copyright=copyright, source=source, body=body,
    ))


def display(spdx):
    return {"Apache-2.0": "Apache 2.0", "MPL-2.0": "MPL 2.0", "Unicode-3.0": "Unicode 3.0",
            "BSD-3-Clause": "BSD 3-Clause", "CC0-1.0": "CC0"}.get(spdx, spdx)


# Use repository identities, not name prefixes (e.g. tokio-boring is not Tokio).
repos = collections.defaultdict(set)
for name, _, _, repo in graph:
    if repo:
        repos[repo].add(name)


def family(name, repo):
    if name in {"core-foundation", "core-foundation-sys"}:
        return "core-foundation"
    if name in policy["mpl"]:
        return "UniFFI"
    if "/RustCrypto/" in repo:
        return "RustCrypto"
    if repo and len(repos[repo]) > 1:
        return repo.rstrip("/").split("/")[-1]
    return name


def read(path):
    return Path(path).read_text(encoding="utf-8-sig").strip()


apache = read("third_party/quinn-proto/LICENSE-APACHE")
mpl = read(here / "texts/MPL-2.0")
for (name, version, expression, repo), platforms in sorted(graph.items()):
    folder = Path("third_party") / name
    if not folder.is_dir():
        folder = next(registry.glob(f"*/{name}-{version}"))
    choices = re.split(r"\s+OR\s+|\s*/\s*", expression) if " AND " not in expression else [expression]
    allowed = set(policy["rust"]).intersection(choices)
    if name in policy["mpl"] and expression == "MPL-2.0":
        allowed.add(expression)
    if not allowed:
        sys.exit(f"Review {name} {version}: {expression}")
    license_id = "Apache-2.0" if "Apache-2.0" in allowed else sorted(allowed)[0]
    if name == "brotli-decompressor" and "BSD-3-Clause" in allowed:
        license_id = "BSD-3-Clause"
    group = family(name, repo)
    source = f"https://crates.io/crates/{name}/{version}"
    credit = "Modified by Rivulet contributors" if name in ("boring-sys", "quinn-proto") else ""
    if license_id == "MPL-2.0":
        source = f"https://crates.io/api/v1/crates/{name}/{version}/download"
        body = mpl
    elif license_id == "Apache-2.0":
        body = apache
        for grant in sorted(folder.glob("LICENSE-MIT*")):
            for line in read(grant).splitlines():
                if re.match(r"copyright (?:\(c\) |© )?\d", line, re.I):
                    credit = (credit + "\n" + line).strip()
    elif name == "alloc-stdlib":
        body = read(next(registry.glob("*/alloc-no-stdlib-3.0.0/LICENSE")))
    elif name == "qrcodegen":
        body = read(folder / "src/lib.rs").split("*/", 1)[0] + "*/"
    else:
        files = sorted(f for f in folder.iterdir() if re.fullmatch(
            r"LICENSE(?:-MIT)?(?:\.md|\.txt)?", f.name, re.I))
        if not files:
            sys.exit(f"No grant for {name}")
        body = read(files[0])
    selected = "MIT" if " AND " in license_id else display(license_id)
    add(platforms, name, version, selected, body, credit, source, group)
    extras = list(folder.glob("NOTICE*")) + list(folder.glob("COPYRIGHT*"))
    extras += list(folder.glob("LICENSE-THIRD-PARTY*"))
    if name == "encoding_rs":
        extras.append(folder / "LICENSE-WHATWG")
    if name == "unicode-ident":
        extras.append(folder / "LICENSE-UNICODE")
    if name == "granit-parser":
        extras += [folder / "LICENSE", *folder.glob(".licenses/*-MIT")]
    for extra in sorted(extras):
        extra_license = {"LICENSE-WHATWG": "BSD 3-Clause", "LICENSE-UNICODE": "Unicode 3.0"}.get(extra.name, selected)
        add(platforms, name, version, extra_license, read(extra), source=source, group=group)

all_os = set(targets)
version = re.search(r'^version = "([^"]+)"', read("Cargo.toml"), re.M)[1]
project_license = "GPL-3.0-or-later"
if hashlib.sha256(Path("LICENSE").read_bytes().replace(b"\r\n", b"\n")).hexdigest() != (
        "3972dc9744f6499f0f9b2dbf76696f2ae7ad8af9b23dde66d6af86c9dfb36986"):
    sys.exit("Expected the unmodified GNU GPL version 3 text")
if ET.parse("apps/windows/Directory.Build.props").findtext(".//PackageLicenseExpression") != project_license:
    sys.exit("Check Windows package license")
if f'license = "{project_license}"' not in read("Cargo.toml"):
    sys.exit("Check workspace license")
for prefix in ("", "panel/"):
    if (json.loads(read(prefix + "package.json"))["license"] != project_license or
            json.loads(read(prefix + "package-lock.json"))["packages"][""]["license"] != project_license):
        sys.exit("Check npm project license")
source_file = Path("SOURCE.txt")
url = read(source_file) if source_file.exists() else ""
project_files = {Path(file).read_text(encoding="utf-8").rstrip("\n"): file + ".txt" for file in ("LICENSE", "EXCEPTION", "BRANDING")}
for body, file in project_files.items():
    main = file == "LICENSE.txt"
    add(all_os, "Rivulet" if main else file[:-4], version, project_license, body,
        "Copyright (c) 2026 Rivulet contributors" if main else "", url if main else "", "Rivulet")
rust_version = re.search(r'channel = "([^"]+)"', read("rust-toolchain.toml"))[1]
add(all_os, "Rust", rust_version, "Apache 2.0", apache, "The Rust Project Contributors",
    f"https://github.com/rust-lang/rust/tree/{rust_version}/library")
boring = read("third_party/boring-sys/deps/boringssl/LICENSE").split("Licenses for support code")[0]
if boring.split() != apache.split():
    sys.exit("Review BoringSSL license changes")
add(all_os, "BoringSSL", "boring-sys 5.6.0", "Apache 2.0", apache, "Modified by Rivulet contributors",
    "https://crates.io/crates/boring-sys/5.6.0")
add(all_os, "Google BBR min/max", "2017", "BSD 3-Clause", read(here / "texts/Google-BSD"),
    source="https://groups.google.com/g/bbr-dev/c/3RTgkzi5ZD8")
add(all_os, "BLAKE3 reference", "1.8.8", "CC0", read("third_party/blake3-reference/LICENSE_CC0"),
    "Modified by Rivulet contributors", "https://github.com/BLAKE3-team/BLAKE3/tree/1.8.8", "blake3")
add(all_os, "Tailscale", "Taildrop", "BSD 3-Clause", read(here / "texts/Tailscale"),
    source="https://github.com/tailscale/tailscale")
add(all_os, "wireguard-go", "2017–2023", "MIT", read(here / "texts/wireguard-go"),
    "Copyright (C) 2017-2023 WireGuard LLC", "https://git.zx2c4.com/wireguard-go/")
psl = "crates/route/src/data/public_suffix.rs"
tag = read(psl).split()[4]
add(all_os, "Public Suffix List", tag, "MPL 2.0", mpl,
    f"Chromium / naiveproxy · Rivulet · {psl}",
    f"https://github.com/klzgrad/naiveproxy/blob/{tag}/src/net/base/registry_controlled_domains/effective_tld_names.dat")
add(all_os, "Chromium", tag, "BSD 3-Clause", read(here / "texts/Chromium"),
    "Root store and blocklist", f"https://github.com/klzgrad/naiveproxy/tree/{tag}")
sites = read("crates/engine/src/data/sites.txt").splitlines()
commits = re.findall(r"commit ([0-9a-f]+)", "\n".join(sites[:29]))
add(all_os, "domain-list-community", commits[0][:10], "MIT", "\n".join(s[2:] for s in sites[4:25]),
    source=f"https://github.com/v2fly/domain-list-community/tree/{commits[0]}")
add(all_os, "Chrome UX Report", re.search(r"of (\d+)", sites[26])[1], "CC BY 4.0", read(here / "texts/CC-BY-4.0"),
    "Google · Filtered and combined by Rivulet contributors.", f"https://github.com/zakird/crux-top-lists/tree/{commits[1]}")
add({"windows"}, "Wintun", "0.14.1", "Wintun", read("third_party/wintun/LICENSE.txt"),
    "Copyright WireGuard LLC", "https://www.wintun.net/builds/wintun-0.14.1.zip")
add({"android"}, "libffi", "JNA 5.19.1", "MIT", read(here / "texts/libffi"), source="https://github.com/libffi/libffi")
add({"android"}, "LiquidBottomTabs", "28df770f", "Apache 2.0", apache, "Copyright 2025 Kyant · Modified by Rivulet contributors",
    "https://github.com/Kyant0/AndroidLiquidGlass/tree/28df770f", "AndroidLiquidGlass")
for package in read(here / "android.lock").splitlines():
    org, name, version = package.split(":")
    group = name.removesuffix("-android")
    if org.startswith("androidx."):
        group = "Jetpack Compose" if org.startswith("androidx.compose.") else "AndroidX"
    if org == "org.jetbrains.kotlinx":
        group = "Kotlin Coroutines" if "coroutines" in name else "Kotlin Serialization"
    if org.startswith("org.jetbrains.compose"):
        group = "Compose Multiplatform"
    if org == "io.github.kyant0":
        group = "AndroidLiquidGlass"
    add({"android"}, f"{org}:{name}", version, "Apache 2.0", apache,
        source=f"https://maven.google.com/web/index.html#{org}:{name}:{version}" if org.startswith("androidx.")
        else f"https://central.sonatype.com/artifact/{org}/{name}/{version}", group=group)


def parts(platforms):
    if platforms == all_os:
        return ["common"]
    if platforms == desktop:
        return ["desktop"]
    if platforms == mobile:
        return ["mobile"]
    return sorted(platforms)


expected = {}
refs = {}
next_notice = 0
for body, platforms in terms.items():
    ref = project_files.get(body)
    if not ref:
        ref = f"notice-{next_notice}.txt"
        next_notice += 1
    refs[body] = ref
    for part in parts(platforms):
        expected[out / part / ref] = body + "\n"
indexes = collections.defaultdict(list)
for platforms, rows in entries.items():
    for row in rows:
        row["body"] = refs[row["body"]]
    for part in parts(platforms):
        indexes[part].extend(rows)
for part, rows in indexes.items():
    expected[out / part / f"{part}.json"] = json.dumps(rows, ensure_ascii=False, indent=2) + "\n"

for path, data in expected.items():
    if "--write" in sys.argv:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(data, encoding="utf-8")
    elif not path.exists() or path.read_text(encoding="utf-8") != data:
        sys.exit(f"Stale {path}. Run python3 tools/licenses/generate.py --write")
for stale in set(out.glob("*/*")) - expected.keys():
    if "--write" in sys.argv and stale.suffix in (".txt", ".json"):
        stale.unlink()
    else:
        sys.exit(f"Unexpected generated license file: {stale}")
print("License inventory:", {k: sum(k in oses for oses in graph.values()) for k in targets})
