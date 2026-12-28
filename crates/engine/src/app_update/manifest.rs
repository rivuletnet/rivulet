use crate::download::{Fetched, Road};
use rivulet_config::rules::HttpUrl;
use rivulet_control::types::AppRelease;
use rivulet_core::tag::Tag;
use rivulet_tls::crypto;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub(super) const AGENT: &str = "Rivulet";
const MAX_MANIFEST: usize = 64 << 10;
const MAX_PACKAGE: u64 = 512 << 20;

pub(super) struct Source {
    pub url: HttpUrl,
    pub keys: Vec<[u8; 32]>,
    pub platform: &'static str,
}

pub(super) fn digest(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64
        || !text
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return None;
    }
    Some(std::array::from_fn(|i| {
        u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).unwrap()
    }))
}

impl Source {
    pub fn built_in() -> Option<Self> {
        #[derive(Deserialize)]
        struct Profile {
            url: String,
            keys: Vec<String>,
        }
        let profile: Profile = serde_json::from_str(include_str!("source.json")).ok()?;
        let platform = match (std::env::consts::OS, std::env::consts::ARCH) {
            ("linux", "x86_64") => "linux-x86_64",
            ("linux", "aarch64") => "linux-arm64",
            ("windows", "x86_64") => "windows-x86_64",
            ("macos", "aarch64") => "macos-arm64",
            ("android", "aarch64") => "android-arm64",
            _ => return None,
        };
        let url = HttpUrl::parse(&profile.url).ok()?;
        if (!url.tls && url.host != "127.0.0.1") || profile.keys.is_empty() {
            return None;
        }
        Some(Self {
            url,
            platform,
            keys: profile
                .keys
                .iter()
                .map(|s| digest(s))
                .collect::<Option<_>>()?,
        })
    }

    pub async fn fetch(&self, road: Road<'_>, tag: &Tag) -> Result<Option<Signed>, String> {
        let get = async |url: &HttpUrl, limit| match road
            .client(tag, limit, AGENT)
            .update_metadata(url)
            .await
        {
            Ok(Fetched::Content { body, .. }) => Ok(Some(body)),
            Err(e) if e.reason == rivulet_core::reason::Reason::download_not_found(404) => Ok(None),
            Ok(_) => Err("missing update data".into()),
            Err(e) => Err(e.message),
        };
        let mut sig = self.url.clone();
        let end = sig.path.find('?').unwrap_or(sig.path.len());
        sig.path.insert_str(end, ".sig");
        let Some(bytes) = get(&self.url, MAX_MANIFEST).await? else {
            return Ok(None);
        };
        let signature = get(&sig, 64).await?.ok_or("missing update signature")?;
        Ok(Some(Signed { bytes, signature }))
    }

    pub fn verify(&self, signed: &Signed, now: u64) -> Result<Option<Package>, String> {
        let valid = signed.bytes.len() <= MAX_MANIFEST
            && <&[u8; 64]>::try_from(signed.signature.as_slice()).is_ok_and(|sig| {
                self.keys
                    .iter()
                    .any(|key| crypto::ed25519_verify(key, &signed.bytes, sig))
            });
        if !valid {
            return Err("invalid update signature".into());
        }
        let manifest: Manifest =
            serde_json::from_slice(&signed.bytes).map_err(|_| "invalid update manifest")?;
        if manifest.published > now.saturating_add(3600) {
            return Err("future update manifest".into());
        }
        let current = version(env!("CARGO_PKG_VERSION"))?;
        let offered = version(&manifest.version)?;
        if offered < current {
            return Err("update version is older than this build".into());
        }
        if offered == current {
            return Ok(None);
        }
        let item: Artifact = serde_json::from_value(
            manifest
                .artifacts
                .get(self.platform)
                .ok_or("no package for this platform")?
                .clone(),
        )
        .map_err(|_| "invalid update package")?;
        let name = &item.filename;
        if !(1..=MAX_PACKAGE).contains(&item.size)
            || digest(&item.sha256).is_none()
            || name.is_empty()
            || name.len() > 160
            || name.starts_with('.')
            || name.ends_with('.')
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            || item.minimum_os.is_empty()
        {
            return Err("invalid update package metadata".into());
        }
        let url = self.url.join(item.url.as_deref().unwrap_or(name))?;
        if self.url.tls && !url.tls {
            return Err("insecure update URL".into());
        }
        let kernel = item
            .kernel
            .map(|kernel| {
                if !(1..=MAX_PACKAGE).contains(&kernel.size) {
                    return Err("invalid kernel size");
                }
                Ok(super::KernelSeal {
                    size: kernel.size,
                    hash: digest(&kernel.sha256).ok_or("invalid kernel digest")?,
                })
            })
            .transpose()?;
        Ok(Some(Package {
            kernel,
            url,
            release: AppRelease {
                version: manifest.version,
                published: manifest.published,
                summary: manifest.summary,
                filename: item.filename,
                size: item.size,
                sha256: item.sha256,
                minimum_os: item.minimum_os,
            },
        }))
    }
}

pub(super) fn version(text: &str) -> Result<[u32; 3], String> {
    let mut parts = text.split('.');
    let mut numbers = [0; 3];
    for n in &mut numbers {
        let part = parts.next().ok_or("invalid update version")?;
        *n = part.parse().map_err(|_| "invalid update version")?;
        if n.to_string() != part {
            return Err("invalid update version".into());
        }
    }
    if parts.next().is_some() {
        return Err("invalid update version".into());
    }
    Ok(numbers)
}

#[derive(Deserialize)]
struct Manifest {
    version: String,
    published: u64,
    summary: String,
    artifacts: BTreeMap<String, serde_json::Value>,
}

#[derive(Deserialize)]
struct Artifact {
    filename: String,
    url: Option<String>,
    size: u64,
    sha256: String,
    minimum_os: String,
    kernel: Option<Kernel>,
}

#[derive(Deserialize)]
struct Kernel {
    size: u64,
    sha256: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Signed {
    pub bytes: Vec<u8>,
    pub signature: Vec<u8>,
}

pub(super) struct Package {
    pub url: HttpUrl,
    pub kernel: Option<super::KernelSeal>,
    pub release: AppRelease,
}
