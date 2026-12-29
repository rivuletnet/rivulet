//! Tracking upstream naiveproxy releases.
//!
//! - `upstream check` compares the latest release with the pinned one.
//! - `upstream compare [--base TAG] [TAG]` pins both releases by commit,
//!   downloads and verifies this platform's official binaries, compares the
//!   target's wire behaviour with the current Rivulet, diffs the root stores,
//!   BoringSSL and the upstream source Rivulet depends on, and writes a report.
//! - `upstream report DIR` renders the report again from every platform's
//!   results in DIR (copy the Linux VM's JSON next to the macOS one).
//! - `upstream update [TAG]` pins a release: it regenerates the trust data
//!   in `crates/tls/src/data` and rewrites `tools/conformance/naive-upstream.json`.
mod blocklist;
mod github;
mod psl;
mod report;
mod roots;
mod source;

use crate::{Result, fetch};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    env::consts,
    fs,
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
    sync::OnceLock,
};

const MANIFEST: &str = "tools/conformance/naive-upstream.json";
const OUTPUT: &str = "target/agent/upstream";
const BINARIES: &str = "target/conformance/upstream";
/// The platforms whose official binaries are pinned.
const PLATFORMS: [&str; 3] = ["linux-arm64", "linux-x64", "mac-arm64"];

/// The pinned upstream release, by tag and commit.
#[derive(Debug, Serialize, Deserialize)]
pub struct Pin {
    pub tag: String,
    pub commit: String,
    pub chrome: String,
    pub boringssl: String,
    pub build_run: u64,
    pub platforms: BTreeMap<String, Archive>,
}

/// One platform's official release archive.
#[derive(Debug, Serialize, Deserialize)]
pub struct Archive {
    pub asset: String,
    pub sha256: String,
    pub executable_sha256: String,
}

/// The release in `naive-upstream.json`, compiled in.
pub fn pinned() -> &'static Pin {
    static PIN: OnceLock<Pin> = OnceLock::new();
    PIN.get_or_init(|| {
        serde_json::from_str(include_str!("../../naive-upstream.json"))
            .expect("naive-upstream.json is valid")
    })
}

/// This machine's naiveproxy platform name.
pub fn platform() -> Result<&'static str> {
    Ok(match (consts::OS, consts::ARCH) {
        ("linux", "aarch64") => "linux-arm64",
        ("linux", "x86_64") => "linux-x64",
        ("macos", "aarch64") => "mac-arm64",
        _ => return Err("no naiveproxy platform for this machine".into()),
    })
}

const HASH_BUFFER_SIZE: usize = 128 << 10;

pub(crate) fn sha256_file(path: &Path) -> Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hash = boring::sha::Sha256::new();
    let mut buffer = vec![0; HASH_BUFFER_SIZE];
    loop {
        match file.read(&mut buffer) {
            Ok(0) => return Ok(hex::encode(hash.finish())),
            Ok(n) => hash.update(&buffer[..n]),
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        }
    }
}

/// Fails unless the executable has the expected SHA-256.
pub fn verify_executable(path: &Path, expected: &str) -> Result<()> {
    let actual = sha256_file(path)?;
    if actual != expected {
        return Err(format!(
            "{}: executable SHA-256 {actual}, expected {expected}",
            path.display()
        )
        .into());
    }
    Ok(())
}

fn valid_tag(tag: &str) -> Result<()> {
    let ok = tag
        .strip_prefix('v')
        .and_then(|t| t.split_once('-'))
        .is_some_and(|(v, r)| {
            v.split('.').count() == 4
                && v.split('.')
                    .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
                && !r.is_empty()
                && r.bytes().all(|b| b.is_ascii_digit())
        });
    if ok {
        Ok(())
    } else {
        Err(format!("{tag}: expected a naiveproxy release tag like v154.0.8037.49-5").into())
    }
}

/// A release resolved to its commit.
#[derive(Debug)]
struct Version {
    tag: String,
    commit: String,
    chrome: String,
    release: Option<github::Release>,
    run: Option<github::BuildRun>,
}

