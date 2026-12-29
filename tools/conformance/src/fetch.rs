use std::os::unix::fs::PermissionsExt;
use std::{
    env::consts,
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use crate::{Result, upstream::sha256_file};
use std::sync::OnceLock;

/// Directory for verified upstream executables and archives.
pub const FIXTURES: &str = "target/conformance/fixtures";

/// Installs the pinned upstream oracles.
pub fn fetch() -> Result<()> {
    naive()?;
    sing_box()?;
    caddy()?;
    snell()?;
    shadowsocks_rust()?;
    v2ray_plugin()?;
    v2ray()?;
    anytls_server()?;
    tailscale(true)?;
    tunnels()?;
    hysteria()?;
    curl_and_dns()
}

/// The programs the end-to-end tests of the inbounds and DNS run against
/// (`e2e/tests/clients.rs` and `e2e/tests/dns_peers.rs`): curl, sing-box
/// and Xray as proxy clients, q as DNS client, CoreDNS as DNS server.
pub fn clients() -> Result<()> {
    sing_box()?;
    xray()?;
    curl_and_dns()
}

fn curl_and_dns() -> Result<()> {
    curl()?;
    q()?;
    coredns()
}

/// curl, statically linked, from the static-curl builds.
fn curl() -> Result<()> {
    const VERSION: &str = "8.24.0";
    let (platform, digest) = match (consts::OS, consts::ARCH) {
        ("linux", "x86_64") => (
            "linux-x86_64-musl",
            "baedef270fcafd7aa5cbf45a53848ac50d8ad26478a205bc1eb5c0c79155b7a6",
        ),
        ("linux", "aarch64") => (
            "linux-aarch64-musl",
            "1ff775b469c890c308c60aa00ce4f1cd418540087ec505ddf3b918515b9c1fe0",
        ),
        ("macos", "aarch64") => (
            "macos-arm64",
            "b717e1d59d015e8345356223b08b2ddb83efcc06598d7a51ed3b3918c43b4a6c",
        ),
        ("macos", "x86_64") => (
            "macos-x86_64",
            "a203956475a94e4ab1147bde874902268a35f5d34a511f3ae02e98d594461b12",
        ),
        _ => return Err("no pinned curl for this platform".into()),
    };
    let url = format!(
        "https://github.com/stunnel/static-curl/releases/download/{VERSION}/curl-{platform}-{VERSION}.tar.xz"
    );
    install("curl", &url, digest)?;
    println!("Verified curl {VERSION} ({platform})");
    Ok(())
}

/// q, a DNS client.
fn q() -> Result<()> {
    const VERSION: &str = "0.19.12";
    let (platform, digest) = match (consts::OS, consts::ARCH) {
        ("linux", "x86_64") => (
            "linux_amd64",
            "4adfaa55594a68d8aec60348aaa6345d5232701a1c05ac144ad3fd12dc291f7a",
        ),
        ("linux", "aarch64") => (
            "linux_arm64",
            "ac7de2a6aef215789eb077d55c3ada001e2a0c4f858fc8492e95820d8f499ef5",
        ),
        ("macos", "aarch64") => (
            "darwin_arm64",
            "4ac106c317d96199c9b684b1093d7ed0e5bc4e008081cd86d3f017826b437faa",
        ),
        ("macos", "x86_64") => (
            "darwin_amd64",
            "ddab1798213840510556558d5f7e66fe66dd2b239bc7cd4c3d5fc5b916b6ec15",
        ),
        _ => return Err("no pinned q for this platform".into()),
    };
    let url = format!(
        "https://github.com/natesales/q/releases/download/v{VERSION}/q_{VERSION}_{platform}.tar.gz"
    );
    install("q", &url, digest)?;
    println!("Verified q {VERSION} ({platform})");
    Ok(())
}

/// CoreDNS, serving DNS over UDP, TCP, TLS and HTTPS.
fn coredns() -> Result<()> {
    const VERSION: &str = "1.15.0";
    let (platform, digest) = match (consts::OS, consts::ARCH) {
        ("linux", "x86_64") => (
            "linux_amd64",
            "2495c5b8f3fab6d0a336c397f1227b75406d86e6ec7125744a29df9e936ab8cd",
        ),
        ("linux", "aarch64") => (
            "linux_arm64",
            "73a5bf107c9791d57741ccd59ad138ab00bcd5bb3f62e2e28c999f5c047334a4",
        ),
        ("macos", "aarch64") => (
            "darwin_arm64",
            "fd2836620676aa0c86f003e4ac7eebe0caa89eba6b0ca9ee82242ec39237eb4c",
        ),
        ("macos", "x86_64") => (
            "darwin_amd64",
            "bfafe4fb4dceefee74473b48db74cc449a46036af938c9cf5bc2b292a331dade",
        ),
        _ => return Err("no pinned CoreDNS for this platform".into()),
    };
    let url = format!(
        "https://github.com/coredns/coredns/releases/download/v{VERSION}/coredns_{VERSION}_{platform}.tgz"
    );
    install("coredns", &url, digest)?;
    println!("Verified CoreDNS {VERSION} ({platform})");
    Ok(())
}

/// Hysteria's pinned official server release, including the release tag prefix.
pub const HYSTERIA_TAG: &str = "app/v2.14.0";

/// Path to the verified Hysteria executable.
pub fn hysteria_binary() -> PathBuf {
    Path::new(FIXTURES).join("hysteria")
}

/// Installs an official release binary only after checking its published digest.
pub fn hysteria() -> Result<()> {
    let (platform, digest) = match (consts::OS, consts::ARCH) {
        ("linux", "x86_64") => (
            "linux-amd64",
            "fc25edff9948708cb00a4ff01f3bccde677660aca050133bb1ad46c6860362d2",
        ),
        ("linux", "aarch64") => (
            "linux-arm64",
            "e7c52241299fe85aba11e9d36e85d8d88ddbb5799ac0e33d272219d20e313bab",
        ),
        ("macos", "aarch64") => (
            "darwin-arm64",
            "c68aa6677f15e572f997b346bcdf193b45a9dc9071b7e9555efffc8694c5ec05",
        ),
        ("macos", "x86_64") => (
            "darwin-amd64",
            "37a3ef3649b5a8fd24799b285d413b1d38afa71e2c4c1d564efe3c3b65880efe",
        ),
        _ => {
            println!("Skipped Hysteria: no pinned release for this platform");
            return Ok(());
        }
    };
    let url = format!(
        "https://github.com/HyNetworks/hysteria/releases/download/{HYSTERIA_TAG}/hysteria-{platform}"
    );
    let binary = download(&url, digest, "bin")?;
    fs::create_dir_all(FIXTURES)?;
    let tmp = tempfile::NamedTempFile::new_in(FIXTURES)?;
    fs::copy(binary, tmp.path())?;
    fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o755))?;
    tmp.persist(hysteria_binary())?;
    println!("Verified Hysteria {HYSTERIA_TAG} ({platform})");
    Ok(())
}

