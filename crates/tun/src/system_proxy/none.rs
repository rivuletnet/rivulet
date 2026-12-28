//! No proxy settings Rivulet can change: Linux has no single place for them,
//! and phones leave them to the app.
use super::{ProxyStatus, ProxyTarget};
use crate::{Error, Journal};
use std::io;

pub(super) const SUPPORTED: bool = false;

pub(super) fn status(_: Option<&Journal>) -> Result<Option<ProxyStatus>, Error> {
    Ok(None)
}

/// Following a target there cannot be only saves.
pub(super) fn switch(
    _: &Journal,
    _: Option<ProxyTarget>,
    only_if_owned: bool,
    save: impl FnOnce() -> io::Result<()>,
) -> Result<(), Error> {
    if only_if_owned {
        return save().map_err(Error::at("save the configuration"));
    }
    Err(Error::Unsupported(
        "system proxy settings require macOS or Windows",
    ))
}

pub(super) fn follow_user(
    _: Option<String>,
    _: impl Fn(bool) -> Option<bool> + Send + 'static,
) -> bool {
    false
}
pub(super) fn user() -> Option<String> {
    None
}

pub(super) fn follow_service(_: &Journal, _: ProxyTarget) -> Result<bool, Error> {
    Ok(false)
}