impl Version {
    fn resolve(tag: &str) -> Result<Self> {
        valid_tag(tag)?;
        let commit = github::tag_commit(tag)?;
        let pin = pinned();
        if tag == pin.tag && commit != pin.commit {
            return Err(format!(
                "tag {tag} moved: it points to {commit}, but {} was pinned",
                pin.commit
            )
            .into());
        }
        let run = github::build_run(tag)?;
        if let Some(run) = &run
            && run.commit != commit
        {
            return Err(format!(
                "release build {} of {tag} ran on {}, not on the tag's commit {commit}",
                run.id, run.commit
            )
            .into());
        }
        let numbers: BTreeMap<_, _> = github::text(&commit, "src/chrome/VERSION")?
            .lines()
            .filter_map(|l| l.split_once('='))
            .map(|(k, v)| (k.to_owned(), v.trim().to_owned()))
            .collect();
        let chrome = ["MAJOR", "MINOR", "BUILD", "PATCH"]
            .iter()
            .map(|k| numbers.get(*k).cloned().ok_or("bad chrome/VERSION"))
            .collect::<std::result::Result<Vec<_>, _>>()?
            .join(".");
        Ok(Self {
            tag: tag.to_owned(),
            commit,
            chrome,
            release: github::release(tag)?,
            run,
        })
    }

    fn describe(&self) -> Result<Value> {
        Ok(json!({
            "tag": self.tag,
            "commit": self.commit,
            "chrome": self.chrome,
            "published": self.release.as_ref().map(|r| &r.published),
            "build_run": self.run.as_ref().map(|r| r.id),
            "boringssl": source::boringssl(&self.commit)?,
        }))
    }

    fn asset(&self, platform: &str) -> Option<&github::Asset> {
        let names = [
            format!("naiveproxy-{}-{platform}.tar.xz", self.tag),
            format!("naiveproxy-{}-{platform}-arm64.tar.xz", self.tag),
        ];
        let release = self.release.as_ref()?;
        names
            .iter()
            .find_map(|n| release.assets.iter().find(|a| &a.name == n))
    }

    /// The expected archive and executable digests for `platform`: the
    /// pinned ones for the pinned release, otherwise GitHub's asset digest
    /// and the digest the release build published.
    fn expected(&self, platform: &str) -> (Option<String>, Option<String>, Option<String>) {
        let pin = pinned();
        if self.tag == pin.tag
            && let Some(a) = pin.platforms.get(platform)
        {
            return (
                Some(a.asset.clone()),
                Some(a.sha256.clone()),
                Some(a.executable_sha256.clone()),
            );
        }
        let asset = self.asset(platform);
        let executable = asset.and_then(|a| self.run.as_ref()?.executables.get(&a.name).cloned());
        (
            asset.map(|a| a.name.clone()),
            asset.and_then(|a| a.sha256.clone()),
            executable,
        )
    }
}

/// Downloads, verifies and unpacks one official binary.
fn obtain(version: &Version, platform: &str, allow_unverified: bool) -> (Value, Option<PathBuf>) {
    let (asset, archive_sha, executable_sha) = version.expected(platform);
    let mut info = json!({"asset": asset, "archive_sha256": archive_sha,
        "executable_sha256": executable_sha});
    let result = (|| -> Result<(PathBuf, &str)> {
        let asset = asset.as_deref().ok_or(
            "no release asset: upstream deletes the previous release's binaries when it publishes a new one",
        )?;
        let url = format!(
            "https://github.com/klzgrad/naiveproxy/releases/download/{}/{asset}",
            version.tag
        );
        let (archive, mut verification) = match &archive_sha {
            Some(sha) => (fetch::download(&url, sha, "tar")?, "verified"),
            None if allow_unverified => {
                let observed = download_unverified(&url)?;
                info["archive_sha256"] = json!(observed);
                (fetch::download(&url, &observed, "tar")?, "unverified")
            }
            None => {
                return Err(
                    "upstream published no digest for this asset; pass --allow-unverified to record one on first use"
                        .into(),
                );
            }
        };
        let dir = Path::new(BINARIES).join(&version.tag).join(platform);
        let naive = fetch::extract(&archive, "naive", &dir)?;
        match &executable_sha {
            Some(sha) => verify_executable(&naive, sha)?,
            None => {
                info["executable_sha256"] = json!(sha256_file(&naive)?);
                if verification == "verified" {
                    verification = "verified archive; no published executable digest";
                }
            }
        }
        Ok((naive, verification))
    })();
    match result {
        Ok((path, verification)) => {
            info["status"] = json!(verification);
            (info, Some(path))
        }
        Err(e) => {
            info["status"] = json!("unavailable");
            info["reason"] = json!(e.to_string());
            (info, None)
        }
    }
}

