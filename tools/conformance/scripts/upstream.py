"""Read-only upstream report. Run with Python 3.11+ from any directory."""

import argparse
from collections import Counter, defaultdict
from collections.abc import Callable
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, replace
import gzip
import io
import json
import os
from pathlib import Path
import re
import tomllib
from urllib.parse import quote
from urllib.request import Request, urlopen
import xml.etree.ElementTree as ET

ROOT = Path(__file__).resolve().parents[3]
GITHUB = "https://api.github.com/repos/"
OSV = "https://api.osv.dev/v1/querybatch"
PROTOCOL = "协议基准"
BUILD = "构建依赖"
TEST = "仅测试工具"
TLS = "构建依赖 · QUIC/TLS"
LIMIT = 12 * 1024 * 1024
YAMABIKO_REVIEWED = "v314.72"


def read(path):
    return (ROOT / path).read_text(encoding="utf-8")


def match(pattern, text):
    found = re.search(pattern, text, re.MULTILINE)
    if not found:
        raise ValueError(f"missing field {pattern}")
    return found[1]


def fetch(url, payload=None):
    request = Request(url, headers={
        "User-Agent": "rivulet-upstream (https://github.com/rivuletnet/rivulet)",
        "Accept-Encoding": "gzip",
    })
    if url.startswith(GITHUB) and (token := os.getenv("GITHUB_TOKEN")):
        request.add_unredirected_header("Authorization", f"Bearer {token}")
    if payload is not None:
        request.data = json.dumps(payload).encode()
        request.add_header("Content-Type", "application/json")
    with urlopen(request, timeout=10) as response:
        if response.status != 200 or "Content-Range" in response.headers:
            raise ValueError("expected a complete response")
        raw = response.read(LIMIT + 1)
        # A bounded HTTPResponse.read can silently return a short body. Check
        # the wire length before decoding gzip or parsing a line-based index.
        length = response.headers.get("Content-Length")
        if length is not None and len(raw) != int(length):
            raise ValueError("incomplete response")
        if len(raw) > LIMIT:
            raise ValueError("oversized response")
        if response.headers.get("Content-Encoding") == "gzip":
            raw = gzip.GzipFile(fileobj=io.BytesIO(raw)).read(LIMIT + 1)
        if len(raw) > LIMIT:
            raise ValueError("oversized response")
        return raw.decode()


def version_key(version):
    return tuple(map(int, version.split("+")[0].split(".")))


def stable(versions, series=()):
    # Maven and NuGet metadata also list previews. Do not sort versions as strings.
    return max((v for v in versions if re.fullmatch(r"\d+(?:\.\d+)*(?:\+[\w.-]+)?", v)
                and version_key(v)[:len(series)] == series), key=version_key)


@dataclass(frozen=True)
class Releases:
    versions: list[str]
    series: tuple[int, ...]


@dataclass(frozen=True)
class Check:
    scope: str
    name: str
    pin: str
    url: str
    parse: Callable[[str], str | Releases]
    note: str = ""

    def link(self):
        if self.url.startswith(GITHUB):
            return self.url.replace(GITHUB, "https://github.com/").split("?")[0]
        if self.url.startswith("https://index.crates.io/"):
            return f"https://crates.io/crates/{self.url.rsplit('/', 1)[1]}"
        return self.url


def github(scope, repo, pin, label=None):
    return Check(scope, label or repo, pin, f"{GITHUB}{repo}/releases/latest",
                 lambda data: json.loads(data)["tag_name"])


def constant(text, name, function=None):
    if function:
        text = match(rf"fn {function}\([^\n]*\{{\n([\s\S]*?)^\}}", text)
    return match(rf'^[ \t]*(?:pub )?const {name}: &str = "([^"]+)";', text)


