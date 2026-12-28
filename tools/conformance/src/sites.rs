//! Which registrable domains are one site, for `crates/engine/src/data/sites.txt`.
//!
//! Two public lists, each at the version pinned below, decide:
//!
//! - v2fly/domain-list-community: one file for each service or company, with
//!   its domains. Only the files that gather others by topic or country are
//!   left out, and only lines that name a whole registrable domain count.
//! - The Chrome UX Report's million most visited origins: whether people open
//!   pages of a domain, or whether it only carries what other pages load.
//!
//! The rules, the same for every file:
//!
//! 1. A domain people open pages of is a site of its own, and so is one the
//!    file marks `@ads`.
//! 2. Any other domain joins the opened site in its file whose name its own
//!    starts with (`claudeusercontent.com` joins `claude.ai`), the longest
//!    name first; without one, the file's main site; without that, it stays
//!    a site of its own.
//! 3. A file's main site has the file's name, else a name that starts with
//!    it, and is the most opened of those.
//!    How much the others are opened does not count: `x.com` is opened 50
//!    times as much as `twitter.com`, but so are `foxnews.com`, `cbsnews.com`
//!    and `capcut.com` next to `fox.com`, `cbs.com` and `bytedance.com`, and
//!    nothing in the lists tells a rename from a product.
//! 4. A file without an opened domain counts as part of the file that
//!    includes it when it is named after it (`bilibili-cdn`, `bilibili`).
//! 5. A domain two files place differently stays a site of its own.
use crate::{Result, fetch};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    io::Write,
    path::Path,
    process::Command,
};

const DATA: &str = "crates/engine/src/data/sites.txt";

const LISTS_COMMIT: &str = "2bf8665122405d576138a21d3c7d98858850b3ef";
const LISTS_SHA256: &str = "7f5606aaea22f7c33db5c13a48301ae04caff6083b025c30c1f335980f41f427";
const OPENED_MONTH: &str = "202611";
const OPENED_COMMIT: &str = "a0a59c5ec8d35e19975f04c456719b14769698d7";
const OPENED_SHA256: &str = "68ea8076febd92a87c13e7d9f66c00d66e35c8c8359b5ab7dfe3d56cd5f82d66";

/// A name shorter than this says too little to join a domain by it.
const NAME: usize = 4;

/// How much a domain is opened. Less is more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Opened {
    /// The best rank of any of its hosts.
    host: u32,
    /// The rank of its own home page, at the domain or its `www`.
    home: u32,
    /// How many of its hosts are listed.
    hosts: usize,
}

/// The first label of a domain.
fn name(domain: &str) -> &str {
    domain.split_once('.').map_or(domain, |(name, _)| name)
}

/// The registrable domain of `host`, when it has one.
fn site(host: &str) -> Option<&str> {
    rivulet_route::site_domain(host)
}

/// Reads the list of origins: `origin,rank` lines under a heading.
fn opened(csv: &str) -> Result<HashMap<String, Opened>> {
    let mut out: HashMap<String, Opened> = HashMap::new();
    for line in csv.lines().skip(1) {
        let (origin, rank) = line.rsplit_once(',').ok_or("origin without a rank")?;
        let rank = rank.parse()?;
        let host = origin.split_once("://").map_or(origin, |(_, host)| host);
        let host = host.split(':').next().unwrap_or(host);
        let Some(domain) = site(host) else { continue };
        let entry = out.entry(domain.to_owned()).or_insert(Opened {
            host: u32::MAX,
            home: u32::MAX,
            hosts: 0,
        });
        entry.host = entry.host.min(rank);
        entry.hosts += 1;
        if host == domain || host.strip_prefix("www.") == Some(domain) {
            entry.home = entry.home.min(rank);
        }
    }
    Ok(out)
}

/// One file of the lists.
#[derive(Debug, Default)]
struct File {
    /// Its registrable domains, and whether it marks them as advertising.
    domains: BTreeMap<String, bool>,
    /// The files it includes whole.
    includes: BTreeSet<String>,
}

fn file(text: &str) -> File {
    let mut out = File::default();
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or_default();
        let mut words = line.split_whitespace();
        let Some(rule) = words.next() else { continue };
        let marks: Vec<&str> = words.filter(|w| w.starts_with('@')).collect();
        match rule.split_once(':') {
            Some(("include", other)) if marks.is_empty() => {
                out.includes.insert(other.to_owned());
            }
            None | Some(("domain", _)) => {
                let domain = rule.strip_prefix("domain:").unwrap_or(rule);
                if site(domain) == Some(domain) {
                    *out.domains.entry(domain.to_owned()).or_default() |= marks.contains(&"@ads");
                }
            }
            _ => {}
        }
    }
    out
}