/// Downloads an archive without a published digest and returns its
/// SHA-256. The digest seen first is kept in `archives/unverified.json` in
/// the long-lived cache and reused, so later runs check against it and still
/// work after upstream deletes the release.
fn download_unverified(url: &str) -> Result<String> {
    let dir = fetch::cache_dir()?.join("archives");
    fs::create_dir_all(&dir)?;
    let record = dir.join("unverified.json");
    let mut seen: BTreeMap<String, String> = fs::read(&record)
        .ok()
        .map(|bytes| serde_json::from_slice(&bytes))
        .transpose()?
        .unwrap_or_default();
    if let Some(sha) = seen.get(url) {
        return Ok(sha.clone());
    }
    let tmp = tempfile::tempdir_in(&dir)?;
    let file = tmp.path().join("download");
    let status = std::process::Command::new("curl")
        .args(["-fsSL", "--retry", "2", "--max-time", "120", "-o"])
        .arg(&file)
        .arg(url)
        .status()?;
    if !status.success() {
        return Err(format!("download of {url} failed").into());
    }
    let sha = sha256_file(&file)?;
    fs::rename(&file, dir.join(format!("{sha}.tar")))?;
    seen.insert(url.to_owned(), sha.clone());
    let mut out = tempfile::NamedTempFile::new_in(&dir)?;
    out.write_all(serde_json::to_string_pretty(&seen)?.as_bytes())?;
    out.persist(record)?;
    Ok(sha)
}

/// Field values are recorded as JSON; show JSON strings without quotes.
fn plain(values: &[String]) -> String {
    values
        .iter()
        .map(|v| serde_json::from_str::<String>(v).unwrap_or_else(|_| v.clone()))
        .collect::<Vec<_>>()
        .join(", ")
}

fn check() -> Result<()> {
    let pin = pinned();
    let now = github::tag_commit(&pin.tag)?;
    if now != pin.commit {
        return Err(format!(
            "pinned tag {} moved: it points to {now}, but {} was pinned",
            pin.tag, pin.commit
        )
        .into());
    }
    let latest = github::latest_release()?;
    if latest.tag == pin.tag {
        println!(
            "Up to date: naiveproxy {} (commit {}).",
            pin.tag, pin.commit
        );
        return Ok(());
    }
    let commit = github::tag_commit(&latest.tag)?;
    println!(
        "New release: naiveproxy {} (commit {commit}, published {}); pinned {}.",
        latest.tag, latest.published, pin.tag
    );
    println!(
        "Next: rivulet-conformance upstream compare {} (on macOS and in the Linux VM).",
        latest.tag
    );
    println!(
        "Upstream deletes the previous release's binaries when it publishes the next one; compare soon."
    );
    Ok(())
}

struct Options {
    base: Option<String>,
    target: Option<String>,
    quick: bool,
    samples: usize,
    allow_unverified: bool,
}

