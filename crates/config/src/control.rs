//! The `control` section: who may operate the daemon and over which
//! transports. Parsing never opens files or resolves user names.
use crate::{FileUse, source::Node};
use base64ct::{Base64Unpadded, Encoding};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::BTreeSet,
    fmt,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::PathBuf,
    time::Duration,
};

/// Address the HTTP port listens on when `listen` is omitted: this machine only.
pub const DEFAULT_HTTP_LISTEN: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
/// Session lifetime when `session_ttl` is omitted.
pub const DEFAULT_SESSION_TTL: Duration = Duration::from_secs(24 * 60 * 60);

/// Validated `control` section. Absent means the defaults: only the daemon's
/// own user on the local socket and no HTTP port.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ControlSettings {
    /// Local system users allowed on the control socket besides the user the
    /// daemon runs as, in configuration order.
    pub unix_users: Vec<UnixUser>,
    /// The optional HTTP port serving the panel and the WebSocket transport.
    pub http: Option<HttpSettings>,
    /// Accounts that can log in over HTTP.
    pub accounts: Vec<Account>,
}

/// A local system user, by name or numeric ID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UnixUser {
    /// Numeric user ID.
    Id(u32),
    /// User name, resolved by the daemon when the section takes effect.
    Name(String),
}

/// The HTTP port.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpSettings {
    /// Address and port to listen on; port 0 picks an ephemeral port.
    pub listen: SocketAddr,
    /// Certificate and key files that turn on HTTPS.
    pub tls: Option<TlsFiles>,
    /// How long a login session lasts.
    pub session_ttl: Duration,
}

/// PEM files for the HTTP port. Relative paths resolve against the
/// configuration's base directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TlsFiles {
    /// Leaf-first certificate chain.
    pub certificate_path: PathBuf,
    /// Private key of the leaf certificate.
    pub key_path: PathBuf,
}

/// An account that can log in over HTTP.
#[derive(Clone, PartialEq, Eq)]
pub struct Account {
    /// Login name, also recorded as the actor of its changes.
    pub username: String,
    /// Argon2id hash of the password.
    pub password_hash: PasswordHash,
    /// Highest operation level the account may perform.
    pub level: AccessLevel,
}
impl fmt::Debug for Account {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Account")
            .field("username", &self.username)
            .field("level", &self.level)
            .finish_non_exhaustive()
    }
}

/// Highest operation level of an account, in increasing order of effect:
/// each level includes the ones before it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessLevel {
    /// Inspection only.
    ReadOnly,
    /// Also operations that generate network test traffic.
    TestTraffic,
    /// Also changes to configuration and runtime state.
    ModifyState,
    /// Also explicitly terminating live resources.
    Destructive,
}

/// A parsed Argon2id password hash in PHC string format:
/// `$argon2id$v=19$m=<KiB>,t=<passes>,p=<lanes>$<salt>$<hash>`, with the salt
/// and hash in unpadded standard Base64.
#[derive(Clone, PartialEq, Eq)]
pub struct PasswordHash {
    /// Memory cost in KiB.
    pub memory_kib: u32,
    /// Number of passes.
    pub time: u32,
    /// Degree of parallelism.
    pub lanes: u32,
    /// Salt bytes.
    pub salt: Vec<u8>,
    /// Expected output bytes.
    pub hash: Vec<u8>,
}
impl fmt::Debug for PasswordHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PasswordHash")
            .field("memory_kib", &self.memory_kib)
            .field("time", &self.time)
            .field("lanes", &self.lanes)
            .finish_non_exhaustive()
    }
}

/// Upper bounds a configured hash may ask for, so a typo cannot make every
/// login allocate gigabytes or run for minutes.
const MAX_MEMORY_KIB: u32 = 1024 * 1024;
const MAX_TIME: u32 = 64;
const MAX_LANES: u32 = 16;