def naive():
    pins = json.loads(read("tools/conformance/naive-upstream.json"))
    repo = "klzgrad/naiveproxy"
    tag = pins["tag"]
    yield github(PROTOCOL, repo, tag)
    yield Check(PROTOCOL, "NaiveProxy · tag commit", pins["commit"],
                f"{GITHUB}{repo}/commits/{tag}", lambda data: json.loads(data)["sha"])
    url = f"{GITHUB}{repo}/releases/latest"

    def chrome(data):
        return match(r"^v(\d+\.\d+\.\d+\.\d+)-\d+$", json.loads(data)["tag_name"])

    def boringssl(data):
        latest = quote(json.loads(data)["tag_name"], safe="")
        readme = f"https://raw.githubusercontent.com/{repo}/{latest}/src/third_party/boringssl/README.chromium"
        return match(r"^Revision: ([a-f0-9]{40})$", fetch(readme))

    yield Check(PROTOCOL, "NaiveProxy · Chrome", pins["chrome"], url, chrome)
    yield Check(PROTOCOL, "NaiveProxy · BoringSSL", pins["boringssl"], url, boringssl)


def sing_box_preview(data):
    return next(r["tag_name"] for r in json.loads(data)
                if r["draft"] is False and r["prerelease"] is True)


def snell_pins(source):
    pins = match(r"SNELL_SERVERS: [^\n]+ = \[([\s\S]*?)^\];", source)
    versions = set(re.findall(r'"v([\d.]+)"', pins))
    if not versions:
        raise ValueError("missing Snell versions")
    return versions


def tsubasa_releases():
    """Both the ruler and the upstream report read this reviewed, ordered list."""
    releases = json.loads(read("tools/ruler/tsubasa-releases.json"))
    previous = ()
    for row in releases:
        version = row["version"]
        if not re.fullmatch(r"[0-9]+\.[0-9]+", version) or version_key(version) <= previous:
            raise ValueError("expected increasing Tsubasa versions")
        previous = version_key(version)
        if set(row) - {"version", "server", "yamabiko"}:
            raise ValueError("unexpected Tsubasa release fields")
        for pin in [row["server"]] + ([row["yamabiko"]] if "yamabiko" in row else []):
            if set(pin) != {"amd64", "arm64"} or not all(
                    re.fullmatch("[0-9a-f]{64}", value) for value in pin.values()):
                raise ValueError("invalid Tsubasa archive pins")
    if not any("yamabiko" in r for r in releases):
        raise ValueError("missing paired Tsubasa and Yamabiko release")
    return releases


def tsubasa_verified() -> str:
    return tsubasa_releases()[-1]["version"]


def tsubasa_benchmark() -> str:
    return next(r["version"] for r in reversed(tsubasa_releases()) if "yamabiko" in r)


def tsubasa_latest(data):
    release = json.loads(data)
    tag = release["tag_name"]
    if (release.get("draft", False) is not False or release.get("prerelease", False) is not False
            or not re.fullmatch(r"v[0-9]+\.[0-9]+", tag)):
        raise ValueError("expected a stable Tsubasa or Yamabiko release")
    return tag


