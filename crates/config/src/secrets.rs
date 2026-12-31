//! Hiding credentials in what is shown: the replies and events the command
//! line prints, and the configuration text in them.
//!
//! What counts as a credential comes from the configuration's schema
//! (`x-rivulet-secret`): one test refuses a mark that is not hidden here,
//! and another a new text field that is neither marked nor listed as
//! public. Addresses hide by default: a subscription's token can be anywhere
//! behind the host, so only the host shows except in the few places named
//! here. A hidden value reads [`REDACTED`]; a configuration that still holds
//! one is refused.
use crate::{
    Diagnostic,
    control::{REDACTED, REDACTED_QUERY, hide_query, string_end},
    source::{self, Node},
};
use regex::{Captures, Regex};
use serde_json::Value;
use std::{borrow::Cow, sync::LazyLock};

/// Fields whose address is there for a person to open.
const OPENED: [&str; 3] = ["$schema", "login_url", "portal"];
/// Request headers that carry no credential.
const PLAIN_HEADERS: [&str; 2] = ["host", "user-agent"];

/// The fields the schema marks as secrets. Listed here because building the
/// schema takes over a megabyte, and every start of the kernel reads them;
/// a test keeps them equal to the marks.
const SECRETS: [&str; 8] = [
    "auth_key",
    "password",
    "password_hash",
    "pre_shared_key",
    "private_key",
    "psk",
    "relay_password",
    "uuid",
];
/// The maps whose values the schema marks as secrets, such as request headers.
const SECRET_MAPS: [&str; 1] = ["headers"];

/// Addresses in text, up to a space, a quote or an escape.
static ADDRESS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"[A-Za-z][A-Za-z0-9+.-]*://[^\s"'`\\<>]+"#).expect("valid expression")
});
/// A secret field written as JSON inside other text.
static QUOTED: LazyLock<Regex> = LazyLock::new(|| {
    let names = format!("{}|relay-password", SECRETS.join("|"));
    Regex::new(&format!(
        r#"(\\?"(?:{names})\\?"\s*:\s*\\?")(?:[^"\\]|\\[^"])*"#
    ))
    .expect("valid expression")
});
/// Where comments are shown and written apart from the text they are in.
const COMMENTS: [&str; 5] = ["above", "below", "beside", "comment", "note"];
/// A secret field written any way in a comment: in quotes up to the other
/// one, or else up to what can end it.
static NOTED: LazyLock<Regex> = LazyLock::new(|| {
    let names = SECRETS.join("|");
    Regex::new(&format!(
        r#"(?i)(\b(?:{names})\\?["']?\s*[:=：]\s*)(?:(\\?")(?:[^"\\]|\\[^"])+|(')[^']+|[^\s"',;}}]+)"#
    ))
    .expect("valid expression")
});

/// How a string is read.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// The whole string is a credential.
    Secret,
    /// The address of a rule set or of the latency test: usually public, but
    /// its query can carry a token.
    Download,
    /// An address to open, shown whole.
    Opened,
    /// A comment.
    Comment,
    /// Anything else.
    Text,
}

