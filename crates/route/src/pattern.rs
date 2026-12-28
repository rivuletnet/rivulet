//! Shared ASCII regular expression dialect on canonical DNS names.
use crate::{Error, Result};

pub(crate) fn wildcard(glob: &str) -> String {
    let pattern = regex::escape(glob).replace(r"\*", ".*").replace(r"\?", ".");
    format!("^{pattern}$")
}

pub(crate) fn validate(patterns: &[String]) -> Result<()> {
    rivulet_config::rules::validate_domain_regex(patterns).map_err(Error::new)
}
