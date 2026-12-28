//! Node subscription definitions and import, without any I/O.
pub(crate) mod import;
mod process;

use crate::{
    rules::{self, RemoteRuleSet},
    source::Node,
    validate::Names,
};
pub use import::{Import, NodeDefinition, Skip, SkipReason, Tags, parse};
pub use process::{
    NameChange, Process, ProcessEffect, ProcessStep, RenameEffect, RenameRule, SortEffect,
    SortOrder,
};
use rivulet_core::tag::Tag;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Maximum accepted subscription size, including inline imports.
pub const MAX_BYTES: usize = 32 << 20;

/// A subscription source and the steps applied to its nodes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Subscription {
    /// Where to load the subscription.
    pub source: Source,
    /// How to process its nodes.
    pub process: Process,
}

/// Where a subscription reads its nodes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// A file relative to the configuration directory.
    Local(String),
    /// A resource downloaded over HTTP(S).
    Remote {
        /// Settings shared with remote rule sets.
        download: RemoteRuleSet,
        /// HTTP User-Agent sent on every request.
        user_agent: String,
    },
}

/// Usage metadata accompanying an HTTP response.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UserInfo {
    /// Uploaded bytes.
    pub upload: Option<u64>,
    /// Downloaded bytes.
    pub download: Option<u64>,
    /// Total quota in bytes.
    pub total: Option<u64>,
    /// Expiry in Unix seconds.
    pub expire: Option<u64>,
}

impl UserInfo {
    /// Whether it had expired at `now`, in Unix seconds. Zero says never.
    pub fn expired(&self, now: u64) -> bool {
        self.expire.is_some_and(|at| at > 0 && at <= now)
    }

    /// Reads the recognized fields from a `subscription-userinfo` header.
    pub fn parse(header: &str) -> Option<Self> {
        let mut info = Self::default();
        for (key, value) in header.split(';').filter_map(|part| part.split_once('=')) {
            let field = match key.trim().to_ascii_lowercase().as_str() {
                "upload" => &mut info.upload,
                "download" => &mut info.download,
                "total" => &mut info.total,
                "expire" => &mut info.expire,
                _ => continue,
            };
            // Some leave one empty or write it as 1.5E11; the others still count.
            let value = value.trim();
            *field = value.parse().ok().or_else(|| {
                let number = value.parse::<f64>().ok()?;
                (0.0..u64::MAX as f64)
                    .contains(&number)
                    .then_some(number as u64)
            });
        }
        (info != Self::default()).then_some(info)
    }
}

/// What a provider is asked with when nobody names a user agent. It decides
/// the format of the answer, so the first download and every later one say the
/// same.
pub const DEFAULT_USER_AGENT: &str = concat!(
    "rivulet/",
    env!("CARGO_PKG_VERSION"),
    " (mihomo compatible)"
);

/// The user agent as the name of a download's cache has it: the default one
/// without this build's version, so that a new version finds what the one
/// before downloaded. It is the default of 0.0.0, whose caches are in use.
pub fn user_agent_in_cache_key(agent: &str) -> &str {
    if agent == DEFAULT_USER_AGENT {
        "rivulet/0.0.0 (mihomo compatible)"
    } else {
        agent
    }
}

pub(crate) fn read_user_agent(entry: &Node<'_>) -> Option<String> {
    if !entry.has("user_agent") {
        return Some(DEFAULT_USER_AGENT.into());
    }
    let field = entry.field("user_agent");
    let agent = field.read::<String>()?;
    if !crate::import::valid_user_agent(&agent) {
        field.error("expected a nonempty ASCII HTTP user agent");
    }
    Some(agent)
}

pub(crate) fn read(entries: &[Node<'_>], names: &Names) -> BTreeMap<Tag, Subscription> {
    entries
        .iter()
        .filter_map(|entry| {
            let tag = entry.field("tag").read::<Tag>()?;
            let process = Process::read(entry);
            let source = match entry.field("type").read::<String>()?.as_str() {
                "local" => {
                    entry.fields(&["tag", "type", "path", "process", "create_group", "prefix"]);
                    let path = entry.field("path").read::<String>()?;
                    if path.is_empty() {
                        entry.field("path").error("empty subscription path");
                    }
                    Source::Local(path)
                }
                "remote" => {
                    entry.fields(&[
                        "tag",
                        "type",
                        "url",
                        "update_interval",
                        "download_detour",
                        "user_agent",
                        "process",
                        "create_group",
                        "prefix",
                    ]);
                    let user_agent = read_user_agent(entry)?;
                    Source::Remote {
                        download: rules::remote_settings(entry, names)?,
                        user_agent,
                    }
                }
                _ => {
                    entry
                        .field("type")
                        .error("expected local or remote subscription");
                    return None;
                }
            };
            Some((tag, Subscription { source, process }))
        })
        .collect()
}