impl PasswordHash {
    /// Parses a PHC string, checking the parameters are within the ranges
    /// the daemon accepts.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut parts = text.split('$');
        if parts.next() != Some("") || parts.next() != Some("argon2id") {
            return Err("expected an Argon2id hash starting with $argon2id$".into());
        }
        if parts.next() != Some("v=19") {
            return Err("expected Argon2 version v=19".into());
        }
        let params = parts.next().ok_or("missing parameters")?;
        let (mut m, mut t, mut p) = (None, None, None);
        for param in params.split(',') {
            let (key, value) = param.split_once('=').ok_or("malformed parameter")?;
            let value: u32 = value
                .parse()
                .map_err(|_| format!("parameter {key} is not a number"))?;
            let slot = match key {
                "m" => &mut m,
                "t" => &mut t,
                "p" => &mut p,
                _ => return Err(format!("unknown parameter {key}")),
            };
            if slot.replace(value).is_some() {
                return Err(format!("duplicate parameter {key}"));
            }
        }
        let (Some(memory_kib), Some(time), Some(lanes)) = (m, t, p) else {
            return Err("expected parameters m, t and p".into());
        };
        if !(1..=MAX_LANES).contains(&lanes) {
            return Err(format!("p must be between 1 and {MAX_LANES}"));
        }
        if !(1..=MAX_TIME).contains(&time) {
            return Err(format!("t must be between 1 and {MAX_TIME}"));
        }
        if memory_kib < 8 * lanes || memory_kib > MAX_MEMORY_KIB {
            return Err(format!("m must be between 8 × p and {MAX_MEMORY_KIB} KiB"));
        }
        let decode = |what: &str, part: Option<&str>, range: std::ops::RangeInclusive<usize>| {
            let bytes = Base64Unpadded::decode_vec(part.ok_or(format!("missing {what}"))?)
                .map_err(|_| format!("{what} is not unpadded Base64"))?;
            if range.contains(&bytes.len()) {
                Ok(bytes)
            } else {
                Err(format!(
                    "{what} must be {} to {} bytes",
                    range.start(),
                    range.end()
                ))
            }
        };
        let salt = decode("salt", parts.next(), 8..=64)?;
        let hash = decode("hash", parts.next(), 16..=64)?;
        if parts.next().is_some() {
            return Err("unexpected trailing field".into());
        }
        Ok(Self {
            memory_kib,
            time,
            lanes,
            salt,
            hash,
        })
    }
}
impl fmt::Display for PasswordHash {
    /// The PHC string, as [`PasswordHash::parse`] accepts it.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "$argon2id$v=19$m={},t={},p={}${}${}",
            self.memory_kib,
            self.time,
            self.lanes,
            Base64Unpadded::encode_string(&self.salt),
            Base64Unpadded::encode_string(&self.hash)
        )
    }
}

/// Whether `name` is an acceptable account name: 1–64 ASCII letters, digits,
/// `.`, `_`, `-` or `@`. Names show up in history and logs as they are.
fn valid_username(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'@'))
}

/// The section's settings and the files it reads (fields relative to
/// `/control`).
pub(crate) fn settings(root: &Node<'_>) -> (ControlSettings, Vec<FileUse>) {
    if !root.has("control") {
        return Default::default();
    }
    let n = root.field("control");
    if !n.object() {
        return Default::default();
    }
    n.fields(&["unix_users", "http", "accounts"]);
    let unix_users = n
        .array_field("unix_users")
        .iter()
        .filter_map(|u| {
            let user = if u.value.is_string() {
                UnixUser::Name(u.read()?)
            } else {
                UnixUser::Id(u.read()?)
            };
            if matches!(&user, UnixUser::Name(name) if name.is_empty()) {
                u.error("user name must not be empty");
            }
            Some(user)
        })
        .collect();
    let http = n.has("http").then(|| http(&n.field("http"))).flatten();
    let mut seen = BTreeSet::new();
    let accounts = n
        .array_field("accounts")
        .iter()
        .filter_map(|a| {
            let account = account(a)?;
            if !seen.insert(account.username.clone()) {
                a.field("username").error("duplicate account");
            }
            Some(account)
        })
        .collect();
    let files = http
        .as_ref()
        .and_then(|h: &HttpSettings| h.tls.as_ref())
        .map(|tls| {
            let tls_node = n.field("http").field("tls");
            vec![
                FileUse::at(
                    &tls_node.field("certificate_path"),
                    tls.certificate_path.clone(),
                    "/http/tls/certificate_path".into(),
                ),
                FileUse::at(
                    &tls_node.field("key_path"),
                    tls.key_path.clone(),
                    "/http/tls/key_path".into(),
                ),
            ]
        })
        .unwrap_or_default();
    (
        ControlSettings {
            unix_users,
            http,
            accounts,
        },
        files,
    )
}

