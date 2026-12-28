//! Handing a configuration to someone else, in one of two ways: sealed under
//! a passphrase ([`seal`], [`open`]), for a chat or any other app to carry,
//! or straight to a device nearby ([`nearby`]).
//!
//! Neither needs a running kernel: the apps do both in their own process, or
//! in a `rivulet share` they start.
pub mod nearby;
mod seal;
pub use seal::{MARK, Opened, Sealed, Unopened, find, open, seal};

/// The longest configuration shared.
pub const LONGEST_TEXT: usize = 8 << 20;

/// A name for a configuration or a device, as given by someone else: one
/// line, not endless, and nothing that turns the text around it over.
fn clean_name(name: &str) -> String {
    let name: String = name
        .chars()
        .filter(|c| {
            !c.is_control() && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .take(64)
        .collect();
    name.trim().to_owned()
}