/// Takes a string of a document: the keys and indices leading to it, how it
/// is read, and the string.
type Found<'a, 'f> = dyn FnMut(&[Cow<'a, str>], Kind, &'a str) + 'f;

/// Calls `found` with every string of `value`.
fn strings<'a>(value: &'a Value, found: &mut Found<'a, '_>) {
    fn visit<'a>(
        value: &'a Value,
        kind: Kind,
        path: &mut Vec<Cow<'a, str>>,
        found: &mut Found<'a, '_>,
    ) {
        match value {
            Value::String(text) if text.is_empty() => {}
            Value::String(text) => found(path, kind, text),
            Value::Object(map) => {
                // Both the configured rule set and its status.
                let rule_set = map.contains_key("format") && map.contains_key("type");
                let tested = map.contains_key("tested_at_ms");
                let headers = path.last().is_some_and(|k| SECRET_MAPS.contains(&&**k));
                for (key, child) in map {
                    let kind = match key.as_str() {
                        _ if kind == Kind::Secret => kind,
                        k if SECRETS.contains(&k) || k == "relay-password" => Kind::Secret,
                        k if headers && !PLAIN_HEADERS.contains(&&*k.to_ascii_lowercase()) => {
                            Kind::Secret
                        }
                        k if OPENED.contains(&k) => Kind::Opened,
                        "url" | "source" if rule_set => Kind::Download,
                        "url" if tested => Kind::Download,
                        "latency_test" => Kind::Download,
                        k if COMMENTS.contains(&k) => Kind::Comment,
                        // That of one rule.
                        "text" if map.contains_key("index") => Kind::Comment,
                        _ => kind,
                    };
                    path.push(Cow::Borrowed(key));
                    visit(child, kind, path, found);
                    path.pop();
                }
            }
            Value::Array(items) => {
                for (i, child) in items.iter().enumerate() {
                    path.push(Cow::Owned(i.to_string()));
                    visit(child, kind, path, found);
                    path.pop();
                }
            }
            _ => {}
        }
    }
    visit(value, Kind::Text, &mut Vec::new(), found);
}

/// The JSON Pointer to `path`.
fn pointer(path: &[Cow<'_, str>]) -> String {
    path.iter()
        .map(|key| format!("/{}", key.replace('~', "~0").replace('/', "~1")))
        .collect()
}

/// What replaces the strings of `value` that show a credential, by pointer.
fn hidden(value: &Value) -> Vec<(String, String)> {
    let mut out = Vec::new();
    strings(value, &mut |path, kind, text| {
        let shown = match kind {
            Kind::Secret => Cow::Borrowed(REDACTED),
            Kind::Opened => return,
            Kind::Download if text.contains("://") => {
                Cow::Owned(hide_query(&without_userinfo(text)))
            }
            Kind::Comment => match hide_text(text) {
                Cow::Borrowed(text) => hide_noted(text),
                Cow::Owned(text) => Cow::Owned(hide_noted(&text).into_owned()),
            },
            Kind::Download | Kind::Text => hide_text(text),
        };
        if shown != text {
            out.push((pointer(path), shown.into_owned()));
        }
    });
    out
}

/// `url` without a user name and password before the host.
fn without_userinfo(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_owned();
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    match rest[..end].rfind('@') {
        Some(at) => format!("{scheme}://{}", &rest[at + 1..]),
        None => url.to_owned(),
    }
}

/// `url` with everything but the scheme, host and port hidden. A host that
/// cannot be one, as in share links that encode the whole node, is hidden too.
fn hide_address(url: &str) -> String {
    if url == crate::latency::DEFAULT_URL {
        return url.to_owned();
    }
    let url = without_userinfo(url);
    let Some((scheme, rest)) = url.split_once("://") else {
        return url;
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (host, tail) = rest.split_at(end);
    let web = scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https");
    if !web && !host.contains(['.', ':']) {
        return format!("{scheme}://{REDACTED}");
    }
    match tail {
        "" | "/" => url,
        _ => format!("{scheme}://{host}/{REDACTED}"),
    }
}

fn hide_addresses(text: &str) -> Cow<'_, str> {
    ADDRESS.replace_all(text, |found: &Captures<'_>| {
        let found = &found[0];
        // The punctuation of the sentence around it.
        let url = found.trim_end_matches(['.', ',', ':', ';']);
        let url = if url.contains('(') {
            url
        } else {
            url.trim_end_matches(')')
        };
        format!("{}{}", hide_address(url), &found[url.len()..])
    })
}

/// A comment without the secrets written in it.
fn hide_noted(comment: &str) -> Cow<'_, str> {
    NOTED.replace_all(comment, format!("${{1}}${{2}}${{3}}{REDACTED}"))
}