/// What replaces each account's password hash in configurations shown to
/// callers that are not on the local socket.
pub const REDACTED: &str = "(redacted)";

/// What replaces the query of a remote rule set's URL in configurations shown
/// to accounts below `destructive`: it can carry a token.
pub const REDACTED_QUERY: &str = "?(redacted)";

/// `url` with its query (and fragment) replaced by [`REDACTED_QUERY`];
/// without a query, only the fragment is dropped.
pub fn hide_query(url: &str) -> String {
    match url.find(['?', '#']) {
        Some(at) if url[at..].starts_with('?') => format!("{}{REDACTED_QUERY}", &url[..at]),
        Some(at) => url[..at].to_owned(),
        None => url.to_owned(),
    }
}

/// Which values a configuration shown to a caller hides.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Hide {
    /// The queries of remote rule-set URLs, besides the password hashes.
    pub queries: bool,
}

/// The hidden fields of `config`: their JSON Pointers and what replaces
/// them.
fn hidden_fields(config: &Value, hide: Hide) -> Vec<(String, String)> {
    let mut fields = Vec::new();
    let list = |path: &str| {
        config
            .pointer(path)
            .and_then(Value::as_array)
            .map_or(0, Vec::len)
    };
    for i in 0..list("/control/accounts") {
        let path = format!("/control/accounts/{i}/password_hash");
        if config.pointer(&path).is_some_and(Value::is_string) {
            fields.push((path, REDACTED.to_owned()));
        }
    }
    if let Some(url) = config.pointer("/managed/url").and_then(Value::as_str) {
        let hidden = hide_query(url);
        if hidden != url {
            fields.push(("/managed/url".into(), hidden));
        }
    }
    let lists = ["/subscriptions", "/rule_sets"];
    for list_path in lists.into_iter().take(if hide.queries { 2 } else { 1 }) {
        for i in 0..list(list_path) {
            let entry = format!("{list_path}/{i}");
            let set = config.pointer(&entry).expect("list element");
            if set["type"] != "remote" {
                continue;
            }
            if let Some(url) = set["url"].as_str() {
                let hidden = hide_query(url);
                if hidden != url {
                    fields.push((format!("{entry}/url"), hidden));
                }
            }
        }
    }
    fields
}

/// Replaces every `control.accounts[].password_hash` in a configuration
/// document with [`REDACTED`] and hides remote subscription URL queries.
pub fn redact(config: &mut Value) {
    redact_with(config, Hide::default());
}

/// [`redact`], and with `hide.queries` the query of every remote rule
/// set's `url` with [`REDACTED_QUERY`].
pub fn redact_with(config: &mut Value, hide: Hide) {
    for (path, value) in hidden_fields(config, hide) {
        if let Some(slot) = config.pointer_mut(&path) {
            *slot = Value::String(value);
        }
    }
}

/// [`redact`] for configuration source text, keeping every other byte,
/// comments included. Text that does not parse is replaced entirely.
pub fn redact_source(text: &str) -> String {
    redact_source_with(text, Hide::default())
}

/// [`redact_with`] for configuration source text, as [`redact_source`].
pub fn redact_source_with(text: &str, hide: Hide) -> String {
    let Ok(doc) = crate::source::parse(text) else {
        return format!("// {REDACTED}\n");
    };
    let mut spans = Vec::new();
    for (path, value) in hidden_fields(&doc.value, hide) {
        if let Some(start) = doc.value_offset(&path) {
            spans.push((start, string_end(doc.text(), start), value));
        }
    }
    spans.sort_by_key(|(start, ..)| *start);
    let mut out = text.to_owned();
    for (start, end, value) in spans.into_iter().rev() {
        out.replace_range(start..end, &Value::String(value).to_string());
    }
    out
}