def protocols():
    fixtures = read("tools/conformance/src/fetch.rs")
    ruler = read("tools/ruler/src/fetch.rs")
    tsubasa = read("tools/ruler/src/tsubasa.rs")
    # A release can change without a wire version change.
    yield Check(PROTOCOL, "Tsubasa · 协议版本",
                match(r"^const VERSION: u8 = (\d+);", read("crates/protocols/tsubasa/src/crypto.rs")),
                "https://raw.githubusercontent.com/AFK-in-RL/tsubasa/HEAD/PROTOCOL.md",
                lambda data: match(r"^# The tsubasa wire protocol, version (\d+)$", data))
    yield Check(PROTOCOL, "TrustTunnel · 协议版本",
                match(r"^//! TrustTunnel ([\d.]+) outbound", read("crates/protocols/trusttunnel/src/lib.rs")),
                "https://raw.githubusercontent.com/TrustTunnel/TrustTunnel/master/PROTOCOL.md",
                lambda data: match(r"^\*\*Version ([\d.]+)\*\*$", data))
    yield Check(PROTOCOL, "TUIC · 协议版本",
                match(r"^const CONNECT: .* = \[(\d+),", read("crates/protocols/tuic/src/wire.rs")),
                "https://raw.githubusercontent.com/tuic-protocol/tuic/master/SPEC.md",
                lambda data: str(int(match(r"^## Version\s+`(0x[0-9a-fA-F]+)`", data), 16)))
    for repo, key, function, prefix in [
        ("HyNetworks/hysteria", "HYSTERIA_TAG", None, ""),
        ("XTLS/Xray-core", "XRAY_VERSION", None, "v"),
        ("TrustTunnel/TrustTunnel", "TAG", "trusttunnel", ""),
        ("v2fly/v2ray-core", "VERSION", "v2ray", "v"),
        ("shadowsocks/shadowsocks-rust", "SHADOWSOCKS_RUST", None, ""),
        ("shadowsocks/v2ray-plugin", "V2RAY_PLUGIN", None, ""),
        ("anytls/anytls-go", "ANYTLS_VERSION", None, "v"),
    ]:
        pin = prefix + constant(fixtures, key, function)
        yield github(PROTOCOL, repo, pin)
        if key in {"HYSTERIA_TAG", "XRAY_VERSION", "SHADOWSOCKS_RUST"}:
            other = prefix + constant(ruler, key)
            if other != pin:
                yield github(TEST, repo, other, f"{repo} · ruler")
    for repo, key, function, prefix in [
        ("stunnel/static-curl", "VERSION", "curl", ""),
        ("natesales/q", "VERSION", "q", "v"),
        ("coredns/coredns", "VERSION", "coredns", "v"),
        ("juanfont/headscale", "HEADSCALE", "tailscale", "v"),
        ("klzgrad/forwardproxy", "TAG", "caddy", ""),
    ]:
        yield github(TEST, repo, prefix + constant(fixtures, key, function))

    for channel, key in [("stable", "TAILSCALE"), ("unstable", "UNSTABLE")]:
        yield Check(PROTOCOL, f"Tailscale {channel}", constant(fixtures, key, "tailscale"),
                    f"https://pkgs.tailscale.com/{channel}/?mode=json",
                    lambda data: json.loads(data)["TarballsVersion"])
    benchmark = tsubasa_benchmark()
    for repo, pin, basis in [
        ("AFK-in-RL/tsubasa", "v" + tsubasa_verified(), "服务端已验证互通"),
        ("AFK-in-RL/yamabiko", YAMABIKO_REVIEWED, "客户端已审阅发布信息"),
    ]:
        yield Check(PROTOCOL, repo, pin, f"{GITHUB}{repo}/releases/latest", tsubasa_latest,
                    f"{basis}，默认测速配对版本 `v{benchmark}`")
    tag = match(r"releases/download/(meow-[^/]+)/", tsubasa)
    yield github(TEST, "Edward-lyz/meow-rs", tag.replace("{MEOW}", constant(tsubasa, "MEOW")))
    commit = match(r"^COMMIT=([a-f0-9]{40})$", read("tools/conformance/scripts/build-obfs-server.sh"))
    yield Check(TEST, "simple-obfs", commit, f"{GITHUB}shadowsocks/simple-obfs/commits/HEAD",
                lambda data: json.loads(data)["sha"])

    for spec, repo in [("mrs", "MetaCubeX/mihomo"), ("vision", "SagerNet/sing-box")]:
        tag = match(rf"github.com/{repo}/releases/tag/(v[\d.]+)", read(f"specs/{spec}.md"))
        yield github(PROTOCOL, repo, tag, f"{repo} · {spec}")
    for source, version in [("conformance", constant(fixtures, "VERSION", "sing_box")),
                            ("ruler", constant(ruler, "SING_BOX_VERSION"))]:
        name = f"sing-box · {source}"
        if "-" in version:
            yield Check(TEST, name, "v" + version,
                        f"{GITHUB}SagerNet/sing-box/releases?per_page=10", sing_box_preview)
        else:
            yield github(TEST, "SagerNet/sing-box", "v" + version, name)
    fixtures_pins, ruler_pins = snell_pins(fixtures), snell_pins(ruler)
    for version in sorted(fixtures_pins | ruler_pins, key=version_key):
        name = "Snell"
        if version not in fixtures_pins or version not in ruler_pins:
            name += " · ruler" if version in ruler_pins else " · conformance"
        yield Check(PROTOCOL, name, version,
                    "https://kb.nssurge.com/surge-knowledge-base/release-notes/snell.md",
                    lambda data, series=version_key(version)[:1]: Releases(
                        re.findall(r"^### v([\d.]+)\s*$", data, re.MULTILINE), series))


def crate_url(name):
    name = name.lower()
    if len(name) <= 2:
        prefix = str(len(name))
    elif len(name) == 3:
        prefix = "3/" + name[0]
    else:
        prefix = name[:2] + "/" + name[2:4]
    return f"https://index.crates.io/{prefix}/{name}"


