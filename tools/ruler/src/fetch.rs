//! Pinned external programs: download, verify and install.
//!
//! Kept separate from `rivulet-conformance fetch` for now (that one is being
//! changed by another task); the two are meant to merge later.

use crate::util::{sha256, sha256_file};
use std::{
    env::consts,
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

/// Pinned to the same release and digests as conformance.
pub const HYSTERIA_TAG: &str = "app/v2.14.0";

fn hysteria_asset(os: &str, arch: &str) -> Option<(&'static str, &'static str)> {
    Some(match (os, arch) {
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
        _ => return None,
    })
}

pub fn hysteria_path(root: &Path) -> PathBuf {
    root.join(FIXTURES).join("hysteria")
}

/// Pinned to the same release and digests as conformance.
pub const XRAY_VERSION: &str = "26.11.9";

fn xray_asset(os: &str, arch: &str) -> Option<(&'static str, &'static str)> {
    Some(match (os, arch) {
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
        _ => return None,
    })
}

pub fn xray_path(root: &Path) -> PathBuf {
    root.join(FIXTURES).join("xray")
}

/// Where verified programs live, relative to the workspace root.
pub const FIXTURES: &str = "target/ruler/fixtures";

/// The pinned sing-box release.
pub const SING_BOX_VERSION: &str = "1.15.0-alpha.14";

/// Release archive and its SHA-256 for this platform.
fn sing_box_archive() -> Result<(&'static str, &'static str), String> {
    Ok(match (consts::OS, consts::ARCH) {
        ("linux", "x86_64") => (
            "linux-amd64",
            "db1e1982244a71af478d59c3194de4447c630c54f6a1308df3f5ba7b5b04b6c8",
        ),
        ("linux", "aarch64") => (
            "linux-arm64",
            "517c99b7100852854998f42fc5ec54c5b6f967368572c5d6e24136234c0d7dd0",
        ),
        ("macos", "aarch64") => (
            "darwin-arm64",
            "04924569d0a45d1efa86cebc76602d6f339093cac72fef47e57f7e5ecf1d2c99",
        ),
        ("macos", "x86_64") => (
            "darwin-amd64",
            "a4e8d2cc43071a04f910851d89b5fd0e13fdc16b64007ba3bab9449d3b8c4993",
        ),
        (os, arch) => return Err(format!("no pinned sing-box release for {os}/{arch}")),
    })
}

/// The library sing-box's Naive outbound loads (shipped in the Linux archives).
pub const CRONET: &str = "libcronet.so";

/// Path of the installed cronet library, next to sing-box.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn cronet_path(root: &Path) -> PathBuf {
    root.join(FIXTURES).join(CRONET)
}

/// Path of the installed sing-box executable.
pub fn sing_box_path(root: &Path) -> PathBuf {
    root.join(FIXTURES).join("sing-box")
}

/// Path of the file recording the installed executable's SHA-256.
fn digest_path(executable: &Path) -> PathBuf {
    let mut name = executable.as_os_str().to_owned();
    name.push(".sha256");
    PathBuf::from(name)
}

/// Checks that `executable` is the one [`fetch`] extracted from the verified
/// archive and returns its SHA-256.
pub fn verify_installed(executable: &Path) -> Result<String, String> {
    let command = match executable.file_name().and_then(|name| name.to_str()) {
        Some("trusttunnel_endpoint") => "rivulet-ruler fetch --bdp",
        Some("tsubasa-tun" | "yamabiko" | "meow") => "rivulet-ruler fetch --tsubasa",
        _ => "rivulet-ruler fetch",
    };
    let recorded = fs::read_to_string(digest_path(executable)).map_err(|_| {
        format!(
            "{} is missing or unverified; run `{command}` first",
            executable.display()
        )
    })?;
    let actual = sha256_file(executable)
        .map_err(|e| format!("cannot hash {}: {e}", executable.display()))?;
    if recorded.trim() != actual {
        return Err(format!(
            "{} does not match the verified release; run `{command}` again",
            executable.display()
        ));
    }
    Ok(actual)
}