/// Installs only the two server binaries required by `tunnels`.
pub fn tunnels() -> Result<()> {
    xray()?;
    trusttunnel()
}

/// The endpoint used by the HTTP/2 and HTTP/3 TrustTunnel checks.
pub fn trusttunnel_binary() -> PathBuf {
    Path::new(FIXTURES).join("trusttunnel_endpoint")
}

fn trusttunnel() -> Result<()> {
    const TAG: &str = "v1.3.1";
    let (platform, digest) = match (consts::OS, consts::ARCH) {
        ("linux", "x86_64") => (
            "linux-x86_64",
            "29fd330eafab37eb8ab668dcbd57aa8f99b46e26b268e5dc9b416a483fadca97",
        ),
        ("linux", "aarch64") => (
            "linux-aarch64",
            "b82795893d50ea1ffe92fe5712d14282a024e87ee968cca25afdc4cb0aae6238",
        ),
        ("macos", "aarch64" | "x86_64") => (
            "macos-universal",
            "d99f7ec8f363835469e658c2120e9b17190928bb525093504592896c1756f652",
        ),
        _ => {
            println!("Skipped TrustTunnel: no pinned release for this platform");
            return Ok(());
        }
    };
    let url = format!(
        "https://github.com/TrustTunnel/TrustTunnel/releases/download/{TAG}/trusttunnel-{TAG}-{platform}.tar.gz"
    );
    install("trusttunnel_endpoint", &url, digest)?;
    println!("Verified TrustTunnel {TAG} ({platform})");
    Ok(())
}