/// The comments of JSONC `text`, as byte ranges.
fn comments(text: &str) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let end = match &bytes[i..] {
            [b'"', ..] => {
                i = string_end(text, i);
                continue;
            }
            [b'/', b'/', ..] => text[i..].find('\n').map_or(text.len(), |n| i + n),
            [b'/', b'*', ..] => text[i + 2..].find("*/").map_or(text.len(), |n| i + n + 4),
            _ => {
                i += 1;
                continue;
            }
        };
        out.push((i, end));
        i = end;
    }
    out
}

/// `text` with its credentials hidden, or as it is without any. In
/// configuration text the comments and layout stay, and so does the number
/// of lines; text that starts like a configuration and does not parse is
/// replaced entirely.
pub fn hide_text(text: &str) -> Cow<'_, str> {
    if !text.contains("://") && !SECRETS.iter().chain(&SECRET_MAPS).any(|n| text.contains(n)) {
        return Cow::Borrowed(text);
    }
    let document = text.contains('{').then(|| source::parse(text));
    match document {
        Some(Ok(doc)) if doc.value.is_object() || doc.value.is_array() => {
            let mut spans = Vec::new();
            for (path, shown) in hidden(&doc.value) {
                if let Some(start) = doc.value_offset(&path) {
                    let shown = Value::String(shown).to_string();
                    spans.push((start, string_end(text, start), shown));
                }
            }
            for (start, end) in comments(text) {
                let comment = &text[start..end];
                let shown = hide_addresses(comment);
                let shown = hide_noted(&shown);
                if shown != comment {
                    spans.push((start, end, shown.into_owned()));
                }
            }
            if spans.is_empty() {
                return Cow::Borrowed(text);
            }
            spans.sort_unstable_by_key(|(start, ..)| *start);
            let mut out = text.to_owned();
            for (start, end, shown) in spans.into_iter().rev() {
                out.replace_range(start..end, &shown);
            }
            Cow::Owned(out)
        }
        Some(Err(_))
            if text.contains('\n')
                && ["{", "//", "/*"]
                    .iter()
                    .any(|s| text.trim_start().starts_with(s)) =>
        {
            Cow::Owned(format!("// {REDACTED}\n"))
        }
        _ => match QUOTED.replace_all(text, format!("${{1}}{REDACTED}")) {
            Cow::Borrowed(text) => hide_addresses(text),
            Cow::Owned(text) => Cow::Owned(hide_addresses(&text).into_owned()),
        },
    }
}

/// Hides the credentials anywhere in `value`, a configuration or a message
/// carrying one, and tells whether there were any.
pub fn hide(value: &mut Value) -> bool {
    let hidden = hidden(value);
    let any = !hidden.is_empty();
    for (path, shown) in hidden {
        if let Some(slot) = value.pointer_mut(&path) {
            *slot = Value::String(shown);
        }
    }
    any
}

/// Why `text` cannot be a value of a configuration: it was hidden.
fn refusal(kind: Kind, text: &str) -> Option<String> {
    let shown = if kind == Kind::Secret && text == REDACTED {
        REDACTED
    } else if text.contains("://") && text.contains(REDACTED_QUERY) {
        REDACTED_QUERY
    } else if text.contains("://") && text.contains(REDACTED) {
        REDACTED
    } else {
        return None;
    };
    Some(format!(
        "\"{shown}\" stands for what was hidden when this configuration was shown; write the \
         real value"
    ))
}

/// The hidden values left in configuration or patch `text`. Text that does
/// not parse has none.
pub fn placeholders(text: &str) -> Vec<Diagnostic> {
    let Ok(doc) = source::parse(text) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    strings(&doc.value, &mut |path, kind, text| {
        if let Some(message) = refusal(kind, text) {
            out.push(doc.diagnostic(&pointer(path), message));
        }
    });
    out
}