fn sing_box(root: &Path) -> Result<(), String> {
    let (arch, expected) = sing_box_archive()?;
    let url = format!(
        "https://github.com/SagerNet/sing-box/releases/download/v{SING_BOX_VERSION}/sing-box-{SING_BOX_VERSION}-{arch}.tar.gz"
    );
    let path = install(&root.join(FIXTURES), "sing-box", &url, expected)?;
    println!(
        "verified sing-box {SING_BOX_VERSION} ({arch}), archive sha256 {expected}, installed at {}",
        crate::util::display_path(&path, root)
    );
    // The Linux archives also carry the Chromium network stack that sing-box's
    // Naive outbound loads at run time; it must sit next to the executable.
    if let Some(path) = install_member(&root.join(FIXTURES), expected, CRONET)? {
        println!(
            "verified {CRONET} from the same archive, installed at {}",
            crate::util::display_path(&path, root)
        );
    }
    Ok(())
}

pub fn fetch(root: &Path) -> Result<(), String> {
    sing_box(root)?;
    let (target, digest) = ssserver_archive()?;
    let url = format!(
        "https://github.com/shadowsocks/shadowsocks-rust/releases/download/{SHADOWSOCKS_RUST}/shadowsocks-{SHADOWSOCKS_RUST}.{target}.tar.xz"
    );
    let path = install(&root.join(FIXTURES), "ssserver", &url, digest)?;
    println!(
        "verified shadowsocks-rust {SHADOWSOCKS_RUST} ({target}), archive sha256 {digest}, installed at {}",
        crate::util::display_path(&path, root)
    );
    let dir = root.join(FIXTURES);
    xray(root)?;
    if let Some((platform, digest)) = hysteria_asset(consts::OS, consts::ARCH) {
        let url = format!(
            "https://github.com/HyNetworks/hysteria/releases/download/{HYSTERIA_TAG}/hysteria-{platform}"
        );
        let binary = download(&dir, "hysteria", &url, digest, "bin")?;
        install_executable(&dir, &hysteria_path(root), &binary)?;
        println!("verified Hysteria {HYSTERIA_TAG} ({platform}), binary sha256 {digest}");
    }
    snell(root)
}

fn xray(root: &Path) -> Result<(), String> {
    let dir = root.join(FIXTURES);
    if let Some((asset, digest)) = xray_asset(consts::OS, consts::ARCH) {
        let url =
            format!("https://github.com/XTLS/Xray-core/releases/download/v{XRAY_VERSION}/{asset}");
        install_zip(&dir, "xray", &xray_path(root), &url, digest)?;
        println!("verified Xray {XRAY_VERSION} ({asset}), archive sha256 {digest}");
    }
    Ok(())
}

/// Same TrustTunnel endpoint as conformance. Only fetch peers used by bdp.
pub fn bdp(root: &Path) -> Result<(), String> {
    let (platform, digest) = match (consts::OS, consts::ARCH) {
        ("linux", "x86_64") => (
            "linux-x86_64",
            "29fd330eafab37eb8ab668dcbd57aa8f99b46e26b268e5dc9b416a483fadca97",
        ),
        ("linux", "aarch64") => (
            "linux-aarch64",
            "b82795893d50ea1ffe92fe5712d14282a024e87ee968cca25afdc4cb0aae6238",
        ),
        _ => return Err("bdp requires Linux x86-64 or arm64".into()),
    };
    sing_box(root)?;
    xray(root)?;
    snell(root)?;
    crate::tsubasa::fetch_server(root)?;
    let url = format!(
        "https://github.com/TrustTunnel/TrustTunnel/releases/download/v1.3.1/trusttunnel-v1.3.1-{platform}.tar.gz"
    );
    install(&root.join(FIXTURES), "trusttunnel_endpoint", &url, digest)?;
    Ok(())
}

