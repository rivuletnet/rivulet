//! Read-only access to the naiveproxy repository on GitHub through `curl`.
//!
//! Responses addressed by a commit or object SHA never change, so they are
//! cached under `github/` in the long-lived cache
//! ([`crate::fetch::cache_dir`]); tags, releases and workflow runs are
//! always fetched fresh. Set `GITHUB_TOKEN` to raise the
//! API rate limit (60 requests an hour without it); the token is passed to
//! curl on standard input, never on the command line.
use crate::Result;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    env, fs,
    io::Write,
    process::{Command, Stdio},
};

const REPO: &str = "klzgrad/naiveproxy";

fn is_sha(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Fetches `url`, returning the HTTP status and body.
fn curl(url: &str, api: bool) -> Result<(u16, Vec<u8>)> {
    let mut command = Command::new("curl");
    command.args([
        "-sSL",
        "--retry",
        "2",
        "--max-time",
        "120",
        "-w",
        "\n%{http_code}",
    ]);
    if api {
        command.args([
            "-H",
            "Accept: application/vnd.github+json",
            "-H",
            "X-GitHub-Api-Version: 2022-11-28",
        ]);
    }
    let token = env::var("GITHUB_TOKEN").ok().filter(|t| !t.is_empty());
    if token.is_some() {
        command.args(["-H", "@-"]);
    }
    let mut child = command
        .arg(url)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut stdin = child.stdin.take().ok_or("curl stdin")?;
    if let Some(token) = token {
        writeln!(stdin, "Authorization: Bearer {token}")?;
    }
    drop(stdin);
    let output = child.wait_with_output()?;
    if !output.status.success() {
        return Err(format!("curl {url} failed: {}", output.status).into());
    }
    let mut body = output.stdout;
    let split = body
        .iter()
        .rposition(|&b| b == b'\n')
        .ok_or("curl printed no status")?;
    let status = std::str::from_utf8(&body[split + 1..])?.trim().parse()?;
    body.truncate(split);
    Ok((status, body))
}

/// Fetches `url`, failing on any status but 200 (404 gives `None`).
fn get(url: &str, api: bool, immutable: bool) -> Result<Option<Vec<u8>>> {
    let key = hex::encode(boring::sha::sha256(url.as_bytes()));
    let cache = crate::fetch::cache_dir()?.join("github");
    let cached = cache.join(&key);
    let missing = cache.join(format!("{key}.404"));
    if immutable {
        if let Ok(body) = fs::read(&cached) {
            return Ok(Some(body));
        }
        if missing.exists() {
            return Ok(None);
        }
    }
    let (status, body) = curl(url, api)?;
    match status {
        200 => {}
        404 => {
            if immutable {
                fs::create_dir_all(&cache)?;
                fs::write(missing, b"")?;
            }
            return Ok(None);
        }
        403 | 429 if api && env::var_os("GITHUB_TOKEN").is_none() => {
            return Err(format!(
                "{url}: HTTP {status}, probably the API rate limit; set GITHUB_TOKEN"
            )
            .into());
        }
        _ => {
            let message = String::from_utf8_lossy(&body);
            return Err(format!("{url}: HTTP {status}: {}", message.trim()).into());
        }
    }
    if immutable {
        fs::create_dir_all(&cache)?;
        let mut tmp = tempfile::NamedTempFile::new_in(&cache)?;
        tmp.write_all(&body)?;
        tmp.persist(cached)?;
    }
    Ok(Some(body))
}

/// A GitHub REST API call on the naiveproxy repository.
fn api(path: &str, immutable: bool) -> Result<Option<Value>> {
    let url = format!("https://api.github.com/repos/{REPO}/{path}");
    get(&url, true, immutable)?
        .map(|body| Ok(serde_json::from_slice(&body)?))
        .transpose()
}

fn require(path: &str, immutable: bool) -> Result<Value> {
    api(path, immutable)?.ok_or_else(|| format!("GitHub: {path} not found").into())
}

/// A file at a commit, or `None` if the commit does not have it.
pub fn raw(commit: &str, path: &str) -> Result<Option<Vec<u8>>> {
    if !is_sha(commit) {
        return Err("raw files are only read at a commit SHA".into());
    }
    get(
        &format!("https://raw.githubusercontent.com/{REPO}/{commit}/{path}"),
        false,
        true,
    )
}

/// A text file that must exist at a commit.
pub fn text(commit: &str, path: &str) -> Result<String> {
    let bytes = raw(commit, path)?.ok_or_else(|| format!("{path} missing at {commit}"))?;
    Ok(String::from_utf8(bytes)?)
}

/// One downloadable file of a release.
#[derive(Debug, Clone)]
pub struct Asset {
    pub name: String,
    pub url: String,
    /// `sha256:<hex>` as computed by GitHub, absent on old releases.
    pub sha256: Option<String>,
}

/// A published release.
#[derive(Debug, Clone)]
pub struct Release {
    pub tag: String,
    pub published: String,
    pub assets: Vec<Asset>,
}

fn release_from(value: &Value) -> Result<Release> {
    let field = |v: &Value, k: &str| -> Result<String> {
        Ok(v[k]
            .as_str()
            .ok_or_else(|| format!("release without {k}"))?
            .to_owned())
    };
    let assets = value["assets"]
        .as_array()
        .ok_or("release without assets")?
        .iter()
        .map(|a| {
            Ok(Asset {
                name: field(a, "name")?,
                url: field(a, "browser_download_url")?,
                sha256: a["digest"]
                    .as_str()
                    .and_then(|d| d.strip_prefix("sha256:"))
                    .map(str::to_owned),
            })
        })
        .collect::<Result<_>>()?;
    Ok(Release {
        tag: field(value, "tag_name")?,
        published: field(value, "published_at")?,
        assets,
    })
}

/// The release GitHub marks as latest.
pub fn latest_release() -> Result<Release> {
    release_from(&require("releases/latest", false)?)
}

/// The release of `tag`, if one was published.
pub fn release(tag: &str) -> Result<Option<Release>> {
    api(&format!("releases/tags/{tag}"), false)?
        .map(|v| release_from(&v))
        .transpose()
}

/// The commit a tag points to now, following annotated tags.
pub fn tag_commit(tag: &str) -> Result<String> {
    let reference = require(&format!("git/ref/tags/{tag}"), false)?;
    let mut object = reference["object"].clone();
    while object["type"] == "tag" {
        let sha = object["sha"].as_str().ok_or("tag without SHA")?;
        object = require(&format!("git/tags/{sha}"), true)?["object"].clone();
    }
    match (object["type"].as_str(), object["sha"].as_str()) {
        (Some("commit"), Some(sha)) if is_sha(sha) => Ok(sha.to_owned()),
        _ => Err(format!("tag {tag} does not point to a commit").into()),
    }
}

/// The release build of a tag in naiveproxy's GitHub Actions.
#[derive(Debug, Clone)]
pub struct BuildRun {
    pub id: u64,
    pub commit: String,
    /// SHA-256 of each archive's `naive` executable, keyed by archive name.
    /// The build publishes them as artifact names, which outlive the
    /// release assets but expire after 90 days.
    pub executables: BTreeMap<String, String>,
}

/// The successful release build of `tag`, if GitHub still lists one.
pub fn build_run(tag: &str) -> Result<Option<BuildRun>> {
    let runs = require(
        &format!("actions/runs?event=release&branch={tag}&status=success&per_page=5"),
        false,
    )?;
    let Some(run) = runs["workflow_runs"]
        .as_array()
        .and_then(|runs| runs.iter().find(|r| r["head_branch"] == tag))
    else {
        return Ok(None);
    };
    let id = run["id"].as_u64().ok_or("run without id")?;
    let commit = run["head_sha"]
        .as_str()
        .ok_or("run without SHA")?
        .to_owned();
    let mut executables = BTreeMap::new();
    for page in 1.. {
        let artifacts = require(
            &format!("actions/runs/{id}/artifacts?per_page=100&page={page}"),
            false,
        )?;
        let list = artifacts["artifacts"].as_array().ok_or("no artifacts")?;
        for artifact in list {
            if let Some((archive, digest)) = artifact["name"]
                .as_str()
                .and_then(|n| n.split_once(" naive executable sha256 "))
            {
                executables.insert(archive.to_owned(), digest.to_owned());
            }
        }
        if list.len() < 100 {
            break;
        }
    }
    Ok(Some(BuildRun {
        id,
        commit,
        executables,
    }))
}

/// Git blob SHA-1s of every file under `dir` at `commit`.
pub fn tree(commit: &str, dir: &str) -> Result<BTreeMap<String, String>> {
    let mut sha = require(&format!("git/commits/{commit}"), true)?["tree"]["sha"]
        .as_str()
        .ok_or("commit without tree")?
        .to_owned();
    for component in dir.split('/') {
        let listing = require(&format!("git/trees/{sha}"), true)?;
        sha = listing["tree"]
            .as_array()
            .and_then(|entries| {
                entries
                    .iter()
                    .find(|e| e["path"] == component && e["type"] == "tree")
            })
            .and_then(|e| e["sha"].as_str())
            .ok_or_else(|| format!("{dir} missing at {commit}"))?
            .to_owned();
    }
    let listing = require(&format!("git/trees/{sha}?recursive=1"), true)?;
    if listing["truncated"] == true {
        return Err(format!("GitHub truncated the tree of {dir}").into());
    }
    Ok(listing["tree"]
        .as_array()
        .ok_or("tree without entries")?
        .iter()
        .filter(|e| e["type"] == "blob")
        .filter_map(|e| {
            Some((
                e["path"].as_str()?.to_owned(),
                e["sha"].as_str()?.to_owned(),
            ))
        })
        .collect())
}

/// First lines of the commits from `base` to `target`, or `None` when the
/// two have no common history (upstream rebases onto each new Chromium).
pub fn commits_between(base: &str, target: &str) -> Result<Option<Vec<String>>> {
    let Some(compare) = api(&format!("compare/{base}...{target}"), true)? else {
        return Ok(None);
    };
    Ok(Some(
        compare["commits"]
            .as_array()
            .ok_or("comparison without commits")?
            .iter()
            .filter_map(|c| {
                let sha = c["sha"].as_str()?;
                let message = c["commit"]["message"].as_str()?.lines().next()?;
                Some(format!("{} {message}", &sha[..10]))
            })
            .collect(),
    ))
}

/// Git's blob SHA-1 of `content`, comparable with [`tree`] entries.
pub fn blob_sha(content: &[u8]) -> String {
    let mut object = format!("blob {}\0", content.len()).into_bytes();
    object.extend_from_slice(content);
    hex::encode(boring::sha::sha1(&object))
}