def crate_releases(data, pin):
    entries = map(json.loads, data.splitlines())
    # Cargo's default compatibility boundary is the first non-zero component.
    parts = version_key(pin)
    end = next((i + 1 for i, n in enumerate(parts) if n), len(parts))
    return Releases([entry["vers"] for entry in entries if not entry["yanked"]], parts[:end])


def cargo(packages):
    workspace = tomllib.loads(read("Cargo.toml"))
    locked = tomllib.loads(read("Cargo.lock"))["package"]
    # Match Cargo.lock's disambiguated references, e.g. quinn-udp 0.x.y.
    direct = {dep for p in locked if p["name"].startswith("rivulet-")
              for dep in p.get("dependencies", [])}
    production = set()
    for member in workspace["workspace"]["members"]:
        if member.startswith("crates/"):
            manifest = tomllib.loads(read(member + "/Cargo.toml"))
            for section in [manifest, *manifest.get("target", {}).values()]:
                for key in ("dependencies", "build-dependencies"):
                    production.update(section.get(key, {}))
    tls = {"boring", "boring-sys", "tokio-boring", "quinn", "quinn-proto", "quinn-udp",
           "rustls", "rustls-pki-types", "rustls-webpki", "ring", "h3", "h3-quinn"}
    for package in locked:
        name, version = package["name"], package["version"]
        if "source" not in package and name not in workspace["patch"]["crates-io"]:
            continue
        packages["crates.io"].add((name, version))
        if name in tls or name in direct or f"{name} {version}" in direct:
            scope = TLS if name in tls else BUILD if name in production else TEST
            yield Check(scope, name, version, crate_url(name),
                        lambda data, pin=version: crate_releases(data, pin))
    yield Check(BUILD, "Rust stable", tomllib.loads(read("rust-toolchain.toml"))["toolchain"]["channel"],
                "https://static.rust-lang.org/dist/channel-rust-stable.toml",
                lambda data: tomllib.loads(data)["pkg"]["rust"]["version"].split()[0])


def frontend(packages):
    yield Check(BUILD, "Node.js LTS · major", read("panel/.nvmrc").strip(),
                "https://nodejs.org/dist/index.json",
                lambda data: next(r["version"][1:].split(".")[0] for r in json.loads(data) if r["lts"]))
    for path, project in [("", "docs"), ("panel/", "panel")]:
        lock = json.loads(read(path + "package-lock.json"))["packages"]
        direct = set(lock[""].get("dependencies", {})) | set(lock[""].get("devDependencies", {}))
        # The docs also pin Vite via an override.
        for override in json.loads(read(path + "package.json")).get("overrides", {}).values():
            if isinstance(override, dict):
                direct.update(override)
        for key, entry in lock.items():
            if key:
                name = entry.get("name", key.rsplit("node_modules/", 1)[-1])
                packages["npm"].add((name, entry["version"]))
        for name in sorted(direct):
            pin = lock[f"node_modules/{name}"]["version"]
            scope = TEST if name in {"vitest", "jsdom", "playwright", "ws", "@types/ws"} else BUILD
            yield Check(scope, f"{project} · {name}", pin,
                        f"https://registry.npmjs.org/{quote(name, safe='@')}/latest",
                        lambda data: json.loads(data)["version"])


def android(packages):
    for line in read("tools/licenses/android.lock").splitlines():
        name, version = line.rsplit(":", 1)
        packages["Maven"].add((name, version))
    catalog = tomllib.loads(read("apps/android/gradle/libs.versions.toml"))
    modules = {"agp": "com.android.tools.build:gradle", "kotlin": "org.jetbrains.kotlin:kotlin-gradle-plugin"}
    for alias, entry in catalog["libraries"].items():
        if "version" in entry:
            modules[alias] = entry["module"]
    for alias, module in modules.items():
        key = catalog["libraries"][alias]["version"]["ref"] if alias in catalog["libraries"] else alias
        pin = catalog["versions"][key]
        packages["Maven"].add((module, pin))
        base = ("https://dl.google.com/dl/android/maven2" if module.startswith(("androidx.", "com.android."))
                else "https://repo.maven.apache.org/maven2")
        group, artifact = module.split(":")
        url = f"{base}/{group.replace('.', '/')}/{artifact}/maven-metadata.xml"
        scope = TEST if alias in {"junit", "robolectric", "coroutines-test", "androidx-test-core"} else BUILD
        yield Check(scope, f"Android · {module}", pin, url,
                    lambda data: stable(e.text for e in ET.fromstring(data).findall("versioning/versions/version")))
    wrapper = read("apps/android/gradle/wrapper/gradle-wrapper.properties")
    yield Check(BUILD, "Gradle", match(r"gradle-([\d.]+)-bin.zip", wrapper),
                "https://services.gradle.org/versions/current", lambda data: json.loads(data)["version"])


