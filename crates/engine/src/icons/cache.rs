//! A private, bounded disk cache. The file contains the image and its
//! validators together so a crash cannot pair two versions of an asset.
use super::discover::{self, Outcome};
use crate::download::Validators;
use base64ct::{Base64, Encoding};
use rivulet_control::types::InsightIcon;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
};

/// Directory under the cache directory. Entries written while every icon
/// request pinned a locally resolved address (`icons-v1`) may record
/// failures caused by a polluted local answer; those written while a check
/// could end without reading the home page (`icons-v2`) would keep the site
/// without a name until they expire. Neither is reused.
pub(super) const DIR: &str = "icons-v3";
const RETIRED: &[&str] = &["icons-v1", "icons-v2"];
const DAY: u64 = 86_400_000;
const TTL: u64 = 14 * DAY;
pub(super) const STALE_LIMIT: u64 = 60 * DAY;
const MAX_FILES: usize = 128;
const FILE_LIMIT: u64 = 192 << 10;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Asset {
    pub url: String,
    pub validators: Validators,
    pub image: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct Entry {
    pub asset: Option<Asset>,
    verified: u64,
    checked: u64,
    wait: u64,
    failures: u8,
}

impl Entry {
    pub fn fresh(&self, now: u64) -> bool {
        self.checked <= now && now - self.checked < self.wait
    }

    pub fn reply(&self, domain: &str, now: u64) -> InsightIcon {
        let asset = self
            .asset
            .as_ref()
            .filter(|_| self.verified <= now && now - self.verified < STALE_LIMIT);
        InsightIcon {
            service: Some(domain.into()),
            domain: domain.into(),
            image: asset.map(|a| a.image.clone()),
            verified_ms: asset.map(|_| self.verified),
        }
    }

    pub fn update(&mut self, result: Outcome, now: u64) {
        self.checked = now;
        self.wait = match result {
            Outcome::New(asset) => {
                self.asset = Some(asset);
                self.verified = now;
                self.failures = 0;
                TTL
            }
            Outcome::Unchanged => {
                self.verified = now;
                self.failures = 0;
                TTL
            }
            Outcome::Missing => {
                self.failures = 0;
                DAY
            }
            Outcome::Failed => {
                self.failures = self.failures.saturating_add(1);
                ((5 * 60_000) << (self.failures - 1).min(7)).min(6 * 3_600_000)
            }
        };
        if self.verified > now || now - self.verified >= STALE_LIMIT {
            self.asset = None;
        }
    }
}

/// Removes directories of earlier formats, best effort.
pub(super) fn retire(cache_dir: &Path) {
    for name in RETIRED {
        let dir = cache_dir.join(name);
        if fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

pub(super) fn path(dir: &Path, domain: &str) -> PathBuf {
    let digest = rivulet_tls::crypto::blake3_hash(&[domain.as_bytes()]);
    let hash: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    dir.join(format!("{hash}.json"))
}

pub(super) fn read(file: &Path, domain: &str) -> Option<Entry> {
    let metadata = fs::symlink_metadata(file).ok()?;
    if !metadata.is_file() || metadata.len() > FILE_LIMIT {
        return None;
    }
    let mut bytes = Vec::new();
    fs::File::open(file)
        .ok()?
        .take(FILE_LIMIT + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > FILE_LIMIT {
        return None;
    }
    let entry: Entry = serde_json::from_slice(&bytes).ok()?;
    if entry.wait > TTL || entry.verified > entry.checked {
        return None;
    }
    if let Some(asset) = &entry.asset {
        discover::asset_url(domain, &asset.url)?;
        if !discover::valid_image(&Base64::decode_vec(&asset.image).ok()?)
            || !discover::safe_validators(&asset.validators)
        {
            return None;
        }
    }
    Some(entry)
}

pub(super) fn save(dir: &Path, domain: &str, entry: &Entry) -> io::Result<()> {
    let bytes = serde_json::to_vec(entry)?;
    if bytes.len() as u64 > FILE_LIMIT {
        return Ok(());
    }
    fs::create_dir_all(dir)?;
    let file = path(dir, domain);
    let mut files = Vec::new();
    for item in fs::read_dir(dir)? {
        let item = item?;
        if item.path() == file || !item.file_type()?.is_file() {
            continue;
        }
        let name = item.file_name();
        let Some(name) = name.to_str() else { continue };
        if name.split_once(".json").is_some_and(|(hash, tail)| {
            hash.len() == 64
                && hash.bytes().all(|b| b.is_ascii_hexdigit())
                && (tail.is_empty() || tail.starts_with(".tmp-"))
        }) {
            files.push((item.metadata()?.modified()?, item.path()));
            if files.len() >= MAX_FILES * 2 {
                return Ok(());
            }
        }
    }
    files.sort_unstable();
    for (_, old) in files.iter().take(files.len().saturating_sub(MAX_FILES - 1)) {
        fs::remove_file(old)?;
    }
    crate::remote::write_atomic_file(&file, &bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replies_preserve_the_last_successful_verification() {
        let mut entry = Entry::default();
        let key = "example.org";
        let first = 1_800_000_000_123;
        let reply = |entry: &Entry, now| serde_json::to_value(entry.reply(key, now)).unwrap();
        entry.update(
            Outcome::New(Asset {
                url: "https://example.org/icon.png".into(),
                validators: Validators::default(),
                image: "AQ==".into(),
            }),
            first,
        );
        assert_eq!(reply(&entry, first + TTL - 1)["verified_ms"], first);
        let verified = first + TTL;
        entry.update(Outcome::Unchanged, verified);
        assert_eq!(reply(&entry, verified)["verified_ms"], verified);
        entry.update(Outcome::Failed, verified + TTL);
        assert_eq!(reply(&entry, verified + TTL + 1)["verified_ms"], verified);
        entry.update(Outcome::Missing, verified + TTL + DAY);
        let stale = reply(&entry, verified + STALE_LIMIT - 1);
        assert_eq!(stale["image"], "AQ==");
        assert_eq!(stale["verified_ms"], verified);
        for now in [verified - 1, verified + STALE_LIMIT] {
            let unavailable = reply(&entry, now);
            assert!(unavailable.get("image").is_none());
            assert!(unavailable.get("verified_ms").is_none());
        }
    }

    #[test]
    fn bound_disk_usage_and_reject_damaged_or_foreign_assets() {
        let dir = tempfile::tempdir().unwrap();
        let mut entry = Entry::default();
        entry.update(Outcome::Missing, 10);
        for i in 0..=MAX_FILES {
            save(dir.path(), &format!("{i}.org"), &entry).unwrap();
        }
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), MAX_FILES);
        let key = format!("{MAX_FILES}.org");
        let file = path(dir.path(), &key);
        assert!(read(&file, &key).unwrap().fresh(20));
        fs::write(&file, b"{").unwrap();
        assert!(read(&file, &key).is_none());
        let mut png = io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(32, 32, image::Rgba([5, 2, 1, 255]))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        entry.update(
            Outcome::New(Asset {
                url: "https://other.org/a".into(),
                validators: Validators::default(),
                image: Base64::encode_string(png.get_ref()),
            }),
            30,
        );
        save(dir.path(), &key, &entry).unwrap();
        assert!(read(&file, &key).is_none());
        assert!(entry.reply(&key, 30 + STALE_LIMIT).image.is_none());
    }
}