fn snell(root: &Path) -> Result<(), String> {
    if (consts::OS, consts::ARCH) != ("linux", "aarch64") {
        println!("skipped snell-server: pinned for Linux arm64 only");
        return Ok(());
    }
    for (version, digest) in SNELL_SERVERS {
        let url = format!("https://dl.nssurge.com/snell/snell-server-{version}-linux-aarch64.zip");
        let path = install_zip(
            &root.join(FIXTURES),
            "snell-server",
            &snell_server_path(root, version),
            &url,
            digest,
        )?;
        println!(
            "verified snell-server {version} (linux-aarch64), archive sha256 {digest}, installed at {}",
            crate::util::display_path(&path, root)
        );
    }
    Ok(())
}

/// The pinned shadowsocks-rust release, whose `ssserver` is the fixed far
/// end of the Shadowsocks suite.
pub const SHADOWSOCKS_RUST: &str = "v1.25.0";

/// Release archive target and its SHA-256 (GitHub's digest) for this platform.
fn ssserver_archive() -> Result<(&'static str, &'static str), String> {
    Ok(match (consts::OS, consts::ARCH) {
        ("linux", "x86_64") => (
            "x86_64-unknown-linux-musl",
            "8439bf43c324b0fc273e663d0b1f8926fd8f666cbd1e0fd59b35096f0e778e92",
        ),
        ("linux", "aarch64") => (
            "aarch64-unknown-linux-musl",
            "2c24915b56a05effdab5898848bacfbcb625bc277b18febafc7a3aa45f87f3b0",
        ),
        ("macos", "aarch64") => (
            "aarch64-apple-darwin",
            "58e0caf0cc9266c4ea226f38aa20fb28c1be12efc87a73cf5903197867555208",
        ),
        ("macos", "x86_64") => (
            "x86_64-apple-darwin",
            "f4d7e8d9e3fe905c5c4a28e05593f2bcbd247e1618454c7996b81d951556282a",
        ),
        (os, arch) => {
            return Err(format!(
                "no pinned shadowsocks-rust release for {os}/{arch}"
            ));
        }
    })
}

/// Path of the installed `ssserver`.
pub fn ssserver_path(root: &Path) -> PathBuf {
    root.join(FIXTURES).join("ssserver")
}

/// The official Snell servers (the fixed far end of the Snell suite), pinned
/// by archive digest. Linux arm64 only.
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

/// Path of an installed official Snell server.
pub fn snell_server_path(root: &Path, version: &str) -> PathBuf {
    root.join(FIXTURES).join(format!("snell-server-{version}"))
}

/// Like [`install`] for a zip archive holding `member`, installed at `destination`.
fn install_zip(
    dir: &Path,
    member: &str,
    destination: &Path,
    url: &str,
    expected: &str,
) -> Result<PathBuf, String> {
    let archive = download(dir, member, url, expected, "zip")?;
    let executable = zip_member(&archive, member)?;
    install_executable(dir, destination, &executable)
}

fn download(
    dir: &Path,
    program: &str,
    url: &str,
    expected: &str,
    ext: &str,
) -> Result<Vec<u8>, String> {
    fs::create_dir_all(dir).map_err(io("create fixtures directory"))?;
    let archive = dir.join(format!("{expected}.{ext}"));
    let mut bytes = fs::read(&archive).unwrap_or_default();
    if sha256(&bytes) != expected {
        let tmp = tempfile::tempdir_in(dir).map_err(io("temporary directory"))?;
        let file = tmp.path().join("download");
        let status = Command::new("curl")
            .args(["-fsSL", "--retry", "2", "--max-time", "300", "-o"])
            .arg(&file)
            .arg(url)
            .status()
            .map_err(io("run curl"))?;
        if !status.success() {
            return Err(format!("{program} download failed: {url}"));
        }
        bytes = fs::read(&file).map_err(io("read download"))?;
        let actual = sha256(&bytes);
        if actual != expected {
            return Err(format!(
                "{program} download SHA-256 mismatch: expected {expected}, got {actual}"
            ));
        }
        fs::rename(&file, &archive).map_err(io("store download"))?;
    }
    Ok(bytes)
}

