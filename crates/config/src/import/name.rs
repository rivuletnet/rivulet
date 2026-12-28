//! What to call a configuration downloaded from an address.
use base64ct::{Base64, Base64Unpadded, Encoding};
use std::time::Duration;

/// The longest name, in bytes: a profile's name is a file's.
const LONGEST: usize = 100;

/// The name in the headers of an answer: `profile-title`, which providers
/// send for clients to show, or the file name of `content-disposition`.
pub fn served_name(title: Option<&str>, disposition: Option<&str>) -> Option<String> {
    title
        .and_then(spelled)
        .or_else(|| disposition.and_then(file_name))
}

/// The name in the content itself, in a comment at its start such as
/// `#profile-title: …`, or `#!name=…` of a Surge profile.
pub fn written_name(text: &str) -> Option<String> {
    written(text, &["profile-title", "name"], spelled)
}

/// How often a provider wants to be asked again, in hours: in the header or,
/// without one, in the comment at the start of the content, both called
/// `profile-update-interval`.
pub fn given_interval(header: Option<Duration>, text: &str) -> Option<Duration> {
    header.or_else(|| written(text, &["profile-update-interval"], hours))
}

/// The value of `profile-update-interval`. What is no time says nothing.
/// The shortest is one hour, the least a whole number can ask for: the
/// answer is up to megabytes, and what is left of a quota changes no faster
/// than anyone looks. The longest is thirty days, or a mistake there would
/// end the updates.
pub fn hours(value: &str) -> Option<Duration> {
    let hours: f64 = value.trim().parse().ok()?;
    (hours.is_finite() && hours > 0.0)
        .then(|| Duration::from_secs_f64(hours.clamp(1.0, 30.0 * 24.0) * 3600.0))
}

/// What `read` makes of the first comment at the start of `text` with one of
/// `keys`.
fn written<T>(text: &str, keys: &[&str], read: impl Fn(&str) -> Option<T>) -> Option<T> {
    text.trim_start_matches('\u{feff}')
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .take_while(|line| line.starts_with(['#', '/', ';']))
        .take(30)
        .find_map(|line| {
            let line = line.trim_start_matches(['#', '/', ';', '!', ' ']);
            let (key, value) = line.split_once([':', '='])?;
            let key = key.trim();
            keys.iter()
                .any(|known| key.eq_ignore_ascii_case(known))
                .then(|| read(value))
                .flatten()
        })
}

/// The host an address names, when nothing says more.
pub fn address_name(url: &str) -> Option<String> {
    let url = url::Url::parse(url).ok()?;
    let host = url.host_str()?;
    usable(host.strip_prefix("www.").unwrap_or(host))
}

/// A header's text: as it is, percent-encoded, or `base64:…`.
fn spelled(value: &str) -> Option<String> {
    let value = value.trim();
    match value.split_once("base64:") {
        Some(("", encoded)) => {
            let bytes = Base64::decode_vec(encoded.trim())
                .or_else(|_| Base64Unpadded::decode_vec(encoded.trim()))
                .ok()?;
            usable(&String::from_utf8(bytes).ok()?)
        }
        _ => usable(&decoded(value)),
    }
}

fn file_name(disposition: &str) -> Option<String> {
    let mut plain = None;
    for part in disposition.split(';').skip(1) {
        let Some((key, value)) = part.split_once('=') else {
            continue;
        };
        let value = value.trim().trim_matches('"');
        match key.trim().to_ascii_lowercase().as_str() {
            // charset'language'value
            "filename*" => {
                let value = value.splitn(3, '\'').last().unwrap_or(value);
                if let Some(name) = stem(&decoded(value)) {
                    return Some(name);
                }
            }
            "filename" => plain = stem(&decoded(value)),
            _ => {}
        }
    }
    plain
}

fn stem(file: &str) -> Option<String> {
    let name = [".yaml", ".yml", ".jsonc", ".json", ".conf", ".txt"]
        .iter()
        .find_map(|end| file.strip_suffix(end))
        .unwrap_or(file);
    usable(name)
}

/// `value` without percent-encoding, or as it is when that is not text.
fn decoded(value: &str) -> std::borrow::Cow<'_, str> {
    percent_encoding::percent_decode_str(value)
        .decode_utf8()
        .unwrap_or(value.into())
}

