//! `tun.block_when_down`: refusing the traffic that would go into the TUN
//! interface while nothing serves it. The rules go in before the routes
//! and stay when this process ends, however it ends; what lifts them is
//! the service that keeps them stopping, or [`Inner::sync_block`] once the
//! settings no longer ask for them.
use crate::{engine::Inner, network::BYPASS_MARK, tun::TunSettings};
use rivulet_control::types::{BlockWhenDown, BlockWhenDownState};
use rivulet_core::reason::Reason;
use rivulet_tun::{Block, BlockRules, RouteSet};
use std::{
    collections::BTreeSet,
    net::IpAddr,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

/// Name servers that may be asked over their interface.
pub(crate) type Resolvers = Vec<(String, IpAddr)>;

/// The rules of this engine, if the system service keeps them.
#[derive(Default)]
pub(crate) struct Blocker {
    block: Option<Arc<Block>>,
    state: Mutex<State>,
    /// macOS: keeps Rivulet's own traffic off the rules a process before
    /// this one left, until there is a TUN interface.
    #[cfg(target_os = "macos")]
    lease: Mutex<Option<crate::network::Lease>>,
}

#[derive(Default)]
struct State {
    /// The interfaces that had the rules so far: during a reload the one
    /// that goes away still carries traffic.
    tuns: BTreeSet<String>,
    /// What the interface captures, while the rules are asked for.
    captured: Option<RouteSet>,
    resolvers: Resolvers,
    /// Why the rules are not as asked for.
    error: Option<String>,
}

impl Blocker {
    pub(crate) fn new(block: Option<Arc<Block>>) -> Self {
        Self {
            block,
            state: Mutex::default(),
            #[cfg(target_os = "macos")]
            lease: Mutex::default(),
        }
    }

    pub(crate) fn available(&self) -> bool {
        self.block.is_some()
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Refuses `captured` anywhere but in the interface `tun`.
    pub(crate) fn hold(&self, tun: &str, captured: &RouteSet) -> Result<(), String> {
        let mut state = self.lock();
        state.tuns.insert(tun.into());
        state.captured = Some(captured.clone());
        self.put(&mut state)
    }

    /// The routes or bridges of the system changed.
    pub(crate) fn refresh(&self) -> Result<(), String> {
        self.put(&mut self.lock())
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn set_resolvers(&self, resolvers: Resolvers) -> Result<(), String> {
        let mut state = self.lock();
        state.resolvers = resolvers;
        self.put(&mut state)
    }

    fn put(&self, state: &mut State) -> Result<(), String> {
        let (Some(block), Some(captured)) = (&self.block, &state.captured) else {
            return Ok(());
        };
        let rules = BlockRules {
            tuns: state.tuns.clone(),
            bypass_mark: BYPASS_MARK,
            captured: captured.clone(),
            resolvers: state.resolvers.clone(),
        };
        let put = block.set(&rules).map_err(|e| e.to_string());
        state.error = put.as_ref().err().cloned();
        put
    }

    /// Lifts the rules, also those of a process before this one.
    pub(crate) fn release(&self) -> Result<(), String> {
        let mut state = self.lock();
        state.captured = None;
        let lifted = match &self.block {
            Some(block) => block.clear().map_err(|e| e.to_string()),
            None => Ok(()),
        };
        state.error = lifted.as_ref().err().cloned();
        #[cfg(target_os = "macos")]
        drop(
            self.lease
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take(),
        );
        lifted
    }

    /// Sends Rivulet's own traffic around the rules that are in place
    /// already. On Linux its mark does that.
    #[cfg(target_os = "macos")]
    pub(crate) fn avoid(network: &Arc<crate::network::Network>) -> Result<(), String> {
        let blocker = &network.blocker;
        if let Some(index) = blocker.block.as_ref().and_then(|b| b.interface()) {
            let lease = network.acquire(index)?;
            *blocker.lease.lock().unwrap_or_else(PoisonError::into_inner) = Some(lease);
        }
        Ok(())
    }

    fn status(&self, tun_up: bool) -> BlockWhenDown {
        let (state, details) = match &self.block {
            None => (
                BlockWhenDownState::Unavailable,
                Some(Reason::block_needs_service()),
            ),
            Some(block) => match (self.lock().error.clone(), block.present()) {
                (Some(error), _) => (
                    BlockWhenDownState::Unavailable,
                    Some(Reason::block_failed(error)),
                ),
                (None, Err(e)) => (
                    BlockWhenDownState::Unavailable,
                    Some(Reason::block_failed(e.to_string())),
                ),
                (None, Ok(true)) if tun_up => (BlockWhenDownState::Ready, None),
                (None, Ok(true)) => (BlockWhenDownState::Blocking, Some(Reason::block_tun_down())),
                (None, Ok(false)) => (
                    BlockWhenDownState::Unavailable,
                    Some(Reason::block_not_started()),
                ),
            },
        };
        BlockWhenDown { state, details }
    }
}

impl Inner {
    /// Lifts the rules when no TUN inbound in use asks for them. The inbound
    /// itself puts them in place, before its routes.
    pub(crate) fn sync_block(&self) {
        let blocker = &self.env.network.blocker;
        let result = if !self.block_wanted() {
            blocker.release()
        } else if blocker.available() || self.env.options.platform.is_some() {
            Ok(())
        } else {
            Err("block_when_down only works in the system service on Linux and macOS".into())
        };
        self.report_block(result);
    }

    fn block_wanted(&self) -> bool {
        let snapshot = self.snapshot.load_full();
        self.env
            .capture
            .tun_enabled(&snapshot.config, self.env.options.platform.as_ref())
            && crate::capture::tun_in(&snapshot).any(TunSettings::blocks_when_down)
    }

    /// Publishes a failure to change the rules, unless it was the last thing
    /// published about them.
    pub(crate) fn report_block(&self, result: Result<(), String>) {
        let mut last = self
            .block_problem
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let error = result.err();
        if *last == error {
            return;
        }
        last.clone_from(&error);
        drop(last);
        if let Some(error) = error {
            self.publish(rivulet_control::Event::SystemProblem(
                rivulet_control::SystemProblem::BlockWhenDownFailed { error },
            ));
        }
    }

    /// Changes the rules in place, off the async threads (it reads the
    /// system's routes).
    pub(crate) async fn refresh_block(
        self: &Arc<Self>,
        change: impl FnOnce(&Blocker) -> Result<(), String> + Send + 'static,
    ) {
        if !self.env.network.blocker.available() {
            return;
        }
        let inner = self.clone();
        let _ = tokio::task::spawn_blocking(move || {
            let network = &inner.env.network;
            if !network.is_frozen() {
                inner.report_block(change(&network.blocker));
            }
        })
        .await;
    }

    /// The state `daemon.info` reports; none with the setting off.
    pub(crate) fn block_status(&self) -> Option<BlockWhenDown> {
        if self.env.options.platform.is_some() || !self.block_wanted() {
            return None;
        }
        let snapshot = self.snapshot.load_full();
        let up = crate::capture::tun_resources(&snapshot).any(|tun| tun.routes_installed());
        Some(self.env.network.blocker.status(up))
    }
}