fn options(args: &[String]) -> Result<Options> {
    let mut o = Options {
        base: None,
        target: None,
        quick: false,
        samples: 32,
        allow_unverified: false,
    };
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--base" => o.base = Some(args.next().ok_or("--base needs a tag")?.clone()),
            "--quick" => o.quick = true,
            "--allow-unverified" => o.allow_unverified = true,
            "--samples" => {
                o.samples = args.next().ok_or("--samples needs a number")?.parse()?;
                if o.samples < 20 {
                    return Err("at least 20 samples required".into());
                }
            }
            tag if !tag.starts_with('-') && o.target.is_none() => o.target = Some(tag.into()),
            other => return Err(format!("unexpected argument {other}").into()),
        }
    }
    Ok(o)
}

fn latest_or(tag: Option<String>) -> Result<String> {
    match tag {
        Some(tag) => Ok(tag),
        None => Ok(github::latest_release()?.tag),
    }
}

async fn compare(o: Options) -> Result<()> {
    let platform = platform()?;
    let base = Version::resolve(&o.base.unwrap_or_else(|| pinned().tag.clone()))?;
    let target = Version::resolve(&latest_or(o.target)?)?;
    println!(
        "Comparing naiveproxy {} ({}) -> {} ({}) on {platform}",
        base.tag, base.commit, target.tag, target.commit
    );
    // Everything that needs GitHub comes first, so that a rate limit or
    // network failure ends the run before the long captures.
    println!("Comparing root stores, BoringSSL and upstream source");
    let (base_roots, target_roots) = (roots::load(&base.commit)?, roots::load(&target.commit)?);
    let mut root_store = roots::diff(&base_roots, &target_roots);
    root_store["rivulet_data_matches_target"] = json!(roots::data_matches(
        &target_roots,
        &target.tag,
        &target.commit
    )?);
    let (base_blocked, target_blocked) = (
        blocklist::load(&base.commit)?,
        blocklist::load(&target.commit)?,
    );
    let mut blocked = blocklist::diff(&base_blocked, &target_blocked);
    blocked["rivulet_data_matches_target"] = json!(blocklist::data_matches(
        &target_blocked,
        &target.tag,
        &target.commit
    )?);
    let (base_psl, target_psl) = (psl::load(&base.commit)?, psl::load(&target.commit)?);
    let mut suffixes = psl::diff(&base_psl, &target_psl);
    suffixes["rivulet_data_matches_target"] =
        json!(psl::data_matches(&target_psl, &target.tag, &target.commit)?);
    let (base_info, target_info) = (base.describe()?, target.describe()?);
    let boring_sys = source::against_boring_sys(&target.commit)?;
    let source = source::diff(&base.commit, &target.commit)?;

    let (base_binary, _) = obtain(&base, platform, o.allow_unverified);
    let (target_binary, official) = obtain(&target, platform, o.allow_unverified);
    println!("Base binary: {}", base_binary["status"]);
    println!("Target binary: {}", target_binary["status"]);

    let (clienthello, h2) = match official {
        None => {
            let skipped = json!({"skipped": "the target's official binary is unavailable"});
            (skipped.clone(), skipped)
        }
        Some(path) => {
            fetch::use_official(fetch::Official {
                path,
                tag: target.tag.clone(),
            })?;
            println!("Capturing {} ClientHellos from each client", o.samples);
            let clienthello = match crate::compare_hellos(o.samples).await {
                Ok(outcome) => json!({
                    "samples": o.samples,
                    "compared": outcome.compared,
                    "extension_orders": outcome.orders,
                    "ja4": {"official": plain(&outcome.ja4[0]), "rivulet": plain(&outcome.ja4[1])},
                    "mismatches": outcome.mismatches.iter().map(|m| json!({
                        "field": m.field, "official": m.official, "rivulet": m.rivulet
                    })).collect::<Vec<_>>(),
                }),
                Err(e) => json!({"error": e.to_string()}),
            };
            let h2 = if cfg!(target_os = "linux") {
                println!(
                    "Recording HTTP/2 scenarios{}",
                    if o.quick {
                        " (quick: no idle scenarios)"
                    } else {
                        ""
                    }
                );
                let groups = crate::h2::against_official(o.quick).await;
                json!({"quick": o.quick, "groups": groups.iter().map(|g| match &g.result {
                    Ok(r) => json!({"cases": g.cases, "compared": r.compared, "mismatches": r.mismatches}),
                    Err(e) => json!({"cases": g.cases, "error": e}),
                }).collect::<Vec<_>>()})
            } else {
                json!({"skipped": "the official client trusts the capture CA only on Linux (SSL_CERT_FILE); run in the Linux VM"})
            };
            (clienthello, h2)
        }
    };

    let result = json!({
        "platform": platform,
        "rivulet": {"profile": rivulet_tls::ChromeProfile::v154().upstream_tag(),
            "pinned_commit": pinned().commit},
        "base": base_info,
        "target": target_info,
        "binaries": {"base": base_binary, "target": target_binary},
        "clienthello": clienthello,
        "h2": h2,
        "root_store": root_store,
        "blocklist": blocked,
        "public_suffix": suffixes,
        "boring_sys": boring_sys,
        "source": source,
    });
    let dir = Path::new(OUTPUT).join(format!("{}..{}", base.tag, target.tag));
    fs::create_dir_all(&dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(&dir)?;
    serde_json::to_writer_pretty(&mut tmp, &result)?;
    tmp.persist(dir.join(format!("{platform}.json")))?;
    let summary = report::write(&dir)?;
    println!("{summary}");
    println!("Report: {}", dir.join("report.md").display());
    Ok(())
}

fn update(tag: Option<String>) -> Result<()> {
    let version = Version::resolve(&latest_or(tag)?)?;
    let run = version
        .run
        .as_ref()
        .ok_or("GitHub no longer lists the release build, so the executables cannot be verified")?;
    let mut platforms = BTreeMap::new();
    for platform in PLATFORMS {
        let asset = version
            .asset(platform)
            .ok_or_else(|| format!("{}: no {platform} asset", version.tag))?;
        let sha256 = asset
            .sha256
            .clone()
            .ok_or_else(|| format!("{}: no published digest", asset.name))?;
        let executable_sha256 = run
            .executables
            .get(&asset.name)
            .cloned()
            .ok_or_else(|| format!("{}: no published executable digest", asset.name))?;
        let archive = fetch::download(&asset.url, &sha256, "tar")?;
        let dir = Path::new(BINARIES).join(&version.tag).join(platform);
        verify_executable(
            &fetch::extract(&archive, "naive", &dir)?,
            &executable_sha256,
        )?;
        println!("Verified {}", asset.name);
        platforms.insert(
            platform.to_owned(),
            Archive {
                asset: asset.name.clone(),
                sha256,
                executable_sha256,
            },
        );
    }
    regenerate(&version.tag, &version.commit)?;
    let boringssl = source::boringssl(&version.commit)?;
    let pin = Pin {
        tag: version.tag.clone(),
        commit: version.commit.clone(),
        chrome: version.chrome.clone(),
        boringssl: boringssl["revision"]
            .as_str()
            .ok_or("no BoringSSL revision")?
            .to_owned(),
        build_run: run.id,
        platforms,
    };
    let mut tmp = tempfile::NamedTempFile::new_in("tools/conformance")?;
    tmp.write_all(serde_json::to_string_pretty(&pin)?.as_bytes())?;
    tmp.write_all(b"\n")?;
    tmp.persist(MANIFEST)?;
    println!(
        "Pinned naiveproxy {} (commit {}) in {MANIFEST}",
        pin.tag, pin.commit
    );
    println!(
        "Still manual, driven by `upstream compare`'s report:
  - crates/tls/src/profile.rs: the profile's name and doc comment (v{major}), and any ClientHello difference;
  - crates/protocols/naive: any HTTP/2 difference; re-capture specs/naive-h2.md with `h2` and update its source links;
  - boring-sys: follow the BoringSSL revision {revision} if the report shows TLS-relevant drift;
  - certificate verification changes outside the root store (net/cert/), which Rivulet does not mirror;
  - run `rivulet-conformance fetch`, `clienthello` and `h2 --client both` again, then the four workspace checks.",
        major = pin.chrome.split('.').next().unwrap_or("?"),
        revision = pin.boringssl,
    );
    Ok(())
}

/// Writes the data generated from Chromium's sources at `commit`: the root
/// store and certificate blocklist (`crates/tls/src/data`) and the public
/// suffix list (`crates/route/src/data`).
fn regenerate(tag: &str, commit: &str) -> Result<()> {
    let store = roots::load(commit)?;
    roots::write(&store, tag, commit)?;
    println!(
        "Regenerated {}/roots.pem and anchors.rs: {} trust anchors",
        roots::DATA,
        store.roots.len()
    );
    let blocked = blocklist::load(commit)?;
    blocklist::write(&blocked, tag, commit)?;
    println!(
        "Regenerated {}/blocklist.rs: {} blocked public keys",
        roots::DATA,
        blocked.len()
    );
    let suffixes = psl::load(commit)?;
    psl::write(&suffixes, tag, commit)?;
    println!(
        "Regenerated {}/public_suffix.rs: {} public suffix rules",
        psl::DATA,
        psl::count(&suffixes)
    );
    Ok(())
}

/// `upstream check | compare … | report DIR | update [TAG] | data`.
pub async fn run(args: &[String]) -> Result<()> {
    match args {
        [cmd] if cmd == "check" => check(),
        [cmd, rest @ ..] if cmd == "compare" => compare(options(rest)?).await,
        [cmd, dir] if cmd == "report" => {
            println!("{}", report::write(Path::new(dir))?);
            Ok(())
        }
        [cmd] if cmd == "update" => update(None),
        [cmd, tag] if cmd == "update" => update(Some(tag.clone())),
        [cmd] if cmd == "data" => {
            let pin = pinned();
            regenerate(&pin.tag, &pin.commit)
        }
        _ => Err("usage: upstream check | compare [--base TAG] [--quick] [--samples N] [--allow-unverified] [TAG] | report DIR | update [TAG] | data".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_digest_matches_one_shot_at_buffer_boundaries() -> Result<()> {
        let file = tempfile::NamedTempFile::new()?;
        let n = HASH_BUFFER_SIZE;
        let data: Vec<_> = (0..2 * n + 17).map(|i| (i % 251) as u8).collect();
        for len in [0, 1, n - 1, n, n + 1, 2 * n, data.len()] {
            let bytes = &data[..len];
            fs::write(file.path(), bytes)?;
            verify_executable(file.path(), &hex::encode(boring::sha::sha256(bytes)))?;
        }
        Ok(())
    }

    #[test]
    fn manifest_matches_the_generated_data() {
        let pin = pinned();
        assert_eq!(pin.tag, rivulet_tls::ChromeProfile::v154().upstream_tag());
        let anchors = include_str!("../../../../crates/tls/src/data/anchors.rs");
        let blocklist = include_str!("../../../../crates/tls/src/data/blocklist.rs");
        let suffixes = include_str!("../../../../crates/route/src/data/public_suffix.rs");
        for data in [anchors, blocklist, suffixes] {
            assert!(data.starts_with(&format!(
                "// Generated from naiveproxy {} (commit {})",
                pin.tag, pin.commit
            )));
        }
        for platform in PLATFORMS {
            assert!(pin.platforms.contains_key(platform), "{platform} unpinned");
        }
    }

    #[test]
    fn tags_are_validated() {
        assert!(valid_tag("v154.0.8037.49-5").is_ok());
        for bad in [
            "154.0.8037.49-5",
            "v154.0.8037-5",
            "v154.0.8037.49",
            "v1.2.3.4-x",
            "v1.2.3.4-1/..",
        ] {
            assert!(valid_tag(bad).is_err(), "{bad}");
        }
    }
}