/// The real password hash of account `username` in the first of
/// `sources` that has the account.
fn real_hash(sources: &[&Value], username: &str) -> Option<String> {
    sources.iter().find_map(|config| {
        config
            .pointer("/control/accounts")?
            .as_array()?
            .iter()
            .find(|a| a["username"] == username)?["password_hash"]
            .as_str()
            .filter(|h| *h != REDACTED)
            .map(str::to_owned)
    })
}

/// The real URL of remote rule set `tag` in the first of `sources` that
/// has it, when `shown` is it with the query hidden.
fn real_url(sources: &[&Value], list: Option<&str>, tag: &str, shown: &str) -> Option<String> {
    for config in sources {
        let mut urls = ["/subscriptions", "/rule_sets"]
            .into_iter()
            .filter(|path| list.is_none_or(|list| list == *path))
            .filter_map(|path| config.pointer(path)?.as_array())
            .flatten()
            .filter(|entry| entry["name"] == tag && entry["type"] == "remote")
            .filter_map(|entry| entry["url"].as_str())
            .filter(|url| *url != shown && hide_query(url) == shown);
        if let Some(first) = urls.next() {
            // Bare objects in patches have no enclosing list to disambiguate names.
            return urls.all(|url| url == first).then(|| first.to_owned());
        }
    }
    None
}

fn real_managed_url<'a>(sources: &[&'a Value], shown: &str) -> Option<&'a str> {
    if !shown.contains(REDACTED_QUERY) {
        return None;
    }
    sources
        .iter()
        .filter_map(|source| source.pointer("/managed/url")?.as_str())
        .find(|url| *url != shown && hide_query(url) == shown)
}

/// What a placeholder in `object` stands for, when `sources` have it: the
/// field holding it and the real value. An account's hash is found by its
/// `username`, a remote rule set's URL by its `tag` and the URL before the
/// query.
fn restored(
    object: &serde_json::Map<String, Value>,
    sources: &[&Value],
    list: Option<&str>,
) -> Option<(&'static str, String)> {
    if object.get("password_hash").and_then(Value::as_str) == Some(REDACTED) {
        let username = object.get("username")?.as_str()?;
        return real_hash(sources, username).map(|h| ("password_hash", h));
    }
    let url = object.get("url")?.as_str()?;
    if object.get("type").and_then(Value::as_str) == Some("remote") && url.contains(REDACTED_QUERY)
    {
        let tag = object.get("name")?.as_str()?;
        return real_url(sources, list, tag, url).map(|u| ("url", u));
    }
    None
}

/// Puts the real values back for the placeholders of `config` source text
/// that stand for a value of `sources` (the configurations in effect),
/// keeping every other byte: a configuration read with hidden values and
/// submitted back means them unchanged. Placeholders that match nothing stay,
/// for the parser to refuse (`crate::secrets`).
pub fn restore_source(text: &str, sources: &[&Value]) -> String {
    let Ok(doc) = crate::source::parse(text) else {
        return text.to_owned();
    };
    let mut spans = Vec::new();
    if let Some(placeholder) = doc.value.pointer("/managed/url").and_then(Value::as_str)
        && let Some(url) = real_managed_url(sources, placeholder)
        && let Some(start) = doc.value_offset("/managed/url")
    {
        spans.push((
            start,
            string_end(doc.text(), start),
            Value::String(url.into()).to_string(),
        ));
    }
    for list in ["/control/accounts", "/rule_sets", "/subscriptions"] {
        let Some(items) = doc.value.pointer(list).and_then(Value::as_array) else {
            continue;
        };
        for (i, item) in items.iter().enumerate() {
            let Some((field, value)) = item
                .as_object()
                .and_then(|o| restored(o, sources, Some(list)))
            else {
                continue;
            };
            if let Some(start) = doc.value_offset(&format!("{list}/{i}/{field}")) {
                spans.push((start, string_end(doc.text(), start), value));
            }
        }
    }
    spans.sort_by_key(|(start, ..)| *start);
    let mut out = text.to_owned();
    for (start, end, value) in spans.into_iter().rev() {
        out.replace_range(start..end, &Value::String(value).to_string());
    }
    out
}