/// The pinned Xray-core release (MPL-2.0), the server of the transport-only
/// scenarios (`transport`).
pub const XRAY_VERSION: &str = "26.11.9";

/// The installed Xray executable.
pub fn xray_binary() -> PathBuf {
    Path::new(FIXTURES).join("xray")
}

/// Installs Xray-core after verifying the release archive's digest (the
/// one GitHub records for the asset).
fn xray() -> Result<()> {
    let (asset, digest) = match (consts::OS, consts::ARCH) {
        ("linux", "x86_64") => (
            "Xray-linux-64.zip",
            "b651f7e1d9966ee2c1b1ee1bf8b52c72771824d3065dce96bbc8bcc19ed95f82",
        ),
        ("linux", "aarch64") => (
            "Xray-linux-arm64-v8a.zip",
            "64ed6858982a7f5eb85d88b811089063bd4f17561f4c8f44e0f1dc8e6f6430be",
        ),
        ("macos", "aarch64") => (
            "Xray-macos-arm64-v8a.zip",
            "233f0c66681cd0726f81a6b2b6ed6a5710869e312047b522e46ed53035bebd26",
        ),
        _ => {
            println!("Skipped Xray: no pinned release for this platform");
            return Ok(());
        }
    };
    let url =
        format!("https://github.com/XTLS/Xray-core/releases/download/v{XRAY_VERSION}/{asset}");
    let archive = download(&url, digest, "zip")?;
    let executable = zip_member(&fs::read(archive)?, "xray")?;
    fs::create_dir_all(FIXTURES)?;
    let tmp = tempfile::NamedTempFile::new_in(FIXTURES)?;
    fs::write(tmp.path(), executable)?;
    fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o755))?;
    tmp.persist(xray_binary())?;
    println!("Verified Xray {XRAY_VERSION} ({asset})");
    Ok(())
}

/// Path to the verified V2Ray executable.
pub fn v2ray_binary() -> PathBuf {
    Path::new(FIXTURES).join("v2ray")
}

/// Installs V2Fly's V2Ray (MIT) by the digest published with the release.
pub fn v2ray() -> Result<()> {
    const VERSION: &str = "5.53.0";
    let (platform, digest) = match (consts::OS, consts::ARCH) {
        ("linux", "x86_64") => (
            "linux-64",
            "6bbb8aee65a57d0b12599b4b7c842b3ad0daca4436e661d94015c447cb31b4fa",
        ),
        ("linux", "aarch64") => (
            "linux-arm64-v8a",
            "2bda03a3d6b93122cb418504dc1c9ada10f99ae6be58a1fcc4a5ca1a01e12a30",
        ),
        ("macos", "aarch64") => (
            "macos-arm64-v8a",
            "75d0b4bf571b33aff8fb3eacb4a7ff16061a2d227503d75c5247852ef0958b15",
        ),
        ("macos", "x86_64") => (
            "macos-64",
            "73e907f20355a6be16e4090c5c3693404f0c56b48a00111160cfafc874e1f317",
        ),
        _ => return Err("no pinned V2Ray for this platform".into()),
    };
    let url = format!(
        "https://github.com/v2fly/v2ray-core/releases/download/v{VERSION}/v2ray-{platform}.zip"
    );
    let archive = download(&url, digest, "zip")?;
    let executable = zip_member(&fs::read(archive)?, "v2ray")?;
    fs::create_dir_all(FIXTURES)?;
    let tmp = tempfile::NamedTempFile::new_in(FIXTURES)?;
    fs::write(tmp.path(), executable)?;
    fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o755))?;
    tmp.persist(v2ray_binary())?;
    println!("Verified V2Ray {VERSION} ({platform})");
    Ok(())
}

