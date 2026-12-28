//! Why what an address, a file or the clipboard gave is no configuration.
use crate::Diagnostic;
use rivulet_core::reason::Reason;
use serde_json::Value;
use std::fmt;

/// Why a whole text cannot be used. Says nothing the text holds: it may
/// carry credentials.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContentError {
    /// Nothing but blanks.
    Empty,
    /// Larger than [`super::MAX_BYTES`].
    TooLarge,
    /// Not UTF-8.
    NotText,
    /// A page for a browser, such as a login or a check for humans.
    WebPage,
    /// One of the formats, broken at this one-based line.
    Syntax(usize),
    /// None of the formats.
    Unrecognized,
    /// One of the formats, with no nodes in it.
    NoNodes,
    /// Nodes, none of which can be used.
    NoUsableNodes(usize),
    /// Rivulet's own format, which does not validate.
    Invalid(Vec<Diagnostic>),
    /// What it was converted to does not validate here.
    Unfit(Vec<Diagnostic>),
}

impl fmt::Display for ContentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let at =
            |errors: &[Diagnostic]| errors.first().map_or_else(String::new, |e| e.path.clone());
        match self {
            Self::Empty => f.write_str("the content is empty"),
            Self::TooLarge => write!(
                f,
                "the content is larger than {} MiB",
                super::MAX_BYTES >> 20
            ),
            Self::NotText => f.write_str("the content is not UTF-8 text"),
            Self::WebPage => f.write_str("the content is a web page, not a configuration"),
            Self::Syntax(line) => write!(f, "the content cannot be read from line {line} on"),
            Self::Unrecognized => f.write_str("unrecognized configuration format"),
            Self::NoNodes => f.write_str("there are no nodes in the content"),
            Self::NoUsableNodes(count) => write!(f, "none of the {count} nodes is supported"),
            Self::Invalid(errors) => match errors.first() {
                Some(e) => write!(f, "{}:{}: {}: {}", e.line, e.column, e.path, e.message),
                None => f.write_str("invalid Rivulet configuration"),
            },
            Self::Unfit(errors) => write!(
                f,
                "the converted configuration is invalid at '{}'",
                at(errors)
            ),
        }
    }
}

impl std::error::Error for ContentError {}

impl ContentError {
    /// Stable reason, for the words shown to people.
    pub fn reason(&self) -> Reason {
        match self {
            Self::Empty => Reason::import_empty(),
            Self::TooLarge => Reason::download_too_large(super::MAX_BYTES),
            Self::NotText => Reason::import_not_text(),
            Self::WebPage => Reason::import_web_page(),
            Self::Syntax(line) => Reason::import_syntax(*line),
            Self::Unrecognized => Reason::import_invalid_content(),
            Self::NoNodes => Reason::import_no_nodes(),
            Self::NoUsableNodes(count) => Reason::import_no_usable_nodes(*count),
            Self::Invalid(errors) => match errors.first() {
                Some(e) => e.reason(),
                None => Reason::import_invalid_content(),
            },
            Self::Unfit(errors) => {
                Reason::import_unfit(errors.first().map(|e| e.path.clone()).unwrap_or_default())
            }
        }
    }
}

/// The text of a download or a file.
pub fn utf8(bytes: Vec<u8>) -> Result<String, ContentError> {
    String::from_utf8(bytes).map_err(|_| ContentError::NotText)
}

/// Why nothing reads `text`.
pub(crate) fn unreadable(text: &str) -> ContentError {
    let text = text.trim_start_matches('\u{feff}');
    if text.trim().is_empty() {
        return ContentError::Empty;
    }
    let start = text.trim_start();
    if start.starts_with('<') {
        return ContentError::WebPage;
    }
    if start.starts_with(['{', '[', '/']) {
        return match crate::source::parse(text) {
            Ok(_) => ContentError::Unrecognized,
            // Written wrong, or cut short on the way.
            Err(error) if text.trim_end().ends_with(['}', ']']) => {
                ContentError::Invalid(vec![error])
            }
            Err(error) => ContentError::Syntax(error.line),
        };
    }
    // Any words are YAML: only what looks like a profile is a broken one.
    let known = text.lines().any(|line| {
        [
            "proxies:",
            "proxy-groups:",
            "proxy-providers:",
            "rules:",
            "rule-providers:",
        ]
        .iter()
        .any(|key| line.starts_with(key))
    });
    match serde_saphyr::from_str::<Value>(text) {
        Err(error) if known => ContentError::Syntax(
            error
                .location()
                .and_then(|at| usize::try_from(at.line()).ok())
                .filter(|line| *line > 0)
                .unwrap_or_else(|| text.lines().count()),
        ),
        Ok(value) if known && value["proxies"].is_null() => ContentError::NoNodes,
        _ => ContentError::Unrecognized,
    }
}