/// [`restore_source`] for a value anywhere in a document, such as a patch
/// operation's: every account or remote rule set in it.
pub fn restore_value(value: &mut Value, sources: &[&Value]) {
    match value {
        Value::Object(object) => {
            if let Some((field, real)) = restored(object, sources, None) {
                object.insert(field.into(), Value::String(real));
            }
            object.values_mut().for_each(|v| restore_value(v, sources));
        }
        Value::Array(items) => items.iter_mut().for_each(|v| restore_value(v, sources)),
        _ => {}
    }
}

/// [`restore_value`] for the values of patch operations.
pub fn restore_ops(ops: &mut [crate::PatchOp], sources: &[&Value]) {
    use crate::PatchOp;
    for op in ops {
        match op {
            PatchOp::Upsert { section, value, .. } => {
                if let Some(obj) = value.as_object_mut()
                    && let Some((field, real)) =
                        restored(obj, sources, Some(&format!("/{}", section.key())))
                {
                    obj.insert(field.into(), Value::String(real));
                }
            }
            PatchOp::Set {
                section: section @ (crate::Section::RuleSets | crate::Section::Subscriptions),
                value,
            } => {
                let list = if *section == crate::Section::RuleSets {
                    "/rule_sets"
                } else {
                    "/subscriptions"
                };
                for item in value.as_array_mut().into_iter().flatten() {
                    if let Some(obj) = item.as_object_mut()
                        && let Some((field, real)) = restored(obj, sources, Some(list))
                    {
                        obj.insert(field.into(), Value::String(real));
                    }
                }
            }
            PatchOp::Set { value, .. }
            | PatchOp::InsertRule { value, .. }
            | PatchOp::ReplaceRule { value, .. } => restore_value(value, sources),
            PatchOp::SetManaged { value, .. } => {
                if let Some(url) = value["url"].as_str()
                    && let Some(real) = real_managed_url(sources, url)
                {
                    value["url"] = Value::String(real.into());
                }
            }
            PatchOp::Remove { .. }
            | PatchOp::Rename { .. }
            | PatchOp::RemoveSection(_)
            | PatchOp::RemoveRule { .. }
            | PatchOp::SetRuleBlock { .. }
            | PatchOp::RemoveManaged {} => {}
        }
    }
}

/// The end (exclusive) of the JSON string literal starting at `start`.
pub(crate) fn string_end(text: &str, start: usize) -> usize {
    let bytes = text.as_bytes();
    let mut i = start + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'"' => return i + 1,
            _ => i += 1,
        }
    }
    bytes.len()
}

fn http(n: &Node<'_>) -> Option<HttpSettings> {
    if !n.object() {
        return None;
    }
    n.fields(&["enabled", "listen", "listen_port", "tls", "session_ttl"]);
    let enabled = !n.has("enabled") || n.field("enabled").read::<bool>()?;
    let ip = if n.has("listen") {
        n.field("listen").read::<IpAddr>()
    } else {
        Some(DEFAULT_HTTP_LISTEN)
    };
    let port = if n.has("listen_port") {
        n.field("listen_port").read::<u16>()
    } else {
        n.error("missing field `listen_port`");
        None
    };
    let session_ttl = if n.has("session_ttl") {
        let field = n.field("session_ttl");
        let parsed = crate::rules::parse_duration(&field.read::<String>()?)
            .filter(|d| !d.is_zero() && d.subsec_nanos() == 0);
        if parsed.is_none() {
            field.error("expected a positive duration in whole seconds");
        }
        parsed
    } else {
        Some(DEFAULT_SESSION_TTL)
    };
    let tls = if n.has("tls") {
        tls(&n.field("tls")).map(Some)
    } else {
        Some(None)
    };
    enabled.then_some(HttpSettings {
        listen: SocketAddr::new(ip?, port?),
        tls: tls?,
        session_ttl: session_ttl?,
    })
}

fn tls(t: &Node<'_>) -> Option<TlsFiles> {
    if !t.object() {
        return None;
    }
    t.fields(&["certificate_path", "key_path"]);
    let path = |key: &str| {
        if !t.has(key) {
            t.error(format!("missing field `{key}`"));
            return None;
        }
        let p = t.field(key);
        let path = p.read::<PathBuf>()?;
        if path.as_os_str().is_empty() {
            p.error("must not be empty");
            return None;
        }
        Some(path)
    };
    let (certificate_path, key_path) = (path("certificate_path"), path("key_path"));
    Some(TlsFiles {
        certificate_path: certificate_path?,
        key_path: key_path?,
    })
}

