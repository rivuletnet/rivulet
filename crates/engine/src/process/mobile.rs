//! Android and iOS tell no one which process holds a socket. Android's app
//! answers through [`super::FindPackage`].
use super::{Result, Socket};
use rivulet_route::ProcessIdentity;

pub(super) const SUPPORTED: bool = false;

pub(super) fn owner(_: Socket) -> Result<ProcessIdentity> {
    Err("process_platform_unsupported")
}

pub(super) fn owners(sockets: &[Socket]) -> Vec<Result<ProcessIdentity>> {
    vec![Err("process_platform_unsupported"); sockets.len()]
}

pub(crate) fn app_name(_: &str) -> Option<String> {
    None
}
