//! Renders `report.md` from the per-platform results of `upstream compare`.
//!
//! Platform-independent sections (versions, root store, BoringSSL, source)
//! come from the first result; wire comparisons are merged across
//! platforms, and a difference seen on only some of them is marked so.
use crate::Result;
use serde_json::Value;
use std::{collections::BTreeMap, fmt::Write, fs, path::Path};

const LIST: usize = 25;

fn s(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => "-".into(),
        v => v.to_string(),
    }
}

fn short(v: &str) -> String {
    if v.chars().count() > 120 {
        format!("{}…", v.chars().take(120).collect::<String>())
    } else {
        v.to_owned()
    }
}

/// Observed values are JSON texts; list them unquoted.
fn observed(v: &Value) -> String {
    v.as_array()
        .into_iter()
        .flatten()
        .map(|x| {
            let text = s(x);
            serde_json::from_str::<String>(&text).unwrap_or(text)
        })
        .collect::<Vec<_>>()
        .join(" | ")
}

fn len(v: &Value) -> usize {
    v.as_array().map_or(0, Vec::len)
}

fn list(out: &mut String, items: &[Value]) {
    for item in items.iter().take(LIST) {
        let _ = writeln!(out, "  - `{}`", short(&s(item)));
    }
    if items.len() > LIST {
        let _ = writeln!(out, "  - … {} more", items.len() - LIST);
    }
}

/// Where each wire difference was seen.
#[derive(Default)]
struct Seen {
    platforms: Vec<String>,
    official: String,
    rivulet: String,
}

fn only(seen: &Seen, all: &[String]) -> String {
    if all.len() > 1 && seen.platforms.len() < all.len() {
        format!(" (only on {})", seen.platforms.join(", "))
    } else {
        String::new()
    }
}