/// Whether a file gathers others by topic or country.
fn gathers(name: &str) -> bool {
    ["category-", "geolocation-", "tld-"]
        .iter()
        .any(|p| name.starts_with(p))
        || ["cn", "private"].contains(&name)
}

/// Puts the files without an opened domain into the one they belong to.
fn join_parts(
    files: BTreeMap<String, File>,
    opened: &HashMap<String, Opened>,
) -> BTreeMap<String, BTreeMap<String, bool>> {
    let whole = |part: &str| {
        let mut part = part.to_owned();
        while !files[&part].domains.keys().any(|d| opened.contains_key(d)) {
            let owner = files.iter().rev().find(|(owner, file)| {
                file.includes.contains(&part)
                    && part
                        .strip_prefix(owner.as_str())
                        .is_some_and(|rest| rest.starts_with('-'))
            });
            let Some((owner, _)) = owner else { break };
            part.clone_from(owner);
        }
        part
    };
    let mut out: BTreeMap<String, BTreeMap<String, bool>> = BTreeMap::new();
    for (name, file) in &files {
        let to = out.entry(whole(name)).or_default();
        for (domain, ads) in &file.domains {
            *to.entry(domain.clone()).or_default() |= ads;
        }
    }
    out
}

/// The main site of a file, among its opened domains.
fn main_site<'a>(
    file: &str,
    sites: &[&'a str],
    opened: &HashMap<String, Opened>,
) -> Option<&'a str> {
    by_name(file, sites, opened).or_else(|| {
        let named = sites.iter().copied().filter(|d| name(d).starts_with(file));
        named.min_by_key(|d: &&'a str| (opened[*d].host, Reverse(opened[*d].hosts), *d))
    })
}

/// The site called `wanted` whose home page is opened most.
fn by_name<'a>(
    wanted: &str,
    sites: &[&'a str],
    opened: &HashMap<String, Opened>,
) -> Option<&'a str> {
    let named = sites.iter().copied().filter(|d| name(d) == wanted);
    named.min_by_key(|d: &&'a str| {
        let o = opened[*d];
        (o.home, o.host, Reverse(o.hosts), *d)
    })
}

/// The domains that count as part of another site, with that site.
fn group(
    files: BTreeMap<String, File>,
    opened: &HashMap<String, Opened>,
) -> BTreeMap<String, String> {
    let mut placed: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (file, domains) in join_parts(files, opened) {
        let sites: Vec<&str> = domains
            .iter()
            .filter(|(d, ads)| !**ads && opened.contains_key(*d))
            .map(|(d, _)| d.as_str())
            .collect();
        let main = main_site(&file, &sites, opened);
        for (domain, ads) in &domains {
            let of = if *ads || opened.contains_key(domain) {
                None
            } else {
                let own = name(domain);
                (NAME..=own.len())
                    .rev()
                    .filter_map(|n| own.get(..n))
                    .find_map(|start| by_name(start, &sites, opened))
                    .or(main)
            };
            placed
                .entry(domain.clone())
                .or_default()
                .insert(of.unwrap_or(domain).to_owned());
        }
    }
    placed
        .into_iter()
        .filter(|(_, of)| of.len() == 1)
        .filter_map(|(domain, of)| Some((domain, of.into_iter().next()?)))
        .filter(|(domain, of)| domain != of)
        .collect()
}

/// `crates/engine/src/data/sites.txt`: a heading in comments, then a line for
/// each domain that is part of another site, sorted.
fn render(table: &BTreeMap<String, String>, license: &str) -> String {
    let mut out = format!(
        "# Generated by rivulet-conformance sites, by the rules in tools/conformance/src/sites.rs.\n\
         # Each line: a registrable domain and the site it is part of.\n\
         #\n\
         # From https://github.com/v2fly/domain-list-community (commit {LISTS_COMMIT}):\n"
    );
    for line in license.trim().lines() {
        out += format!("# {line}").trim_end();
        out.push('\n');
    }
    out += &format!(
        "#\n\
         # and the Chrome UX Report of {OPENED_MONTH} (https://developer.chrome.com/docs/crux) by Google,\n\
         # licensed under CC BY 4.0 (https://creativecommons.org/licenses/by/4.0/), as\n\
         # https://github.com/zakird/crux-top-lists keeps it (commit {OPENED_COMMIT}).\n"
    );
    for (domain, of) in table {
        out += &format!("{domain} {of}\n");
    }
    out
}

/// What `program` prints about a downloaded archive.
fn unpacked(program: &str, args: &[&str], archive: &Path) -> Result<String> {
    let output = Command::new(program).args(args).arg(archive).output()?;
    if !output.status.success() {
        return Err(format!("{program} cannot read {}", archive.display()).into());
    }
    Ok(String::from_utf8(output.stdout)?)
}