fn install_executable(
    dir: &Path,
    destination: &Path,
    executable: &[u8],
) -> Result<PathBuf, String> {
    let tmp = tempfile::NamedTempFile::new_in(dir).map_err(io("temporary file"))?;
    fs::write(tmp.path(), executable).map_err(io("write executable"))?;
    fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o755)).map_err(io("chmod"))?;
    tmp.persist(destination)
        .map_err(|e| format!("install executable: {e}"))?;
    fs::write(
        digest_path(destination),
        format!("{}\n", sha256(executable)),
    )
    .map_err(io("record digest"))?;
    Ok(destination.to_owned())
}

/// Extracts one stored or deflated member from a zip archive.
fn zip_member(zip: &[u8], name: &str) -> Result<Vec<u8>, String> {
    let at = |offset: usize, len: usize| {
        zip.get(offset..offset + len)
            .ok_or_else(|| "truncated zip archive".to_owned())
    };
    let u16_at = |offset: usize| -> Result<usize, String> {
        Ok(usize::from(u16::from_le_bytes(
            at(offset, 2)?.try_into().expect("2 bytes"),
        )))
    };
    let u32_at = |offset: usize| -> Result<usize, String> {
        Ok(u32::from_le_bytes(at(offset, 4)?.try_into().expect("4 bytes")) as usize)
    };
    let eocd = (0..zip.len().saturating_sub(21))
        .rev()
        .find(|&i| zip[i..].starts_with(&[0x50, 0x4b, 0x05, 0x06]))
        .ok_or("no zip central directory")?;
    let mut entry = u32_at(eocd + 16)?;
    for _ in 0..u16_at(eocd + 10)? {
        if u32_at(entry)? != 0x0201_4b50 {
            return Err("bad zip directory entry".into());
        }
        let (method, compressed, size) = (
            u16_at(entry + 10)?,
            u32_at(entry + 20)?,
            u32_at(entry + 24)?,
        );
        let name_len = u16_at(entry + 28)?;
        let local = u32_at(entry + 42)?;
        let entry_name = at(entry + 46, name_len)?;
        entry += 46 + name_len + u16_at(entry + 30)? + u16_at(entry + 32)?;
        let file = std::str::from_utf8(entry_name).map_err(|_| "non-UTF-8 zip entry")?;
        if Path::new(file).file_name().is_none_or(|n| n != name) {
            continue;
        }
        if u32_at(local)? != 0x0403_4b50 {
            return Err("bad zip local header".into());
        }
        let start = local + 30 + u16_at(local + 26)? + u16_at(local + 28)?;
        let data = at(start, compressed)?;
        let out = match method {
            0 => data.to_vec(),
            8 => miniz_oxide::inflate::decompress_to_vec(data)
                .map_err(|e| format!("inflate failed: {e:?}"))?,
            other => return Err(format!("unsupported zip method {other}")),
        };
        if out.len() != size {
            return Err("zip member size mismatch".into());
        }
        return Ok(out);
    }
    Err(format!("{name} not found in the archive"))
}

fn io(what: &'static str) -> impl Fn(std::io::Error) -> String {
    move |e| format!("{what}: {e}")
}

/// Extracts `member` from the archive [`install`] verified and stored under
/// `expected`, next to the executable, if the archive has it.
fn install_member(dir: &Path, expected: &str, member: &str) -> Result<Option<PathBuf>, String> {
    let archive = dir.join(format!("{expected}.tar.gz"));
    let listing = Command::new("tar")
        .arg("-tzf")
        .arg(&archive)
        .output()
        .map_err(io("run tar"))?;
    let listing = String::from_utf8_lossy(&listing.stdout);
    let Some(name) = listing
        .lines()
        .find(|name| Path::new(name).file_name().is_some_and(|n| n == member))
    else {
        return Ok(None);
    };
    let tmp = tempfile::NamedTempFile::new_in(dir).map_err(io("temporary file"))?;
    let status = Command::new("tar")
        .arg("-xzOf")
        .arg(&archive)
        .arg(name)
        .stdout(Stdio::from(tmp.reopen().map_err(io("reopen"))?))
        .status()
        .map_err(io("run tar"))?;
    if !status.success() {
        return Err(format!("cannot extract {member} from the verified archive"));
    }
    let digest = sha256_file(tmp.path()).map_err(io("hash library"))?;
    let destination = dir.join(member);
    tmp.persist(&destination)
        .map_err(|e| format!("install {member}: {e}"))?;
    fs::set_permissions(&destination, fs::Permissions::from_mode(0o644)).map_err(io("chmod"))?;
    fs::write(digest_path(&destination), format!("{digest}\n")).map_err(io("record digest"))?;
    Ok(Some(destination))
}

