//! On Windows and mobile platforms no service manager holds the rules
//! while the kernel is down, so `block_when_down` has no effect.
use crate::Failure;
use rivulet_tun::Block;
use std::{path::Path, sync::Arc};

/// No supervisor says here that traffic is refused.
pub(super) fn runs(_: u32) -> bool {
    false
}

pub(super) fn keep() -> Option<Arc<Block>> {
    None
}

pub(super) fn unit() -> Option<String> {
    None
}

/// Nothing has to be stopped to lift the rules.
pub(super) fn stop(_: Option<&str>) -> String {
    String::new()
}

/// Nothing passes a hold on the rules here.
pub(crate) fn inherited(_: &Path) -> Option<Arc<Block>> {
    None
}

pub(crate) fn takes_effect() -> bool {
    false
}

/// Without any rules there is nothing to lift.
pub(crate) fn lift(
    _: &Path,
    _: Option<&crate::supervise::Status>,
) -> Result<Option<&'static str>, Failure> {
    Ok(None)
}

#[cfg(unix)]
impl super::Keeper {
    pub fn pass(&self, _: &mut std::process::Command) {}
}