def desktop(packages):
    for project in sorted(ROOT.glob("apps/windows/*/*.csproj")):
        for ref in ET.parse(project).iter("PackageReference"):
            name, version = ref.attrib["Include"], ref.attrib["Version"]
            packages["NuGet"].add((name, version))
            yield Check(TEST if project.stem == "Tests" else BUILD, name, version,
                        f"https://api.nuget.org/v3-flatcontainer/{name.lower()}/index.json",
                        lambda data: stable(json.loads(data)["versions"]))
    if not packages["NuGet"]:
        raise ValueError("no Windows packages")
    pattern = r"wintun-([\d.]+)\.zip"
    yield Check(BUILD, "Wintun", match(pattern, read("scripts/wintun.ps1")),
                "https://www.wintun.net/", lambda data: match(pattern, data))
    version = match(r"^inno_version=([\d.]+)$", read("apps/windows/scripts/package.sh"))
    yield github(BUILD, "jrsoftware/issrc", "is-" + version.replace(".", "_"))
    version = match(r"ds-store==([\d.]+)", read("apps/macos/scripts/build-dmg.sh"))
    packages["PyPI"].add(("ds-store", version))
    yield Check(BUILD, "macOS · ds-store", version, "https://pypi.org/pypi/ds-store/json",
                lambda data: json.loads(data)["info"]["version"])


def advisories(ecosystem, batch):
    queries = [{"package": {"ecosystem": ecosystem, "name": name}, "version": version}
               for name, version in batch]
    results = json.loads(fetch(OSV, {"queries": queries}))["results"]
    if not isinstance(results, list) or len(results) != len(batch):
        raise ValueError("incomplete OSV batch")
    hits, incomplete = [], []
    for (name, version), result in zip(batch, results):
        # Keep confirmed IDs even when the item has more pages.
        # Do not print the pagination token or untrusted response text.
        package = f"{ecosystem} · `{name} {version}`"
        if not isinstance(result, dict) or not isinstance(result.get("vulns", []), list):
            incomplete.append(f"{package} · 响应格式异常")
            continue
        if "next_page_token" in result:
            incomplete.append(f"{package} · 后续分页未查询")
        elif result.keys() - {"vulns"}:
            incomplete.append(f"{package} · 响应格式异常")
        for item in result.get("vulns", []):
            ident = item.get("id") if isinstance(item, dict) else None
            if not isinstance(ident, str) or not re.fullmatch(r"[A-Za-z0-9:_.-]+", ident):
                incomplete.append(f"{package} · 公告编号异常")
                continue
            hits.append(f"- {package} [{ident}](https://osv.dev/vulnerability/{ident})")
    return hits, incomplete


def error(exc):
    # Upstream response bodies and arbitrary error text do not belong in Markdown.
    return f"HTTP {exc.code}" if hasattr(exc, "code") else type(exc).__name__


def comparison(check, latest):
    if not re.fullmatch(r"[a-zA-Z0-9.+_/-]{1,128}", latest):
        raise ValueError("invalid version")
    if latest == check.pin:
        status = "一致"
    elif check.scope in (PROTOCOL, TLS) or major_changed(check.pin, latest):
        status = "重大差异"
    else:
        status = "差异"
    return status, check, latest


def compare(group):
    url, checks = group
    rows = []
    try:
        data = fetch(url)
    except Exception as exc:
        return [("请求失败", check, error(exc)) for check in checks]
    for check in checks:
        try:
            latest = check.parse(data)
            if isinstance(latest, Releases):
                # The highest pinned series normally covers the overall latest.
                # Add a separate row when a newer series appears.
                if check is max(checks, key=lambda c: version_key(c.pin)):
                    newest = stable(latest.versions)
                    if version_key(newest)[:len(latest.series)] > latest.series:
                        overall = replace(check, name=check.name + " · 全部系列")
                        rows.append(comparison(overall, newest))
                latest = stable(latest.versions, latest.series)
            rows.append(comparison(check, latest))
        except Exception as exc:
            rows.append(("检查失败", check, error(exc)))
    return rows