/// Writes `report.md` into `dir` and returns a one-paragraph summary.
pub fn write(dir: &Path) -> Result<String> {
    let mut results = vec![];
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.extension().is_some_and(|e| e == "json") {
            results.push(serde_json::from_str::<Value>(&fs::read_to_string(&path)?)?);
        }
    }
    results.sort_by_key(|r| s(&r["platform"]));
    let first = results.first().ok_or("no upstream compare results")?;
    let platforms: Vec<String> = results.iter().map(|r| s(&r["platform"])).collect();
    let (base, target) = (&first["base"], &first["target"]);

    let mut hello: BTreeMap<String, Seen> = BTreeMap::new();
    let mut hello_runs = vec![];
    let mut h2: BTreeMap<String, Seen> = BTreeMap::new();
    let mut h2_runs = vec![];
    // Platforms that ran each comparison; only these count for "only on".
    let (mut hello_ran, mut h2_ran) = (vec![], vec![]);
    for r in &results {
        let p = s(&r["platform"]);
        let c = &r["clienthello"];
        if !c["skipped"].is_string() && !c["error"].is_string() {
            hello_ran.push(p.clone());
        }
        hello_runs.push(match (&c["skipped"], &c["error"]) {
            (Value::String(why), _) => format!("{p}: skipped ({why})"),
            (_, Value::String(e)) => format!("{p}: failed ({e})"),
            _ => format!(
                "{p}: {} samples per client, {} fields compared, {} differ; JA4 official {} / Rivulet {}",
                s(&c["samples"]),
                s(&c["compared"]),
                len(&c["mismatches"]),
                s(&c["ja4"]["official"]),
                s(&c["ja4"]["rivulet"])
            ),
        });
        for m in c["mismatches"].as_array().into_iter().flatten() {
            let seen = hello.entry(s(&m["field"])).or_default();
            seen.platforms.push(p.clone());
            seen.official = observed(&m["official"]);
            seen.rivulet = observed(&m["rivulet"]);
        }
        let h = &r["h2"];
        if let Value::String(why) = &h["skipped"] {
            h2_runs.push(format!("{p}: skipped ({why})"));
            continue;
        }
        let groups = h["groups"].as_array().cloned().unwrap_or_default();
        h2_ran.push(p.clone());
        let compared: u64 = groups.iter().filter_map(|g| g["compared"].as_u64()).sum();
        let failed: Vec<_> = groups
            .iter()
            .filter(|g| g["error"].is_string())
            .map(|g| format!("{} ({})", s(&g["cases"]), short(&s(&g["error"]))))
            .collect();
        let differing: usize = groups.iter().map(|g| len(&g["mismatches"])).sum();
        h2_runs.push(format!(
            "{p}: {} scenario groups{}, {compared} facts compared, {differing} differ{}",
            groups.len(),
            if h["quick"] == true {
                " (quick: idle scenarios skipped)"
            } else {
                ""
            },
            if failed.is_empty() {
                String::new()
            } else {
                format!("; the official client failed {}", failed.join(", "))
            }
        ));
        for g in &groups {
            if let Value::String(e) = &g["error"] {
                let seen = h2
                    .entry(format!("{}: recording failed", s(&g["cases"])))
                    .or_default();
                seen.platforms.push(p.clone());
                seen.official = short(e);
            }
            for m in g["mismatches"].as_array().into_iter().flatten() {
                let text = s(m);
                let (head, detail) = text.split_once('\n').unwrap_or((&text, ""));
                // Runs differ only in their number; merge them.
                let key = head
                    .split_once(" run ")
                    .and_then(|(case, rest)| Some(format!("{case}: {}", rest.split_once(": ")?.1)))
                    .unwrap_or_else(|| head.to_owned());
                let seen = h2.entry(key).or_default();
                if !seen.platforms.contains(&p) {
                    seen.platforms.push(p.clone());
                }
                for line in detail.lines() {
                    let line = line.trim();
                    if let Some(v) = line.strip_prefix("official:") {
                        seen.official = v.trim().to_owned();
                    } else if let Some(v) = line.strip_prefix("rivulet:") {
                        seen.rivulet = v.trim().to_owned();
                    }
                }
            }
        }
    }

    let roots = &first["root_store"];
    let (added, removed, changed) = (
        len(&roots["added"]),
        len(&roots["removed"]),
        len(&roots["changed"]),
    );
    let data_matches = roots["rivulet_data_matches_target"] == true;
    // Results written before the blocklist was compared have no entry.
    let blocked = &first["blocklist"];
    let (blocked_added, blocked_removed) = (len(&blocked["added"]), len(&blocked["removed"]));
    let blocked_matches = blocked.is_null() || blocked["rivulet_data_matches_target"] == true;
    // Likewise the public suffix list.
    let suffixes = &first["public_suffix"];
    let (suffixes_added, suffixes_removed) = (len(&suffixes["added"]), len(&suffixes["removed"]));
    let suffixes_match = suffixes.is_null() || suffixes["rivulet_data_matches_target"] == true;
    let boring = &first["boring_sys"];
    let (b_ssl, t_ssl) = (&base["boringssl"], &target["boringssl"]);
    let areas = first["source"]["areas"]
        .as_object()
        .cloned()
        .unwrap_or_default();
    let area_count = |a: &Value| len(&a["changed"]) + len(&a["cited_changed"]);

    let mut out = String::new();
    let _ = writeln!(
        out,
        "# naiveproxy {} → {}\n\nGenerated by `rivulet-conformance upstream compare` on {}. Rivulet's profile is pinned to {} (commit `{}`).\n",
        s(&base["tag"]),
        s(&target["tag"]),
        platforms.join(", "),
        s(&first["rivulet"]["profile"]),
        s(&first["rivulet"]["pinned_commit"])
    );

    let _ = writeln!(out, "## What changes\n");
    let mut actions = vec![];
    if !hello.is_empty() {
        actions.push(format!(
            "**TLS fingerprint** (`crates/tls/src/profile.rs`): {} ClientHello fields differ from the target's official client.",
            hello.len()
        ));
    }
    if !h2.is_empty() {
        actions.push(format!(
            "**HTTP/2 and Naive behaviour** (`crates/protocols/naive`, then re-capture `specs/naive-h2.md`): {} facts differ.",
            h2.len()
        ));
    }
    if added + removed + changed > 0 || !data_matches {
        actions.push(format!(
            "**Root store data** (`crates/tls/src/data`, automatic): +{added} −{removed} ~{changed} anchors; {}.",
            if data_matches {
                "Rivulet's data already matches the target".to_owned()
            } else {
                format!("run `rivulet-conformance upstream update {}`", s(&target["tag"]))
            }
        ));
    }
    if blocked_added + blocked_removed > 0 || !blocked_matches {
        actions.push(format!(
            "**Certificate blocklist** (`crates/tls/src/data/blocklist.rs`, automatic): +{blocked_added} −{blocked_removed} blocked public keys; {}.",
            if blocked_matches {
                "Rivulet's data already matches the target".to_owned()
            } else {
                format!("run `rivulet-conformance upstream update {}`", s(&target["tag"]))
            }
        ));
    }
    if suffixes_added + suffixes_removed > 0 || !suffixes_match {
        actions.push(format!(
            "**Public suffix list** (`crates/route/src/data/public_suffix.rs`, automatic): +{suffixes_added} −{suffixes_removed} rules; {}.",
            if suffixes_match {
                "Rivulet's data already matches the target".to_owned()
            } else {
                format!("run `rivulet-conformance upstream update {}`", s(&target["tag"]))
            }
        ));
    }
    if b_ssl["revision"] != t_ssl["revision"] {
        actions.push(format!(
            "**BoringSSL** moved `{}` → `{}` (API {} → {}). `boring-sys` is a separate dependency: follow it only when the wire comparison or the file comparison below shows TLS-relevant drift.",
            s(&b_ssl["revision"]),
            s(&t_ssl["revision"]),
            s(&b_ssl["api_version"]),
            s(&t_ssl["api_version"])
        ));
    }
    for (name, area) in &areas {
        let n = area_count(area);
        if n > 0 && name != "boringssl" {
            actions.push(format!(
                "**Review upstream source**: {n} watched or cited files changed for {}.",
                s(&area["description"])
            ));
        }
    }
    if s(&base["chrome"]) != s(&target["chrome"]) {
        actions.push(format!(
            "**Chrome version** {} → {}: rename the profile and its doc comment in `crates/tls/src/profile.rs` (manual).",
            s(&base["chrome"]),
            s(&target["chrome"])
        ));
    }
    if actions.is_empty() {
        actions.push("Nothing: no wire, data or watched-source difference.".into());
    }
    for a in &actions {
        let _ = writeln!(out, "- {a}");
    }

    let _ = writeln!(out, "\n## Versions\n");
    let _ = writeln!(out, "| | Base | Target |\n| --- | --- | --- |");
    for (label, key) in [
        ("Tag", "tag"),
        ("Commit", "commit"),
        ("Chrome", "chrome"),
        ("Published", "published"),
        ("Release build", "build_run"),
    ] {
        let _ = writeln!(
            out,
            "| {label} | `{}` | `{}` |",
            s(&base[key]),
            s(&target[key])
        );
    }
    let _ = writeln!(
        out,
        "| BoringSSL | `{}` (API {}) | `{}` (API {}) |",
        s(&b_ssl["revision"]),
        s(&b_ssl["api_version"]),
        s(&t_ssl["revision"]),
        s(&t_ssl["api_version"])
    );

    let _ = writeln!(out, "\n## Official binaries\n");
    let _ = writeln!(
        out,
        "| Platform | Release | Status | Archive SHA-256 | Executable SHA-256 |\n| --- | --- | --- | --- | --- |"
    );
    for r in &results {
        for side in ["base", "target"] {
            let b = &r["binaries"][side];
            let status = match &b["reason"] {
                Value::String(why) => format!("{} ({why})", s(&b["status"])),
                _ => s(&b["status"]),
            };
            let _ = writeln!(
                out,
                "| {} | {} | {status} | `{}` | `{}` |",
                s(&r["platform"]),
                s(&r[side]["tag"]),
                s(&b["archive_sha256"]),
                s(&b["executable_sha256"])
            );
        }
    }

    for (title, runs, seen, ran) in [
        (
            "ClientHello: target official client vs Rivulet",
            &hello_runs,
            &hello,
            &hello_ran,
        ),
        (
            "HTTP/2: target official client vs Rivulet",
            &h2_runs,
            &h2,
            &h2_ran,
        ),
    ] {
        let _ = writeln!(out, "\n## {title}\n");
        for run in runs {
            let _ = writeln!(out, "- {run}");
        }
        if !seen.is_empty() {
            let _ = writeln!(out);
        }
        for (i, (key, v)) in seen.iter().enumerate() {
            if i == LIST * 2 {
                let _ = writeln!(out, "- … {} more (see the JSON results)", seen.len() - i);
                break;
            }
            let _ = writeln!(out, "- `{}`{}", short(key), only(v, ran));
            if !v.official.is_empty() || !v.rivulet.is_empty() {
                let shown = |x: &str| {
                    if x.is_empty() {
                        "(absent)".to_owned()
                    } else {
                        short(x)
                    }
                };
                let _ = writeln!(out, "  - official: `{}`", shown(&v.official));
                if !v.rivulet.is_empty() || !key.ends_with("recording failed") {
                    let _ = writeln!(out, "  - rivulet: `{}`", shown(&v.rivulet));
                }
            }
        }
    }

    let _ = writeln!(
        out,
        "\n## Root store\n\n{} → {} TLS trust anchors; Rivulet's generated data {} the target.\n",
        s(&roots["count"][0]),
        s(&roots["count"][1]),
        if data_matches {
            "matches"
        } else {
            "does not match"
        }
    );
    for (label, key) in [
        ("Added", "added"),
        ("Removed", "removed"),
        ("Constraints or IDs changed", "changed"),
    ] {
        let items: Vec<Value> = roots[key]
            .as_array()
            .into_iter()
            .flatten()
            .map(|r| {
                Value::String(format!(
                    "{} {}",
                    &s(&r["sha256"])[..16.min(s(&r["sha256"]).len())],
                    s(&r["name"])
                ))
            })
            .collect();
        if !items.is_empty() {
            let _ = writeln!(out, "- {label}:");
            list(&mut out, &items);
        }
    }

    if !blocked.is_null() {
        let _ = writeln!(
            out,
            "\n## Certificate blocklist\n\n{} → {} blocked public keys (`kSPKIBlockList`); Rivulet's generated data {} the target.\n",
            s(&blocked["count"][0]),
            s(&blocked["count"][1]),
            if blocked_matches {
                "matches"
            } else {
                "does not match"
            }
        );
        for (label, key) in [("Added", "added"), ("Removed", "removed")] {
            let items = blocked[key].as_array().cloned().unwrap_or_default();
            if !items.is_empty() {
                let _ = writeln!(out, "- {label}:");
                list(&mut out, &items);
            }
        }
    }

    if !suffixes.is_null() {
        let _ = writeln!(
            out,
            "\n## Public suffix list\n\n{} → {} rules (`effective_tld_names.dat`); Rivulet's generated data {} the target.\n",
            s(&suffixes["count"][0]),
            s(&suffixes["count"][1]),
            if suffixes_match {
                "matches"
            } else {
                "does not match"
            }
        );
        for (label, key) in [("Added", "added"), ("Removed", "removed")] {
            let items = suffixes[key].as_array().cloned().unwrap_or_default();
            if !items.is_empty() {
                let _ = writeln!(out, "- {label}:");
                list(&mut out, &items);
            }
        }
    }

    let ours = boring["api_version"].as_u64();
    let theirs = t_ssl["api_version"].as_u64();
    let _ = writeln!(
        out,
        "\n## BoringSSL in Rivulet\n\n{} (API {}, {} the target's API {}): {} identical files in `ssl/` and `include/openssl/`, {} differ (M changed, A only upstream, D only in boring-sys).\n",
        s(&boring["crate"]),
        s(&boring["api_version"]),
        match ours.zip(theirs) {
            Some((a, b)) if a > b => "newer than",
            Some((a, b)) if a < b => "older than",
            Some(_) => "same as",
            None => "compared with",
        },
        s(&t_ssl["api_version"]),
        s(&boring["identical_files"]),
        len(&boring["differing_files"])
    );
    list(
        &mut out,
        boring["differing_files"]
            .as_array()
            .map_or(&[], Vec::as_slice),
    );

    let _ = writeln!(out, "\n## Upstream source Rivulet depends on\n");
    let _ = writeln!(
        out,
        "{} upstream files are cited by Rivulet's code and specs. Changed files under each watched path (M, A, D):\n",
        s(&first["source"]["cited"])
    );
    for (name, area) in &areas {
        let _ = writeln!(
            out,
            "- **{name}** — {}: {} changed",
            s(&area["description"]),
            area_count(area)
        );
        let mut items = area["changed"].as_array().cloned().unwrap_or_default();
        items.extend(
            area["cited_changed"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|v| Value::String(format!("{} (cited)", s(v)))),
        );
        list(&mut out, &items);
    }
    let missing = first["source"]["cited_missing_in_target"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    if !missing.is_empty() {
        let _ = writeln!(out, "- Cited files missing in the target:");
        list(&mut out, &missing);
    }
    let _ = writeln!(out, "\n## Commits\n");
    match first["source"]["commits"].as_array() {
        Some(commits) => list(&mut out, commits),
        None => {
            let _ = writeln!(
                out,
                "No common history: upstream rebased onto a new Chromium, so every file above is compared by content."
            );
        }
    }
    fs::write(dir.join("report.md"), &out)?;
    Ok(format!(
        "{} → {} on {}: {} ClientHello and {} HTTP/2 differences; root store +{added} −{removed} ~{changed}; {} action items.",
        s(&base["tag"]),
        s(&target["tag"]),
        platforms.join(", "),
        hello.len(),
        h2.len(),
        if actions.len() == 1 && actions[0].starts_with("Nothing") {
            0
        } else {
            actions.len()
        }
    ))
}
