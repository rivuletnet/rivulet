//! Shared loopback client construction and upstream process lifetime.
pub(crate) use super::server::{free_udp_address, spawn, spawn_command};
use crate::{Result, transport::NoResolver};
use rivulet_core::{
    buf::BufPool,
    cancel::CancellationToken,
    component::{BuildContext, Dialer, OutboundFactory},
};
use rivulet_transport::{DialOptions, EgressPolicy, SystemDialer};
use serde_json::Value;
use std::sync::Arc;

pub(crate) fn client(
    factory: &dyn OutboundFactory,
    options: &Value,
    pool: &BufPool,
) -> Result<Arc<dyn Dialer>> {
    let settings = factory.validate(options).map_err(|e| format!("{e:?}"))?;
    let cancel = CancellationToken::new();
    let resolver = Arc::new(NoResolver);
    let dialer = Arc::new(SystemDialer::new(
        resolver.clone(),
        pool.clone(),
        cancel.clone(),
        DialOptions::default(),
    ));
    let context = BuildContext::new(dialer, resolver, pool.clone(), cancel)
        .with_direct_udp(Arc::new(EgressPolicy::default()));
    Ok(factory
        .build(&settings, context)
        .map_err(|e| e.to_string())?)
}