/// shadowsocks-rust's release, pinned by archive digest (the GitHub
/// release's own SHA-256), for the Shadowsocks interop tests.
const SHADOWSOCKS_RUST: &str = "v1.25.0";

/// v2ray-plugin's release (MIT), pinned by archive digest (the GitHub
/// release's own SHA-256), the server end of the Shadowsocks v2ray-plugin
/// interop tests.
const V2RAY_PLUGIN: &str = "v1.5.0";

/// The installed v2ray-plugin.
pub fn v2ray_plugin_binary() -> PathBuf {
    Path::new(FIXTURES).join("v2ray-plugin")
}

fn v2ray_plugin() -> Result<()> {
    let (platform, digest) = match (consts::OS, consts::ARCH) {
        ("linux", "aarch64") => (
            "linux-arm64",
            "96870e810a548e4f7e186016b1df76b24b59a60ffd9cd852586ef830479aeff6",
        ),
        ("linux", "x86_64") => (
            "linux-amd64",
            "f326c48a0f91f8ab536a864c6a2dba6b587ea1df537b2c43af0bfb7922ed05c4",
        ),
        ("macos", "aarch64") => (
            "darwin-arm64",
            "75812dddb360aed4148b5860998e5e9c4f7a7e622a4ab235fd6b26c068b4f571",
        ),
        _ => {
            println!("Skipped v2ray-plugin: no pinned release for this platform");
            return Ok(());
        }
    };
    let url = format!(
        "https://github.com/shadowsocks/v2ray-plugin/releases/download/{V2RAY_PLUGIN}/v2ray-plugin-{platform}-{V2RAY_PLUGIN}.tar.gz"
    );
    let member = format!("v2ray-plugin_{}", platform.replace('-', "_"));
    let installed = install(&member, &url, digest)?;
    fs::rename(installed, v2ray_plugin_binary())?;
    println!("Verified v2ray-plugin {V2RAY_PLUGIN} ({platform})");
    Ok(())
}

/// The installed `ssserver`.
pub fn ssserver() -> PathBuf {
    Path::new(FIXTURES).join("ssserver")
}

fn shadowsocks_rust() -> Result<()> {
    let (target, digest) = match (consts::OS, consts::ARCH) {
        ("linux", "aarch64") => (
            "aarch64-unknown-linux-musl",
            "2c24915b56a05effdab5898848bacfbcb625bc277b18febafc7a3aa45f87f3b0",
        ),
        ("linux", "x86_64") => (
            "x86_64-unknown-linux-musl",
            "8439bf43c324b0fc273e663d0b1f8926fd8f666cbd1e0fd59b35096f0e778e92",
        ),
        ("macos", "aarch64") => (
            "aarch64-apple-darwin",
            "58e0caf0cc9266c4ea226f38aa20fb28c1be12efc87a73cf5903197867555208",
        ),
        _ => {
            println!("Skipped shadowsocks-rust: no pinned release for this platform");
            return Ok(());
        }
    };
    let url = format!(
        "https://github.com/shadowsocks/shadowsocks-rust/releases/download/{SHADOWSOCKS_RUST}/shadowsocks-{SHADOWSOCKS_RUST}.{target}.tar.xz"
    );
    install("ssserver", &url, digest)?;
    println!("Verified shadowsocks-rust {SHADOWSOCKS_RUST} ({target})");
    Ok(())
}

