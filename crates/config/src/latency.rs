//! The `latency_test` section: the address and deadline of manual node
//! latency tests.
use crate::{
    rules::{HttpUrl, parse_duration},
    source::Node,
};
use std::time::Duration;

/// Address tested when `url` is omitted.
pub const DEFAULT_URL: &str = "https://www.gstatic.com/generate_204";
/// Deadline of one test when `timeout` is omitted.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);
/// Longest deadline of one test.
pub const MAX_TIMEOUT: Duration = Duration::from_secs(60);

/// Validated `latency_test` section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LatencyTestSettings {
    /// Address requested through each tested outbound.
    pub url: HttpUrl,
    /// Deadline of one test, from the start of the connection to the
    /// response head.
    pub timeout: Duration,
}
impl Default for LatencyTestSettings {
    fn default() -> Self {
        Self {
            url: HttpUrl::parse(DEFAULT_URL).expect("valid default URL"),
            timeout: DEFAULT_TIMEOUT,
        }
    }
}

/// The section's settings; the defaults when it is absent.
pub(crate) fn settings(root: &Node<'_>) -> LatencyTestSettings {
    let mut settings = LatencyTestSettings::default();
    if !root.has("latency_test") {
        return settings;
    }
    let n = root.field("latency_test");
    if !n.object() {
        return settings;
    }
    n.fields(&["url", "timeout"]);
    if n.has("url") {
        let field = n.field("url");
        if let Some(text) = field.read::<String>() {
            match HttpUrl::parse(&text) {
                Ok(url) => settings.url = url,
                Err(e) => field.error(e),
            }
        }
    }
    if n.has("timeout") {
        let field = n.field("timeout");
        if let Some(text) = field.read::<String>() {
            match parse_duration(&text) {
                Some(d) if !d.is_zero() && d <= MAX_TIMEOUT => settings.timeout = d,
                _ => field.error("expected a duration from 1ms to 1m, such as 500ms or 5s"),
            }
        }
    }
    settings
}