def major_changed(pin, latest):
    pattern = r"is-(\d+)_" if pin.startswith("is-") else r"v?(\d+)\b"
    before, after = re.match(pattern, pin), re.match(pattern, latest)
    return bool(before and after and before[1] != after[1])


def report(checks, packages):
    groups = defaultdict(list)
    for check in checks:
        groups[check.url].append(check)
    with ThreadPoolExecutor(max_workers=4) as pool:
        rows = [row for results in pool.map(compare, groups.items()) for row in results]
    counts = Counter(status for status, _, _ in rows)
    failed = counts["检查失败"] + counts["请求失败"]
    print("# 上游与依赖检查\n")
    print(f"版本已检查 {len(rows) - failed} 项，重大差异 {counts['重大差异']} 项，"
          f"其他差异 {counts['差异']} 项，一致 {counts['一致']} 项，失败 {failed} 项。")
    print("协议基准、QUIC/TLS 或主版本变化列为重大差异。差异不代表应升级或存在漏洞。")
    print("Xray 覆盖 VLESS、REALITY、Vision、Trojan 和 MASQUE 的互通基准。"
          "协议版本取公开规格，发布版本取上游元数据。")
    print("NaiveProxy 可用 `rivulet-conformance upstream check` 和 `upstream compare` 进一步核对。\n")
    print("## [OSV 安全公告](https://osv.dev/)\n")
    print("按锁定版本或声明版本匹配。含测试工具和传递依赖，带本地补丁的包按原始版本查询，命中需人工复核。\n")
    for ecosystem, versions in sorted(packages.items()):
        ordered = sorted(versions)
        for start in range(0, len(ordered), 250):
            batch = ordered[start:start + 250]
            label = f"{ecosystem} 第 {start + 1}–{start + len(batch)} 项"
            try:
                hits, incomplete = advisories(ecosystem, batch)
            except Exception as exc:
                print(f"- **请求或解析失败** · {label} · {error(exc)}")
                failed += 1
            else:
                if incomplete:
                    failed += 1
                    print(f"- **检查未完成** · {label}")
                    for problem in incomplete:
                        print(f"  - {problem}")
                else:
                    print(f"- 已检查 {label}，命中 {len(hits)} 条")
                for hit in hits:
                    print("  " + hit)
    for status in ["请求失败", "检查失败", "重大差异", "差异", "一致"]:
        if not counts[status]:
            continue
        print(f"\n## {status}\n")
        print("|用途|来源|本地|上游或错误|\n|---|---|---|---|")
        for result, check, value in rows:
            if result == status:
                note = f" · {check.note}" if check.note else ""
                print(f"|{check.scope}|[{check.name}]({check.link()}){note}|`{check.pin}`|`{value}`|")
    print("\n## 跳过\n")
    print("- 一般传递依赖仅查询公告。Apple 无外部 Swift 包锁文件，Windows 仅查询直接引用。")
    print("- 公告查询限上述包生态，不包含系统库、工具链和协议测试二进制。WireGuard 无独立版本锁定。")
    print("- 元数据检查不运行协议程序，不验证互通、补丁适用性或安全公告的实际影响。")
    return int(bool(failed))


def inventory(*, critical_only=False):
    packages = defaultdict(set)
    checks = [*naive(), *protocols(), *cargo(packages), *frontend(packages),
              *android(packages), *desktop(packages)]
    if critical_only:
        checks = [check for check in checks if check.scope in (PROTOCOL, TLS)]
    return checks, packages


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--critical-only", action="store_true",
                        help="compare only protocol and QUIC/TLS versions, keeping all advisory queries")
    options = parser.parse_args()
    checks, packages = inventory(critical_only=options.critical_only)
    if options.critical_only:
        print("本次仅对比协议基准和 QUIC/TLS 版本，安全公告仍覆盖所有已登记的依赖。\n")
    raise SystemExit(report(checks, packages))