/// Headscale and the official tailscale client, pinned by digest, for the
/// Tailscale end-to-end tests (Linux only: they run in the test VM). Also
/// an unstable build of the client, the first with the hybrid post-quantum
/// WireGuard handshake (capability version 152), in
/// `tailscale-unstable/`: the stable one does not have it yet.
pub fn tailscale(include_unstable: bool) -> Result<()> {
    fs::create_dir_all(FIXTURES)?;
    const HEADSCALE: &str = "0.29.8";
    const TAILSCALE: &str = "1.104.7";
    const UNSTABLE: &str = "1.105.374";
    let (arch, headscale, tailscale, unstable) = match (consts::OS, consts::ARCH) {
        ("linux", "aarch64") => (
            "arm64",
            "0b02e6f23e0fc3cbe679f9fd3abf9933f6c579e1cb7fca94e2d921d15948b755",
            "d6bed2720310b328b861f943d7b4016c5358a9bad60575eb51e8143b79068484",
            "6d04b93922c18bbcdb32c4f2e5c4e76cac296c25ea7f66d48b4e21639db71d65",
        ),
        ("linux", "x86_64") => (
            "amd64",
            "4f55dc066924bdc234a4b300c7330df4fbd89d42ba180176b6335d4a3c19759b",
            "e56693ff74a64f2591b7e819c280635a100aae1ddfb0ef058fcd052b7cd8d16c",
            "431c9b3718b61be6d969ff1e91ca5777cbb145311e04848d4883007a8bc1f873",
        ),
        _ => {
            println!("Skipped Headscale and tailscale: Linux only");
            return Ok(());
        }
    };
    let url = format!(
        "https://github.com/juanfont/headscale/releases/download/v{HEADSCALE}/headscale_{HEADSCALE}_linux_{arch}"
    );
    let binary = download(&url, headscale, "bin")?;
    let tmp = tempfile::NamedTempFile::new_in(FIXTURES)?;
    fs::copy(&binary, tmp.path())?;
    fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o755))?;
    tmp.persist(Path::new(FIXTURES).join("headscale"))?;
    println!("Verified Headscale {HEADSCALE} (linux-{arch})");
    let url = format!("https://pkgs.tailscale.com/stable/tailscale_{TAILSCALE}_{arch}.tgz");
    install_tailscale(&url, tailscale, Path::new(FIXTURES))?;
    println!("Verified tailscale {TAILSCALE} (linux-{arch})");
    if !include_unstable {
        return Ok(());
    }
    // Unstable builds disappear from the server once a release replaces
    // them; the archive cache keeps this one.
    let url = format!("https://pkgs.tailscale.com/unstable/tailscale_{UNSTABLE}_{arch}.tgz");
    let directory = Path::new(FIXTURES).join("tailscale-unstable");
    install_tailscale(&url, unstable, &directory)?;
    println!("Verified tailscale {UNSTABLE} unstable (linux-{arch})");
    Ok(())
}

fn install_tailscale(url: &str, expected: &str, directory: &Path) -> Result<()> {
    let archive = download(url, expected, "tar")?;
    extract(&archive, "tailscaled", directory)?;
    extract(&archive, "tailscale", directory)?;
    Ok(())
}

/// The official Snell servers, pinned by archive digest. The interop target
/// is Linux arm64 (the test VM); other platforms skip them.
pub const SNELL_SERVERS: [(&str, &str); 2] = [
    (
        "v5.0.1",
        "2f178bf5ac468ce1a130454efa40a0603fbbe4e47ecc4880a989f4abc7f824cf",
    ),
    (
        "v6.0.0",
        "a0b2915cbc77dc3baf8fa069e741c20808d8a10c3a8a93e709a0a580645c3bd7",
    ),
];

/// File name of an installed official Snell server.
pub fn snell_server(version: &str) -> PathBuf {
    Path::new(FIXTURES).join(format!("snell-server-{version}"))
}

fn snell() -> Result<()> {
    if (consts::OS, consts::ARCH) != ("linux", "aarch64") {
        println!("Skipped snell-server: pinned for Linux arm64 only");
        return Ok(());
    }
    for (version, digest) in SNELL_SERVERS {
        let url = format!("https://dl.nssurge.com/snell/snell-server-{version}-linux-aarch64.zip");
        let archive = download(&url, digest, "zip")?;
        let executable = zip_member(&fs::read(archive)?, "snell-server")?;
        let tmp = tempfile::NamedTempFile::new_in(FIXTURES)?;
        fs::write(tmp.path(), executable)?;
        fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o755))?;
        tmp.persist(snell_server(version))?;
        println!("Verified snell-server {version} (linux-aarch64)");
    }
    Ok(())
}

/// The official AnyTLS server (anytls-go), pinned by archive digest.
pub const ANYTLS_VERSION: &str = "0.0.13";

/// Path of the installed official AnyTLS server.
pub fn anytls_server_path() -> PathBuf {
    Path::new(FIXTURES).join("anytls-server")
}