pub(crate) fn install(
    dir: &Path,
    program: &str,
    url: &str,
    expected: &str,
) -> Result<PathBuf, String> {
    fs::create_dir_all(dir).map_err(io("create fixtures directory"))?;
    // Every archive is stored under this name whatever its compression
    // (gzip for sing-box, xz for shadowsocks-rust); tar detects it.
    let archive = dir.join(format!("{expected}.tar.gz"));
    let cached = fs::read(&archive).is_ok_and(|bytes| sha256(&bytes) == expected);
    let tmp = tempfile::tempdir_in(dir).map_err(io("temporary directory"))?;
    if !cached {
        let download = tmp.path().join("download");
        let status = Command::new("curl")
            .args(["-fsSL", "--retry", "2", "--max-time", "300", "-o"])
            .arg(&download)
            .arg(url)
            .status()
            .map_err(io("run curl"))?;
        if !status.success() {
            return Err(format!("{program} download failed: {url}"));
        }
        let bytes = fs::read(&download).map_err(io("read download"))?;
        let actual = sha256(&bytes);
        if actual != expected {
            return Err(format!(
                "{program} archive SHA-256 mismatch: expected {expected}, got {actual}"
            ));
        }
        fs::rename(&download, &archive).map_err(io("store archive"))?;
    }
    let listing = Command::new("tar")
        .arg("-tf")
        .arg(&archive)
        .output()
        .map_err(io("run tar"))?;
    if !listing.status.success() {
        return Err("cannot list the verified archive".into());
    }
    let listing = String::from_utf8_lossy(&listing.stdout);
    let members: Vec<_> = listing
        .lines()
        .filter(|name| Path::new(name).file_name().is_some_and(|n| n == program))
        .collect();
    let [member] = members.as_slice() else {
        return Err(format!(
            "expected exactly one {program} executable in the archive"
        ));
    };
    let extracted = tmp.path().join(program);
    let out = fs::File::create(&extracted).map_err(io("create executable"))?;
    let status = Command::new("tar")
        .arg("-xOf")
        .arg(&archive)
        .arg(member)
        .stdout(Stdio::from(out))
        .status()
        .map_err(io("run tar"))?;
    if !status.success() {
        return Err("cannot extract the verified executable".into());
    }
    fs::set_permissions(&extracted, fs::Permissions::from_mode(0o755)).map_err(io("chmod"))?;
    let digest = sha256_file(&extracted).map_err(io("hash executable"))?;
    let destination = dir.join(program);
    fs::rename(&extracted, &destination).map_err(io("install executable"))?;
    fs::write(digest_path(&destination), format!("{digest}\n")).map_err(io("record digest"))?;
    Ok(destination)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn official_assets_cover_ruler_platforms() {
        for (os, arch, xray, hysteria) in [
            (
                "macos",
                "aarch64",
                "Xray-macos-arm64-v8a.zip",
                "darwin-arm64",
            ),
            ("linux", "x86_64", "Xray-linux-64.zip", "linux-amd64"),
            (
                "linux",
                "aarch64",
                "Xray-linux-arm64-v8a.zip",
                "linux-arm64",
            ),
        ] {
            for (asset, expected) in [
                (xray_asset(os, arch), xray),
                (hysteria_asset(os, arch), hysteria),
            ] {
                let (name, digest) = asset.unwrap();
                assert_eq!(name, expected);
                assert_eq!(hex::decode(digest).unwrap().len(), 32);
            }
        }
        assert!(xray_asset("windows", "aarch64").is_none());
        assert!(hysteria_asset("windows", "aarch64").is_none());
    }
}