/// Reports the hidden values in the configuration at `root`.
pub(crate) fn refuse_placeholders(root: &Node<'_>) {
    strings(root.value, &mut |path, kind, text| {
        if let Some(message) = refusal(kind, text) {
            root.relative_error(&pointer(path), message);
        }
    });
}

/// Hides the credentials of `config` that the problems found in it quote.
pub(crate) fn hide_quoted(config: &Value, list: &mut [Diagnostic]) {
    if list.is_empty() {
        return;
    }
    let mut secrets = Vec::new();
    strings(config, &mut |path, kind, text| {
        if kind == Kind::Secret && text != REDACTED {
            secrets.push((pointer(path), text));
        }
    });
    for problem in list {
        for (path, secret) in &secrets {
            if (path.starts_with(&problem.path) || problem.path.starts_with(path))
                && problem.message.contains(secret)
            {
                problem.message = problem.message.replace(secret, REDACTED);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::BTreeSet;

    #[test]
    fn every_field_the_schema_marks_is_hidden() {
        fn visit(schema: &Value, secrets: &mut BTreeSet<String>, maps: &mut BTreeSet<String>) {
            let marked = |field: &Value| field["x-rivulet-secret"] == true;
            for (name, field) in schema["properties"].as_object().into_iter().flatten() {
                // Addresses are hidden wherever they are.
                if marked(field) && field["format"] != "uri" {
                    secrets.insert(name.clone());
                }
                if marked(&field["additionalProperties"]) {
                    maps.insert(name.clone());
                }
            }
            match schema {
                Value::Object(map) => map.values().for_each(|v| visit(v, secrets, maps)),
                Value::Array(items) => items.iter().for_each(|v| visit(v, secrets, maps)),
                _ => {}
            }
        }
        let (mut secrets, mut maps) = Default::default();
        visit(&crate::schema::schema(), &mut secrets, &mut maps);
        assert_eq!(Vec::from_iter(secrets), SECRETS);
        assert_eq!(Vec::from_iter(maps), SECRET_MAPS);
    }

    #[test]
    fn hides_credentials_and_addresses_wherever_they_are() {
        let mut value = json!({
            "nodes": [
                {"type": "naive", "name": "a", "username": "me", "password": "s3cret"},
                {"type": "vless", "name": "b", "uuid": "s3cret", "transport": {"type": "ws",
                 "headers": {"Host": "x.test", "Authorization": ["s3cret"]}}},
            ],
            "subscriptions": [{"type": "remote", "name": "s", "url": "https://sub.test:8443/s3cret/clash"}],
            "managed": {"url": "https://user:s3cret@sub.test/?token=s3cret"},
            "rule_sets": [{"type": "remote", "name": "r", "format": "binary",
                           "url": "https://r.test/geo.srs?token=s3cret"}],
            "latency_test": {"url": "https://t.test/generate_204"},
            "tests": [{"url": "https://t.test/generate_204", "tested_at_ms": 1}],
            "status": {"source": "https://sub.test/s3cret", "format": "clash"},
            "login_url": "https://login.test/a/shown",
            "link": "tsubasa://s3cret@server.example:15300?via=s3cret&ip=10.9.0.2/24#home",
            "relay_password": "s3cret",
            "relay-password": "s3cret",
            "embedded": r#"{"relay-password":"s3cret"}"#,
            "text": "redirect to 'https://sub.test/s3cret': refused; {\"psk\": \"s3cret\"} vmess://s3cret",
            "ops": [{"op": "upsert", "section": "nodes", "value": {"psk": "s3cret"}}],
        });
        let whole = value.clone();
        assert!(hide(&mut value));
        let text = value.to_string();
        assert!(!text.contains("s3cret"), "{value:#}");
        assert_eq!(value["nodes"][0]["password"], REDACTED);
        assert_eq!(value["nodes"][0]["username"], "me");
        assert_eq!(
            value["nodes"][1]["transport"]["headers"],
            json!({"Host": "x.test", "Authorization": [REDACTED]})
        );
        assert_eq!(
            value["subscriptions"][0]["url"],
            "https://sub.test:8443/(redacted)"
        );
        assert_eq!(value["managed"]["url"], "https://sub.test/(redacted)");
        assert_eq!(
            value["rule_sets"][0]["url"],
            "https://r.test/geo.srs?(redacted)"
        );
        assert_eq!(value["latency_test"], whole["latency_test"]);
        assert_eq!(value["tests"], whole["tests"]);
        assert_eq!(value["login_url"], whole["login_url"]);
        assert_eq!(value["relay_password"], REDACTED);
        assert_eq!(value["link"], "tsubasa://server.example:15300/(redacted)");
        assert_eq!(
            value["text"],
            "redirect to 'https://sub.test/(redacted)': refused; {\"psk\": \"(redacted)\"} \
             vmess://(redacted)"
        );
        // Hiding again changes nothing.
        let once = value.clone();
        assert!(!hide(&mut value));
        assert_eq!(value, once);
    }

    #[test]
    fn configuration_text_keeps_its_lines_and_comments() {
        let text = "// from https://sub.test/s3cret\n{\n  \"nodes\": [\n    // old psk: s3cret, new:\n    \
                    {\"name\": \"a\", \"psk\": \"s3c\\\"ret\"}, /* {\"password\": \"s3cret\"} */\n  ],\n}\n";
        let shown = hide_text(text);
        assert_eq!(
            shown,
            "// from https://sub.test/(redacted)\n{\n  \"nodes\": [\n    // old psk: (redacted), new:\n    \
             {\"name\": \"a\", \"psk\": \"(redacted)\"}, /* {\"password\": \"(redacted)\"} */\n  ],\n}\n"
        );
        assert_eq!(hide_text(&shown), shown);
        // In quotes it can have anything in it.
        for (comment, shown) in [
            (
                r#"{"psk": "s3cret, s3cret; s3cret}"}"#,
                r#"{"psk": "(redacted)"}"#,
            ),
            ("password='s3cret s3cret' me", "password='(redacted)' me"),
            ("旧 password：s3cret", "旧 password：(redacted)"),
            (
                r#"{\"psk\": \"s3cret s3cret\"}"#,
                r#"{\"psk\": \"(redacted)\"}"#,
            ),
        ] {
            let text = format!("{{\n  // {comment}\n}}\n");
            assert_eq!(hide_text(&text), format!("{{\n  // {shown}\n}}\n"));
            // Also where the comment is shown on its own.
            let on_its_own = |comment: &str| {
                json!([{"above": comment, "message": "password: too short"},
                       {"index": 1, "text": comment}])
            };
            let mut block = on_its_own(comment);
            hide(&mut block);
            assert_eq!(block, on_its_own(shown));
        }
        // Not a configuration any more: nothing of it shows.
        assert_eq!(hide_text(&text[..text.len() - 4]), "// (redacted)\n");
        // Without a credential the text is the same.
        let plain = "{\n  \"final\": \"direct\" // password: none here\n}\n";
        assert!(hide_text("/nodes/0/password: too short") == "/nodes/0/password: too short");
        assert!(hide_text(plain).contains("\"final\": \"direct\" // password: "));
    }

    #[test]
    fn hidden_values_are_found_where_they_would_be_written() {
        let text = "{\n  \"nodes\": [{\"password\": \"(redacted)\", \"name\": \"(redacted)\"}],\n  \
                    \"subscriptions\": [{\"url\": \"https://sub.test/(redacted)\"}]\n}";
        let found = placeholders(text);
        let at: Vec<_> = found.iter().map(|d| (d.line, d.path.as_str())).collect();
        assert_eq!(at, [(2, "/nodes/0/password"), (3, "/subscriptions/0/url")]);
        assert!(found[0].message.contains("hidden"), "{found:?}");
        assert!(placeholders("{\"nodes\": [{\"password\": \"real\"}]}").is_empty());
    }
}