/// Path of the installed official AnyTLS client.
pub fn anytls_client_path() -> PathBuf {
    Path::new(FIXTURES).join("anytls-client")
}

fn anytls_server() -> Result<()> {
    let (platform, digest) = match (consts::OS, consts::ARCH) {
        ("linux", "aarch64") => (
            "linux_arm64",
            "88cb762c3c8eb56b46a2d8d6feab9c0858655192143fc164874229499246a956",
        ),
        ("linux", "x86_64") => (
            "linux_amd64",
            "7e80fc099ea54a71110d256dd60648c47c63c70a3c499eb1f6d7aaa4edb7016f",
        ),
        ("macos", "aarch64") => (
            "darwin_arm64",
            "1f2e41d8ee07c21d1ea756cf8812fc39d8515f775c77283d914dbbfc56539992",
        ),
        _ => {
            println!("Skipped anytls-server: no pinned release for this platform");
            return Ok(());
        }
    };
    let url = format!(
        "https://github.com/anytls/anytls-go/releases/download/v{ANYTLS_VERSION}/anytls_{ANYTLS_VERSION}_{platform}.zip"
    );
    let archive = fs::read(download(&url, digest, "zip")?)?;
    fs::create_dir_all(FIXTURES)?;
    for (member, path) in [
        ("anytls-server", anytls_server_path()),
        ("anytls-client", anytls_client_path()),
    ] {
        let tmp = tempfile::NamedTempFile::new_in(FIXTURES)?;
        fs::write(tmp.path(), zip_member(&archive, member)?)?;
        fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o755))?;
        tmp.persist(path)?;
    }
    println!("Verified anytls-server and anytls-client {ANYTLS_VERSION} ({platform})");
    Ok(())
}

/// Extracts one stored or deflated member from a zip archive.
fn zip_member(zip: &[u8], name: &str) -> Result<Vec<u8>> {
    let u16_at = |at: usize| -> Result<usize> {
        Ok(usize::from(u16::from_le_bytes(
            zip.get(at..at + 2).ok_or("truncated zip")?.try_into()?,
        )))
    };
    let u32_at = |at: usize| -> Result<usize> {
        Ok(u32::from_le_bytes(zip.get(at..at + 4).ok_or("truncated zip")?.try_into()?) as usize)
    };
    // The end of central directory record has no comment in these archives,
    // but search backwards to allow one.
    let eocd = (0..zip.len().saturating_sub(21))
        .rev()
        .find(|&i| zip[i..].starts_with(&[0x50, 0x4b, 0x05, 0x06]))
        .ok_or("no zip directory")?;
    let entries = u16_at(eocd + 10)?;
    let mut at = u32_at(eocd + 16)?;
    for _ in 0..entries {
        if u32_at(at)? != 0x0201_4b50 {
            return Err("bad zip directory entry".into());
        }
        let method = u16_at(at + 10)?;
        let compressed = u32_at(at + 20)?;
        let size = u32_at(at + 24)?;
        let name_len = u16_at(at + 28)?;
        let extra = u16_at(at + 30)?;
        let comment = u16_at(at + 32)?;
        let local = u32_at(at + 42)?;
        let entry = zip
            .get(at + 46..at + 46 + name_len)
            .ok_or("truncated zip")?;
        at += 46 + name_len + extra + comment;
        if Path::new(std::str::from_utf8(entry)?).file_name() != Some(name.as_ref()) {
            continue;
        }
        if u32_at(local)? != 0x0403_4b50 {
            return Err("bad zip local header".into());
        }
        let start = local + 30 + u16_at(local + 26)? + u16_at(local + 28)?;
        let data = zip.get(start..start + compressed).ok_or("truncated zip")?;
        let out = match method {
            0 => data.to_vec(),
            8 => miniz_oxide::inflate::decompress_to_vec(data)
                .map_err(|e| format!("inflate failed: {e:?}"))?,
            _ => return Err(format!("unsupported zip method {method}").into()),
        };
        if out.len() != size {
            return Err("zip member size mismatch".into());
        }
        return Ok(out);
    }
    Err(format!("{name} not found in the archive").into())
}