fn account(n: &Node<'_>) -> Option<Account> {
    if !n.object() {
        return None;
    }
    n.fields(&["username", "password_hash", "level"]);
    let mut missing = false;
    for key in ["username", "password_hash", "level"] {
        if !n.has(key) {
            n.error(format!("missing field `{key}`"));
            missing = true;
        }
    }
    if missing {
        return None;
    }
    let name = n.field("username");
    let username = name.read::<String>()?;
    if !valid_username(&username) {
        name.error("expected 1 to 64 ASCII letters, digits, '.', '_', '-' or '@'");
    }
    let hash = n.field("password_hash");
    let text = hash.read::<String>()?;
    let password_hash = match PasswordHash::parse(&text) {
        Ok(hash) => hash,
        Err(message) => {
            hash.error(format!("{message} (generate one with `rivulet passwd`)"));
            return None;
        }
    };
    let level = n.field("level").read::<AccessLevel>()?;
    Some(Account {
        username,
        password_hash,
        level,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn hidden_values_and_their_placeholders() {
        let text = r#"{
  "rule_sets": [
    {"name": "r", "type": "remote", "format": "binary", "url": "https://x.test/a.srs?token=s3cret"}, // keep
    {"name": "l", "type": "local", "format": "source", "path": "a?b.json"},
  ], "final": "d",
  "control": {"accounts": [{"username": "a", "password_hash": "$argon2id$hash", "level": "read_only"}]},
}"#;
        let all = Hide { queries: true };
        let hidden = redact_source_with(text, all);
        assert!(
            !hidden.contains("s3cret") && !hidden.contains("$argon2id"),
            "{hidden}"
        );
        assert!(
            hidden.contains(r#""url": "https://x.test/a.srs?(redacted)"}, // keep"#),
            "{hidden}"
        );
        assert!(hidden.contains(r#""path": "a?b.json""#), "{hidden}");
        assert!(redact_source(text).contains("s3cret"));
        let original = crate::source::parse(text).unwrap().value;
        let mut value = original.clone();
        redact_with(&mut value, all);
        assert_eq!(
            value["rule_sets"][0]["url"],
            "https://x.test/a.srs?(redacted)"
        );
        assert_eq!(value, crate::source::parse(&hidden).unwrap().value);
        // Submitted back where they came from, they mean the real values.
        let restored = restore_source(&hidden, &[&original]);
        assert_eq!(restored, text);
        let mut back = value.clone();
        restore_value(&mut back, &[&original]);
        assert_eq!(back, original);
        // Elsewhere they match nothing and stay, to be refused.
        let moved = hidden
            .replace(r#""name": "r""#, r#""name": "other""#)
            .replace(r#""username": "a""#, r#""username": "b""#);
        assert_eq!(restore_source(&moved, &[&original]), moved);
        let other_url = hidden.replace("x.test/a.srs", "x.test/b.srs");
        let restored = restore_source(&other_url, &[&original]);
        assert!(restored.contains("b.srs?(redacted)"), "{restored}");
        assert!(
            !restored.contains("(redacted)\", \"level"),
            "the hash still matches: {restored}"
        );
    }

    use super::*;

    const HASH: &str = "$argon2id$v=19$m=19456,t=2,p=1$c29tZXNhbHRzb21lc2FsdA$\
                        AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8";

    #[test]
    fn phc_round_trip() {
        let hash = PasswordHash::parse(HASH).unwrap();
        assert_eq!((hash.memory_kib, hash.time, hash.lanes), (19456, 2, 1));
        assert_eq!(hash.salt, b"somesaltsomesalt");
        assert_eq!(hash.hash, (0..32).collect::<Vec<u8>>());
        assert_eq!(hash.to_string(), HASH);
    }

    #[test]
    fn phc_rejects() {
        for (text, needle) in [
            (
                "$argon2i$v=19$m=8,t=1,p=1$c29tZXNhbHQ$aGFzaGhhc2hoYXNoaGFzaA",
                "Argon2id",
            ),
            (
                "$argon2id$v=16$m=8,t=1,p=1$c29tZXNhbHQ$aGFzaGhhc2hoYXNoaGFzaA",
                "version",
            ),
            (
                "$argon2id$v=19$m=8,t=1$c29tZXNhbHQ$aGFzaGhhc2hoYXNoaGFzaA",
                "m, t and p",
            ),
            (
                "$argon2id$v=19$m=4,t=1,p=1$c29tZXNhbHQ$aGFzaGhhc2hoYXNoaGFzaA",
                "m must",
            ),
            (
                "$argon2id$v=19$m=8,t=0,p=1$c29tZXNhbHQ$aGFzaGhhc2hoYXNoaGFzaA",
                "t must",
            ),
            (
                "$argon2id$v=19$m=8,t=1,p=1,x=1$c29tZXNhbHQ$aGFzaA",
                "unknown",
            ),
            (
                "$argon2id$v=19$m=8,t=1,p=1$c2FsdA$aGFzaGhhc2hoYXNoaGFzaA",
                "salt must",
            ),
            (
                "$argon2id$v=19$m=8,t=1,p=1$c29tZXNhbHQ=$aGFzaGhhc2hoYXNoaGFzaA",
                "Base64",
            ),
            ("$argon2id$v=19$m=8,t=1,p=1$c29tZXNhbHQ$aGFzaA", "hash must"),
            (
                "$argon2id$v=19$m=8,t=1,p=1$c29tZXNhbHQ$aGFzaGhhc2hoYXNoaGFzaA$x",
                "trailing",
            ),
        ] {
            let error = PasswordHash::parse(text).unwrap_err();
            assert!(error.contains(needle), "{text}: {error}");
        }
    }

    #[test]
    fn subscription_queries_are_hidden_for_every_http_account_and_round_trip() {
        let original = serde_json::json!({
            "subscriptions": [{"type":"remote","name":"feed","url":"https://x.test/sub?token=secret"}],
            "rule_sets":[{"type":"remote","name":"feed","url":"https://x.test/sub?token=rule-token"}]
        });
        let mut value = original.clone();
        redact_with(&mut value, Hide { queries: false });
        assert_eq!(
            value["subscriptions"][0]["url"],
            "https://x.test/sub?(redacted)"
        );
        assert_eq!(
            value["rule_sets"][0]["url"],
            "https://x.test/sub?token=rule-token"
        );
        let text = restore_source(&value.to_string(), &[&original]);
        assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), original);
    }

    #[test]
    fn redaction() {
        let text = "{\n  // admin\n  \"control\": {\"accounts\": [\n    {\"username\": \"a\", \"password_hash\": \"$argon2id$x\\\"y\"},\n    {\"username\": \"b\", \"password_hash\" : \"h2\"}\n  ]}\n}\n";
        let redacted = redact_source(text);
        assert_eq!(
            redacted,
            text.replace("\"$argon2id$x\\\"y\"", "\"(redacted)\"")
                .replace("\"h2\"", "\"(redacted)\"")
        );
        assert!(redacted.contains("// admin"));
        let mut value: Value = serde_json::from_str(
            r#"{"control": {"accounts": [{"username": "a", "password_hash": "h"}]}, "x": 1}"#,
        )
        .unwrap();
        redact(&mut value);
        assert_eq!(value["control"]["accounts"][0]["password_hash"], REDACTED);
        assert_eq!(value["x"], 1);
        assert_eq!(redact_source("{"), "// (redacted)\n");
    }

    #[test]
    fn levels_are_ordered() {
        assert!(AccessLevel::ReadOnly < AccessLevel::TestTraffic);
        assert!(AccessLevel::TestTraffic < AccessLevel::ModifyState);
        assert!(AccessLevel::ModifyState < AccessLevel::Destructive);
    }

    #[test]
    fn debug_hides_secrets() {
        let hash = PasswordHash::parse(HASH).unwrap();
        let account = Account {
            username: "admin".into(),
            password_hash: hash,
            level: AccessLevel::ReadOnly,
        };
        assert!(!format!("{account:?}").contains("c29t"));
    }
}