/// `sites`: writes the table again from the pinned versions.
pub fn run() -> Result<()> {
    let lists = fetch::download(
        &format!("https://codeload.github.com/v2fly/domain-list-community/tar.gz/{LISTS_COMMIT}"),
        LISTS_SHA256,
        "tar",
    )?;
    let origins = fetch::download(
        &format!(
            "https://raw.githubusercontent.com/zakird/crux-top-lists/{OPENED_COMMIT}/data/global/{OPENED_MONTH}.csv.gz"
        ),
        OPENED_SHA256,
        "gz",
    )?;
    let opened = opened(&unpacked("gzip", &["-dc"], &origins)?)?;
    let tmp = tempfile::tempdir()?;
    let directory = tmp.path().to_str().ok_or("temporary directory")?;
    unpacked(
        "tar",
        &["-x", "--strip-components", "1", "-C", directory, "-f"],
        &lists,
    )?;
    let mut files = BTreeMap::new();
    for entry in fs::read_dir(tmp.path().join("data"))? {
        let entry = entry?;
        let name = entry.file_name().into_string().map_err(|_| "file name")?;
        if !gathers(&name) {
            files.insert(name, file(&fs::read_to_string(entry.path())?));
        }
    }
    let (read, table) = (files.len(), group(files, &opened));
    let license = fs::read_to_string(tmp.path().join("LICENSE"))?;
    let parent = Path::new(DATA).parent().ok_or("no directory")?;
    fs::create_dir_all(parent)?;
    let mut out = tempfile::NamedTempFile::new_in(parent)?;
    out.write_all(render(&table, &license).as_bytes())?;
    out.persist(DATA)?;
    println!(
        "Regenerated {DATA}: {} domains are part of {} sites, from {read} files and {} opened domains",
        table.len(),
        table.values().collect::<BTreeSet<_>>().len(),
        opened.len()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grouped(files: &[(&str, &str)], origins: &str) -> Vec<(String, String)> {
        let files = files.iter().map(|(n, text)| ((*n).to_owned(), file(text)));
        let opened = opened(&format!("origin,rank\n{origins}")).unwrap();
        group(files.collect(), &opened).into_iter().collect()
    }
    fn pair(domain: &str, of: &str) -> (String, String) {
        (domain.to_owned(), of.to_owned())
    }

    #[test]
    fn only_domains_nobody_opens_join_a_site() {
        let company = "acme.com\nshop.com # a shop\nacmecdn.net\nimg.net @cn\nshopimages.net\ntrack.net @ads\n\
                       full:one.com\nwww.two.com\nregexp:^a\\.three\\.com$\n";
        let origins =
            "https://www.acme.com,1000\nhttps://m.shop.com,50000\nhttps://track.net,1000\n";
        assert_eq!(
            grouped(&[("acme", company)], origins),
            [
                pair("acmecdn.net", "acme.com"),
                pair("img.net", "acme.com"),
                pair("shopimages.net", "shop.com"),
            ]
        );
        // Nobody opens the company's own domain: nothing says whose the rest is.
        assert_eq!(
            grouped(&[("acme", company)], "https://m.shop.com,50000\n"),
            [pair("shopimages.net", "shop.com")]
        );
    }

    #[test]
    fn the_main_site_has_the_name_of_the_file() {
        let origins = "https://app.acme.net,1000\nhttps://acme.com,50000\nhttps://acme.net,100000\nhttps://acmestore.com,1000\nhttps://x.com,1000\n";
        let of = |text| grouped(&[("acme", text)], origins);
        let all = "acme.net\nacme.com\nacmestore.com\nx.com\ncdn.net";
        assert_eq!(of(all), [pair("cdn.net", "acme.com")]);
        assert_eq!(
            of("acmestore.com\nx.com\ncdn.net"),
            [pair("cdn.net", "acmestore.com")]
        );
        assert_eq!(of("x.com\ncdn.net"), []);
    }

    #[test]
    fn a_part_named_after_its_file_counts_with_it() {
        let origins = "https://acme.com,1000\nhttps://game.com,1000\n";
        let files = [
            (
                "acme",
                "acme.com\ninclude:acme-cdn\ninclude:other\ninclude:acme-game",
            ),
            ("acme-cdn", "img.net"),
            ("acme-game", "game.com\ngameimg.net"),
            ("other", "else.net"),
        ];
        assert_eq!(
            grouped(&files, origins),
            [pair("gameimg.net", "game.com"), pair("img.net", "acme.com")]
        );
    }

    #[test]
    fn a_domain_two_files_place_differently_stays_alone() {
        let origins = "https://one.com,1000\nhttps://two.com,1000\n";
        let files = [("one", "one.com\ncdn.net"), ("two", "two.com\ncdn.net")];
        assert_eq!(grouped(&files, origins), []);
    }
}