/// Installs Caddy with the naive forwardproxy, the official Naive server.
/// Upstream publishes Linux x86_64 only; Linux arm64 runs it through
/// qemu-user's binfmt handler.
fn caddy() -> Result<()> {
    const TAG: &str = "v2.11.7-naive2";
    if consts::OS != "linux" {
        println!("Skipped Caddy forwardproxy {TAG}: Linux only");
        return Ok(());
    }
    let url = format!(
        "https://github.com/klzgrad/forwardproxy/releases/download/{TAG}/caddy-forwardproxy-naive.tar.xz"
    );
    install(
        "caddy",
        &url,
        "c273dc07dd79c5919f97639cbdcb559d40ce90475dbd8aac80641b0a8c8065ff",
    )?;
    println!("Verified Caddy forwardproxy {TAG} (linux-amd64)");
    Ok(())
}
fn naive() -> Result<()> {
    let pin = crate::upstream::pinned();
    let platform = crate::upstream::platform()?;
    let archive = pin
        .platforms
        .get(platform)
        .ok_or("no pinned naive release for this platform")?;
    let url = format!(
        "https://github.com/klzgrad/naiveproxy/releases/download/{}/{}",
        pin.tag, archive.asset
    );
    let naive = install("naive", &url, &archive.sha256)?;
    crate::upstream::verify_executable(&naive, &archive.executable_sha256)?;
    println!("Verified naive {} ({platform})", pin.tag);
    Ok(())
}

/// The official naive client used by `clienthello` and `h2`: the pinned
/// fixture unless `upstream compare` selected another release.
pub struct Official {
    /// The executable.
    pub path: PathBuf,
    /// Its naiveproxy release tag.
    pub tag: String,
}

static OFFICIAL: OnceLock<Official> = OnceLock::new();

/// Selects the official client for the rest of the process.
pub fn use_official(official: Official) -> Result<()> {
    OFFICIAL
        .set(official)
        .map_err(|_| "official client already selected".into())
}

/// The executable of the selected official client.
pub fn official_naive() -> PathBuf {
    OFFICIAL
        .get()
        .map_or_else(|| Path::new(FIXTURES).join("naive"), |o| o.path.clone())
}

/// The release tag of the selected official client.
pub fn official_tag() -> String {
    OFFICIAL
        .get()
        .map_or_else(|| crate::upstream::pinned().tag.clone(), |o| o.tag.clone())
}

/// Installs the official sing-box release after verifying its archive digest.
pub fn sing_box() -> Result<PathBuf> {
    const VERSION: &str = "1.15.0-alpha.13";
    let (arch, expected) = match (consts::OS, consts::ARCH) {
        ("linux", "x86_64") => (
            "linux-amd64",
            "bfc39f643a5ecc1b702c5723ff662e61dde813f12b3af0d0cfce4f629ff74047",
        ),
        ("linux", "aarch64") => (
            "linux-arm64",
            "6347b1405ec7e1b02fbed77f3b9ae12ba494cc3eb9f47c4adb6877c807a64bf5",
        ),
        ("macos", "aarch64") => (
            "darwin-arm64",
            "fb8d4353e45c985d793b04ccaf2960860128de2c82aa5a00012ce012ab01fc4e",
        ),
        _ => return Err("no pinned sing-box release for this platform".into()),
    };
    let url = format!(
        "https://github.com/SagerNet/sing-box/releases/download/v{VERSION}/sing-box-{VERSION}-{arch}.tar.gz"
    );
    install("sing-box", &url, expected)
}