/// `name` as a profile can have it.
fn usable(name: &str) -> Option<String> {
    let name: String = name
        .chars()
        .filter(|c| !c.is_control())
        .map(|c| {
            if matches!(c, '/' | '\\' | ':') {
                '-'
            } else {
                c
            }
        })
        .collect();
    let name = name.trim().trim_start_matches('.');
    let name = name[..name.floor_char_boundary(LONGEST)].trim();
    crate::valid_profile_name(name).then(|| name.to_owned())
}

/// `name`, or with a number after it when `taken` says it is in use.
pub fn free_name(name: &str, taken: impl Fn(&str) -> bool) -> String {
    let mut candidate = name.to_owned();
    let mut number = 2;
    while taken(&candidate) {
        let suffix = format!(" {number}");
        let stem = &name[..name.floor_char_boundary(LONGEST - suffix.len())];
        candidate = format!("{}{suffix}", stem.trim_end());
        number += 1;
    }
    candidate
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_provider_says_how_often_to_ask() {
        const HOUR: u64 = 3600;
        let given = |v| hours(v).map(|time| time.as_secs());
        assert_eq!(given("24"), Some(24 * HOUR));
        assert_eq!(given(" 1.5 "), Some(HOUR * 3 / 2));
        assert_eq!(given("0.01"), Some(HOUR));
        assert_eq!(given("1e9"), Some(30 * 24 * HOUR));
        for nothing in ["0", "-3", "", "24h", "NaN", "inf", "daily"] {
            assert_eq!(given(nothing), None, "{nothing}");
        }

        let body = "#profile-title: Example\n#profile-update-interval: 6\nss://x\n";
        let six = Some(Duration::from_secs(6 * HOUR));
        assert_eq!(given_interval(None, body), six);
        // The header is newer than what a cache in between has of the body.
        let header = Some(Duration::from_secs(12 * HOUR));
        assert_eq!(given_interval(header, body), header);
        assert_eq!(
            given_interval(None, "ss://x#profile-update-interval: 6"),
            None
        );
    }

    #[test]
    fn a_provider_names_its_configuration() {
        let title = |v| served_name(Some(v), Some("attachment; filename=other.yaml"));
        assert_eq!(title("Example Net").as_deref(), Some("Example Net"));
        assert_eq!(
            title("base64:5L6L5a2Q5py65Zy6").as_deref(),
            Some("例子机场")
        );
        assert_eq!(title("%E4%BE%8B%E5%AD%90").as_deref(), Some("例子"));
        assert_eq!(title("100%").as_deref(), Some("100%"));
        assert_eq!(title("a/b:c").as_deref(), Some("a-b-c"));
        // Nothing to show falls back to the next.
        assert_eq!(title("  ").as_deref(), Some("other"));

        let file = |v| served_name(None, Some(v));
        assert_eq!(
            file("attachment; filename=\"a.yaml\"; filename*=UTF-8''%E4%BE%8B%E5%AD%90.yaml")
                .as_deref(),
            Some("例子")
        );
        assert_eq!(
            file("attachment;filename=Example.v2").as_deref(),
            Some("Example.v2")
        );
        assert_eq!(file("inline"), None);

        assert_eq!(
            written_name("\n#profile-update-interval: 24\n#profile-title: base64:5L6L5a2Q5py65Zy6\n#name: x\nproxies: []")
                .as_deref(),
            Some("例子机场")
        );
        assert_eq!(
            written_name("#!name=Example\n[General]").as_deref(),
            Some("Example")
        );
        assert_eq!(written_name("proxies: []\n#name: late"), None);

        assert_eq!(
            address_name("https://www.feed.example/s?token=t").as_deref(),
            Some("feed.example")
        );
        assert_eq!(
            address_name("http://[2001:db8::1]/s").as_deref(),
            Some("[2001-db8--1]")
        );
    }

    #[test]
    fn a_name_in_use_gets_a_number() {
        let taken = ["a", "a 2"];
        assert_eq!(free_name("a", |n| taken.contains(&n)), "a 3");
        assert_eq!(free_name("b", |n| taken.contains(&n)), "b");
        let long = "长".repeat(33);
        let free = free_name(&long, |n| n == long);
        assert!(crate::valid_profile_name(&free), "{free}");
    }
}
