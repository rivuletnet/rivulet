"""Read-only upstream report. Run with Python 3.11+ from any directory."""

import argparse
from collections import Counter, defaultdict
from collections.abc import Callable
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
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
        raw = response.read(LIMIT + 1)
        if len(raw) > LIMIT:
            raise ValueError("oversized response")
        if response.headers.get("Content-Encoding") == "gzip":
            raw = gzip.GzipFile(fileobj=io.BytesIO(raw)).read(LIMIT + 1)
        if len(raw) > LIMIT:
            raise ValueError("oversized response")
        return raw.decode()


def stable(versions):
    # Maven and NuGet metadata also list previews. Do not sort versions as strings.
    def key(version):
        return tuple(map(int, version.split("+")[0].split(".")))

    return max((v for v in versions if re.fullmatch(r"\d+(?:\.\d+)*(?:\+[\w.-]+)?", v)), key=key)


@dataclass(frozen=True)
class Check:
    scope: str
    name: str
    pin: str
    url: str
    parse: Callable[[str], str]

    def link(self):
        if self.url.startswith(GITHUB):
            return self.url.replace(GITHUB, "https://github.com/").split("?")[0]
        if self.url.startswith("https://index.crates.io/"):
            return f"https://crates.io/crates/{self.name}"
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
    for repo in ("AFK-in-RL/tsubasa", "AFK-in-RL/yamabiko"):
        yield github(PROTOCOL, repo, "v" + constant(tsubasa, "VERSION"))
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
        # The fixtures intentionally follow previews, unlike the Vision spec.
        yield Check(TEST, f"sing-box · {source}", "v" + version,
                    f"{GITHUB}SagerNet/sing-box/releases?per_page=10",
                    lambda data: next(r["tag_name"] for r in json.loads(data) if not r["draft"]))
    pins = match(r"SNELL_SERVERS: [^\n]+ = \[([\s\S]*?)^\];", fixtures)
    versions = re.findall(r'"v([\d.]+)"', pins)
    latest = stable(versions)
    for version in versions:
        # Also notice a new major and updates to older supported series.
        series = "" if version == latest else version.split(".")[0] + "."
        yield Check(PROTOCOL, "Snell", version,
                    "https://kb.nssurge.com/surge-knowledge-base/release-notes/snell.md",
                    lambda data, prefix=series: stable(v for v in re.findall(
                        r"^### v([\d.]+)\s*$", data, re.MULTILINE) if v.startswith(prefix)))


def crate_url(name):
    name = name.lower()
    if len(name) <= 2:
        prefix = str(len(name))
    elif len(name) == 3:
        prefix = "3/" + name[0]
    else:
        prefix = name[:2] + "/" + name[2:4]
    return f"https://index.crates.io/{prefix}/{name}"


def crate_version(data):
    entries = map(json.loads, data.splitlines())
    return stable(entry["vers"] for entry in entries if not entry["yanked"])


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
            yield Check(scope, name, version, crate_url(name), crate_version)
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
    hits = []
    for (name, version), result in zip(batch, results):
        # An empty object means no match. Never count a partial page as clean.
        if (not isinstance(result, dict) or result.keys() - {"vulns"}
                or not isinstance(result.get("vulns", []), list)):
            raise ValueError("invalid or paginated OSV result")
        for item in result.get("vulns", []):
            ident = item["id"]
            if not re.fullmatch(r"[A-Za-z0-9:_.-]+", ident):
                raise ValueError("invalid OSV identifier")
            hits.append(f"- {ecosystem} · `{name} {version}` [{ident}](https://osv.dev/vulnerability/{ident})")
    return hits


def error(exc):
    # Upstream response bodies and arbitrary error text do not belong in Markdown.
    return f"HTTP {exc.code}" if hasattr(exc, "code") else type(exc).__name__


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
            if not re.fullmatch(r"[a-zA-Z0-9.+_/-]{1,128}", latest):
                raise ValueError("invalid version")
            if latest == check.pin:
                status = "一致"
            elif check.scope in (PROTOCOL, TLS) or major_changed(check.pin, latest):
                status = "重大差异"
            else:
                status = "差异"
            rows.append((status, check, latest))
        except Exception as exc:
            rows.append(("检查失败", check, error(exc)))
    return rows


def major_changed(pin, latest):
    before = re.match(r"v?(\d+)\b", pin)
    after = re.match(r"v?(\d+)\b", latest)
    return before and after and before[1] != after[1]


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
                hits = advisories(ecosystem, batch)
            except Exception as exc:
                print(f"- **请求或解析失败** · {label} · {error(exc)}")
                failed += 1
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
                print(f"|{check.scope}|[{check.name}]({check.link()})|`{check.pin}`|`{value}`|")
    print("\n## 跳过\n")
    print("- 一般传递依赖仅查询公告。Apple 无外部 Swift 包锁文件，Windows 仅查询直接引用。")
    print("- 公告查询限上述包生态，不包含系统库、工具链和协议测试二进制。WireGuard 无独立版本锁定。")
    print("- 未下载或运行协议二进制，未验证互通、补丁适用性或安全公告的实际影响。")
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