/// The long-lived cache shared by every checkout on this machine:
/// `RIVULET_UPSTREAM_CACHE` if set, otherwise `~/Library/Caches/rivulet-upstream`
/// on macOS and `$XDG_CACHE_HOME/rivulet-upstream` (default `~/.cache`)
/// elsewhere. Downloads live in `archives/` under their SHA-256, so a
/// cleaned `target/` and upstream deleting old releases lose nothing.
pub fn cache_dir() -> Result<PathBuf> {
    if let Some(dir) = std::env::var_os("RIVULET_UPSTREAM_CACHE").filter(|d| !d.is_empty()) {
        return Ok(dir.into());
    }
    let home = || -> Result<PathBuf> {
        Ok(std::env::var_os("HOME")
            .filter(|h| !h.is_empty())
            .ok_or("HOME is not set")?
            .into())
    };
    if consts::OS == "macos" {
        return Ok(home()?.join("Library/Caches/rivulet-upstream"));
    }
    let base = match std::env::var_os("XDG_CACHE_HOME").filter(|d| !d.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => home()?.join(".cache"),
    };
    Ok(base.join("rivulet-upstream"))
}

/// Downloads `url` into the long-lived cache unless a copy with digest
/// `expected` is already there, and returns the verified archive.
pub fn download(url: &str, expected: &str, extension: &str) -> Result<PathBuf> {
    download_in(&cache_dir()?.join("archives"), url, expected, extension)
}

fn download_in(dir: &Path, url: &str, expected: &str, extension: &str) -> Result<PathBuf> {
    fs::create_dir_all(dir)?;
    let archive = dir.join(format!("{expected}.{extension}"));
    if !sha256_file(&archive).is_ok_and(|digest| digest == expected) {
        let tmp = tempfile::tempdir_in(dir)?;
        let download = tmp.path().join("download");
        let status = Command::new("curl")
            .args(["-fsSL", "--retry", "2", "--max-time", "120", "-o"])
            .arg(&download)
            .arg(url)
            .status()?;
        if !status.success() {
            return Err(format!("download of {url} failed").into());
        }
        if sha256_file(&download)? != expected {
            return Err(format!("{url}: SHA-256 mismatch").into());
        }
        fs::rename(download, &archive)?;
    }
    Ok(archive)
}

fn install(program: &str, url: &str, expected: &str) -> Result<PathBuf> {
    let archive = download(url, expected, "tar")?;
    extract(&archive, program, Path::new(FIXTURES))
}

/// Extracts the single member named `program` from a verified tar archive
/// into `directory`.
pub fn extract(archive: &Path, program: &str, directory: &Path) -> Result<PathBuf> {
    fs::create_dir_all(directory)?;
    let tmp = tempfile::tempdir_in(directory)?;
    let listing = Command::new("tar").arg("-tf").arg(archive).output()?;
    if !listing.status.success() {
        return Err("cannot list verified archive".into());
    }
    let listing = std::str::from_utf8(&listing.stdout)?;
    let members: Vec<_> = listing
        .lines()
        .filter(|name| Path::new(name).file_name().is_some_and(|n| n == program))
        .collect();
    let [member] = members.as_slice() else {
        return Err("expected one matching executable".into());
    };
    let executable = tmp.path().join(program);
    let output = fs::File::create(&executable)?;
    if !Command::new("tar")
        .arg("-xOf")
        .arg(archive)
        .arg(member)
        .stdout(Stdio::from(output))
        .status()?
        .success()
    {
        return Err("cannot extract verified executable".into());
    }
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o755))?;
    let destination = directory.join(program);
    fs::rename(executable, &destination)?;
    Ok(destination)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_reuses_valid_files_and_verifies_replacements() -> Result<()> {
        let tmp = tempfile::tempdir_in("/tmp")?;
        let dir = tmp.path().join("archives");
        let source = tmp.path().join("source");
        let url = format!("file://{}", source.display());
        let bytes = b"verified archive";
        let digest = hex::encode(boring::sha::sha256(bytes));
        let fetch = || download_in(&dir, &url, &digest, "tar");

        fs::write(&source, bytes)?;
        let archive = fetch()?;
        fs::write(&source, b"bad replacement")?;
        assert_eq!(fetch()?, archive);
        fs::write(&archive, b"corrupt")?;
        assert_eq!(
            fetch().unwrap_err().to_string(),
            format!("{url}: SHA-256 mismatch")
        );
        assert_eq!(fs::read(&archive)?, b"corrupt");
        fs::write(&source, bytes)?;
        assert_eq!(fetch()?, archive);
        assert_eq!(fs::read(archive)?, bytes);
        Ok(())
    }
}
