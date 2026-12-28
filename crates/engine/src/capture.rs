//! Persisted device capture and observations of the system settings.
use crate::{
    engine::{EngineError, Inner},
    snapshot::{Instance, Snapshot},
    tun::{TUN_TYPE, TunResource, TunSettings},
};
use rivulet_config::{ComponentId, ComponentSettings, Config};
use rivulet_control::{
    Event,
    types::{
        CaptureActual, CaptureChange, CaptureNetworkService, CaptureSettings, CaptureStatus,
        CaptureUpdate, ProxyEndpoint, SystemProxyStatus,
    },
};
use rivulet_core::component::ComponentKind;
use rivulet_core::reason::Reason;
use rivulet_tun::{
    ProxyTarget, SYSTEM_PROXY, follow_proxy_service, follow_proxy_target, follow_proxy_user,
    proxy_user, switch_system_proxy, system_proxy_status,
};
use std::{
    io,
    net::{Ipv4Addr, Ipv6Addr},
    sync::{Arc, Mutex, Weak, atomic::Ordering},
    time::Duration,
};

struct Grace {
    instance: Arc<Instance>,
    resource: Arc<TunResource>,
    window: Arc<crate::tun::redemption::Redemption>,
}

/// Where the system proxy still has to go.
#[derive(Default)]
struct ProxyMoves {
    /// Not set yet since the start: there may be no network to set it for.
    owed: bool,
    /// The network services it could not be set for.
    failed: Vec<String>,
}

/// How long the capture must differ from what is wanted before it is told:
/// longer than a switch takes, or the settings of another network.
const SURE_MS: u64 = 900;

#[derive(Default)]
struct Seen {
    /// What clients know of the capture.
    told: Option<CaptureStatus>,
    /// Since when it differs from what is wanted, not told yet, and whether
    /// something else made it.
    differs: Option<(u64, bool)>,
}

#[derive(Default)]
pub(crate) struct Capture {
    pub(crate) recheck: Arc<tokio::sync::Notify>,
    grace: Mutex<Option<Grace>>,
    seen: Mutex<Seen>,
    proxy: Mutex<ProxyMoves>,
    /// Keeps shutdown and startup from interrupting a running transaction.
    transaction: Mutex<()>,
}

impl Capture {
    pub(crate) fn grace_remaining(&self) -> Option<u64> {
        self.grace.lock().unwrap().as_ref().map(|g| {
            g.window
                .deadline
                .saturating_duration_since(tokio::time::Instant::now())
                .as_millis()
                .div_ceil(1000) as u64
        })
    }
    pub(crate) fn keeps(&self, id: u64) -> bool {
        self.grace
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|g| g.instance.id == id)
    }
    pub(crate) fn grace_resource(&self) -> Option<Arc<TunResource>> {
        self.grace
            .lock()
            .unwrap()
            .as_ref()
            .map(|g| g.resource.clone())
    }

    /// The capture in effect: the saved one, or none on standby.
    pub(crate) fn desired(
        &self,
        config: &Config,
        platform: Option<&crate::Platform>,
    ) -> CaptureSettings {
        if platform.is_none() && crate::standby::on(config) {
            return CaptureSettings::default();
        }
        self.saved(config, platform)
    }

    /// The capture the device asks for, which standby suspends.
    pub(crate) fn saved(
        &self,
        config: &Config,
        platform: Option<&crate::Platform>,
    ) -> CaptureSettings {
        match platform {
            Some(platform) => CaptureSettings {
                tun: platform.tun.available(),
                ..CaptureSettings::default()
            },
            None => inferred_from(config),
        }
    }

    pub(crate) fn tun_enabled(&self, config: &Config, platform: Option<&crate::Platform>) -> bool {
        platform.is_some() || self.desired(config, None).tun
    }
}

/// Read the desktop capture from machine settings; none is off.
pub(crate) fn inferred_from(config: &Config) -> CaptureSettings {
    config
        .device()
        .get("capture")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default()
}

fn tun_ids(config: &Config) -> impl Iterator<Item = &ComponentId> {
    config.components().iter().filter_map(|(id, component)| {
        (id.kind == ComponentKind::Inbound && component.protocol == TUN_TYPE).then_some(id)
    })
}

fn tun_settings<'a>(snapshot: &'a Snapshot, id: &ComponentId) -> Option<&'a TunSettings> {
    let ComponentSettings::Protocol(settings) = &snapshot.effective.components().get(id)?.settings
    else {
        return None;
    };
    settings.downcast_ref()
}

/// The settings of the TUN inbounds in `snapshot`.
pub(crate) fn tun_in(snapshot: &Snapshot) -> impl Iterator<Item = &TunSettings> {
    tun_ids(&snapshot.effective).filter_map(|id| tun_settings(snapshot, id))
}

/// The TUN interfaces `snapshot` runs on.
pub(crate) fn tun_resources(snapshot: &Snapshot) -> impl Iterator<Item = Arc<TunResource>> {
    tun_ids(&snapshot.effective).filter_map(|id| tun_resource(snapshot.components.get(id)?))
}

fn tun_resource(instance: &Instance) -> Option<Arc<TunResource>> {
    instance.inbound()?.handoff()?.downcast().ok()
}

fn proxy_target<'a>(
    snapshot: &'a Snapshot,
    inbound: Option<&str>,
) -> Result<(&'a str, ProxyTarget), EngineError> {
    let mut candidates = snapshot.components.iter().filter(|(id, instance)| {
        id.kind == ComponentKind::Inbound
            && matches!(instance.protocol.as_str(), "http" | "mixed")
            && inbound.is_none_or(|tag| id.tag.as_str() == tag)
    });
    let (id, instance) = candidates.next().ok_or_else(|| {
        EngineError::NotFound(match inbound {
            Some(tag) => format!("no mixed or HTTP inbound named '{tag}'"),
            None => "no mixed or HTTP inbound for the system proxy".into(),
        })
    })?;
    if candidates.next().is_some() {
        return Err(EngineError::InvalidRequest(
            "choose an inbound for the system proxy when several mixed or HTTP inbounds exist"
                .into(),
        ));
    }
    let mut address = instance
        .inbound()
        .and_then(|i| i.local_addrs().into_iter().next())
        .ok_or_else(|| {
            EngineError::InvalidRequest(format!("inbound '{}' has no listening address", id.tag))
        })?;
    if address.ip().is_unspecified() {
        address.set_ip(if address.is_ipv4() {
            Ipv4Addr::LOCALHOST.into()
        } else {
            Ipv6Addr::LOCALHOST.into()
        });
    }
    Ok((
        id.tag.as_str(),
        ProxyTarget {
            address,
            socks: instance.protocol == "mixed",
        },
    ))
}

fn proxy_endpoint(endpoint: rivulet_tun::ProxyEndpoint) -> ProxyEndpoint {
    ProxyEndpoint {
        enabled: endpoint.enabled,
        host: endpoint.host,
        port: endpoint.port,
    }
}

fn capture_error(step: &str, error: impl std::fmt::Display) -> EngineError {
    EngineError::Io(io::Error::other(format!("{step}: {error}")))
}

/// Why the system proxy is not as asked for.
struct ProxyError {
    text: String,
    /// The user whose settings they are is not logged in.
    user_away: bool,
}
impl ProxyError {
    fn new(step: &str, error: impl std::fmt::Display) -> Self {
        Self {
            text: format!("{step}: {error}"),
            user_away: false,
        }
    }
}

/// A step that changes TUN state, and can put it back if a later step fails.
struct TunChange<'a> {
    resource: Arc<TunResource>,
    settings: &'a TunSettings,
    network: &'a Arc<crate::network::Network>,
    enable: bool,
    previous: Option<TunSettings>,
    redemption: Option<Arc<crate::tun::redemption::Redemption>>,
}

impl TunChange<'_> {
    fn set(&mut self, enable: bool) -> Result<(), String> {
        if !enable {
            if !self.enable {
                self.previous = Some(self.settings.clone());
            }
            let ranges = self
                .redemption
                .as_ref()
                .map_or(&[][..], |r| r.ranges.as_slice());
            self.resource.capture_suspend(&mut self.previous, ranges)?;
            if let Some(window) = &self.redemption {
                self.resource.redeem(window.clone());
            }
            return Ok(());
        }
        if !self.enable {
            return self.previous.take().map_or(Ok(()), |prior| {
                self.resource.capture_apply(&prior, self.network)
            });
        }
        self.resource.capture_apply(self.settings, self.network)?;
        let observed = self.resource.capture_status(self.settings);
        if let Some(reason) = observed.reason {
            return Err(reason);
        }
        if observed.interface_present != Some(true) {
            return Err(format!("TUN interface '{}' is missing", observed.interface));
        }
        if let Some(missing) = observed.routes_missing
            && !missing.is_empty()
        {
            return Err(format!("TUN routes are missing: {}", missing.join(", ")));
        }
        Ok(())
    }
}

fn transition(
    tun: Option<bool>,
    mut set_tun: impl FnMut(bool) -> Result<(), String>,
    commit: impl FnOnce() -> Result<(), EngineError>,
) -> Result<(), EngineError> {
    let changed = match tun {
        Some(on) => {
            set_tun(on).map_err(|e| capture_error(if on { "enable TUN" } else { "disable TUN" }, e))
        }
        None => Ok(()),
    };
    let result = changed.and_then(|()| commit());
    if let Err(error) = &result
        && let Some(on) = tun
        && let Err(rollback) = set_tun(!on)
    {
        return Err(capture_error(
            "roll back device capture",
            format!("{error}; TUN rollback failed: {rollback}"),
        ));
    }
    result
}

impl Inner {
    pub(crate) async fn startup_capture(self: &Arc<Self>) {
        let inner = self.clone();
        let served = tokio::task::spawn_blocking(move || {
            let user = proxy_user();
            let snapshot = inner.snapshot.load_full();
            let desired = inner
                .env
                .capture
                .desired(&snapshot.config, inner.env.options.platform.as_ref());
            let mut served = true;
            if !inner.env.options.hold_inbounds && desired.system_proxy {
                inner.env.capture.proxy.lock().unwrap().owed = true;
                served = inner.proxy_follows_network(&inner.read_capture());
            }
            inner.observe_capture(true);
            user.filter(|_| served)
        })
        .await
        .unwrap_or_default();
        let engine = self.weak.clone();
        if follow_proxy_user(served, move |last| {
            engine.upgrade().map(|inner| inner.move_proxy(last))
        }) {
            // Set when its user comes, whatever the network.
            self.env.capture.proxy.lock().unwrap().owed = false;
        }
    }

    /// Another user is at the computer, whose proxy settings are others:
    /// sets them as at the start. Says whether that worked, and why not to
    /// everybody when this was the `last` try.
    fn move_proxy(&self, last: bool) -> bool {
        let snapshot = self.snapshot.load_full();
        let desired = self
            .env
            .capture
            .desired(&snapshot.config, self.env.options.platform.as_ref());
        let _transaction = self.env.capture.transaction.lock().unwrap();
        if !self.accepting.load(Ordering::SeqCst) {
            return true;
        }
        let problem = if desired.system_proxy {
            self.start_proxy(&snapshot, &desired)
                .err()
                .map(|e| rivulet_control::SystemProblem::SystemProxyFailed { error: e.text })
        } else {
            // What an earlier run could not undo while the user was away.
            self.switch_proxy(None)
                .err()
                .map(|e| rivulet_control::SystemProblem::SystemProxyRestoreFailed { error: e.text })
        };
        self.observe_capture(false);
        let moved = problem.is_none();
        if let Some(problem) = problem.filter(|_| last) {
            self.publish(Event::SystemProblem(problem));
        }
        moved
    }

    fn switch_proxy(&self, target: Option<ProxyTarget>) -> Result<(), ProxyError> {
        let journal = self
            .env
            .network
            .journal()
            .map_err(|e| ProxyError::new("open network change journal", e))?;
        switch_system_proxy(journal, target, || Ok(())).map_err(|e| ProxyError {
            user_away: matches!(e, rivulet_tun::Error::UserAway(_)),
            ..ProxyError::new("change the system proxy", e)
        })
    }

    /// Another network leads out now, or the first one, and has a system
    /// proxy of its own: sets it there, once for each if it does not work.
    /// Returns whether it did.
    fn proxy_follows_network(&self, status: &CaptureStatus) -> bool {
        let mut moves = self.env.capture.proxy.lock().unwrap();
        if !status.desired.system_proxy || status.standby {
            *moves = ProxyMoves::default();
            return false;
        }
        if status.actual.system_proxy == Some(true) && !moves.owed {
            moves.failed.clear();
            return false;
        }
        let services = status.system_proxy.iter().flat_map(|proxy| &proxy.services);
        let services: Vec<_> = services.map(|service| service.id.clone()).collect();
        if services.is_empty() || moves.failed == services {
            return false;
        }
        let snapshot = self.snapshot.load_full();
        let _transaction = self.env.capture.transaction.lock().unwrap();
        if !self.accepting.load(Ordering::SeqCst) {
            return false;
        }
        let set = if moves.owed {
            self.start_proxy(&snapshot, &status.desired).map(|()| true)
        } else {
            self.move_proxy_service(&snapshot, &status.desired)
        };
        set.unwrap_or_else(|error| {
            // The service starts before anyone logs in, and on Windows the
            // settings belong to who does.
            if !error.user_away {
                moves.failed = services;
                self.publish(Event::SystemProblem(
                    rivulet_control::SystemProblem::SystemProxyFailed { error: error.text },
                ));
            }
            false
        }) && {
            *moves = ProxyMoves::default();
            true
        }
    }

    fn move_proxy_service(
        &self,
        snapshot: &Snapshot,
        desired: &CaptureSettings,
    ) -> Result<bool, ProxyError> {
        let (_, target) = proxy_target(snapshot, desired.inbound.as_deref())
            .map_err(|e| ProxyError::new("find the listener", e))?;
        let journal = self
            .env
            .network
            .journal()
            .map_err(|e| ProxyError::new("open network change journal", e))?;
        follow_proxy_service(journal, target)
            .map_err(|e| ProxyError::new("move the system proxy to the network in use", e))
    }

    fn start_proxy(
        &self,
        snapshot: &Snapshot,
        desired: &CaptureSettings,
    ) -> Result<(), ProxyError> {
        let (_, target) = proxy_target(snapshot, desired.inbound.as_deref())
            .map_err(|e| ProxyError::new("find the listener", e))?;
        self.switch_proxy(Some(target))
    }

    /// Keep the proxy on the configured listener across a reload. Change it
    /// only while the current settings still belong to this instance.
    pub(crate) fn commit_capture_config(
        &self,
        current: &Snapshot,
        next: &Snapshot,
        save: impl FnOnce() -> io::Result<()>,
    ) -> Result<(), EngineError> {
        let desired = self
            .env
            .capture
            .desired(&current.config, self.env.options.platform.as_ref());
        let next_desired = self
            .env
            .capture
            .desired(&next.config, self.env.options.platform.as_ref());
        if current.config.device().get("capture") != next.config.device().get("capture")
            && self.env.options.platform.is_some()
        {
            return Err(EngineError::Unsupported(
                "device capture is controlled by the platform".into(),
            ));
        }
        if desired != next_desired {
            let inner = self
                .weak
                .upgrade()
                .ok_or_else(|| EngineError::InvalidRequest("engine is stopping".into()))?;
            return inner.change_capture(current, next, &desired, next_desired, false, save);
        }
        if !SYSTEM_PROXY || !desired.system_proxy {
            return save().map_err(EngineError::Io);
        }
        let inbound = desired.inbound.as_deref();
        let before = proxy_target(current, inbound).ok();
        let after = proxy_target(next, inbound).ok();
        if before == after {
            return save().map_err(EngineError::Io);
        }
        let _transaction = self.env.capture.transaction.lock().unwrap();
        let journal = self.env.network.journal().ok();
        if let Some(journal) = journal
            && self.accepting.load(Ordering::SeqCst)
            && !self.is_retired()
        {
            follow_proxy_target(journal, after.map(|(_, target)| target), save)
                .map_err(|e| capture_error("update the system proxy for the new configuration", e))
        } else {
            save().map_err(EngineError::Io)
        }
    }

    /// Release old redemption routes that another network now owns.
    pub(crate) fn trim_redemption(&self, ranges: rivulet_dns::FakeIpRanges) {
        let grace = self.env.capture.grace.lock().unwrap();
        let Some(g) = grace.as_ref() else { return };
        let allowed: Vec<_> = ranges
            .prefixes()
            .filter(|n| g.window.ranges.contains(n))
            .collect();
        let result = g.resource.redemption_routes(&allowed);
        drop(grace);
        if let Err(e) = result {
            self.publish(Event::SystemProblem(
                rivulet_control::SystemProblem::RedemptionRoutesFailed { error: e },
            ));
            self.end_redemption(None);
        } else if allowed.is_empty() {
            self.end_redemption(None);
        }
    }

    /// Called under the capture transaction or while an upgrade owns the control lock.
    pub(crate) fn end_redemption(&self, retained: Option<&Arc<TunResource>>) {
        let Some(grace) = self.env.capture.grace.lock().unwrap().take() else {
            return;
        };
        grace.window.cancel.cancel();
        if !retained.is_some_and(|r| Arc::ptr_eq(r, &grace.resource)) {
            grace.resource.shutdown();
        }
        self.publish(Event::FakeipChanged(Reason::dns_exit_ended()));
    }

    pub(crate) fn stop_capture(&self) {
        let _transaction = self.env.capture.transaction.lock().unwrap();
        self.end_redemption(None);
        if !SYSTEM_PROXY
            || self.is_retired()
            || self.inbounds_held.load(Ordering::SeqCst)
            || self.env.options.platform.is_some()
        {
            return;
        }
        if let Ok(journal) = self.env.network.journal()
            && let Err(e) = switch_system_proxy(journal, None, || Ok(()))
        {
            self.publish(Event::SystemProblem(
                rivulet_control::SystemProblem::SystemProxyRestoreFailed {
                    error: e.to_string(),
                },
            ));
        }
    }

    pub(crate) async fn set_capture(
        self: &Arc<Self>,
        update: CaptureUpdate,
    ) -> Result<CaptureStatus, EngineError> {
        if self.env.options.platform.is_some() {
            return Err(EngineError::Unsupported(
                "device capture is controlled by the platform".into(),
            ));
        }
        if update.inbound.is_some() && update.system_proxy == Some(false) {
            return Err(EngineError::InvalidRequest(
                "inbound can only be set with the system proxy on".into(),
            ));
        }
        let (generation, request) = {
            let _control = self.control.lock().await;
            let current = self.snapshot.load_full();
            let stored = inferred_from(&current.config);
            let request = stored.updated(&update);
            if update.inbound.is_some() && !request.system_proxy {
                return Err(EngineError::InvalidRequest(
                    "inbound can only be set with the system proxy on".into(),
                ));
            }
            if current.config.device().get("capture").is_some() && stored == request {
                // A repeated request can restore settings changed outside the kernel.
                let status = self.read_capture();
                if status.reason.is_some() {
                    self.change_capture(&current, &current, &stored, request, true, || Ok(()))?;
                }
                return Ok(self.observe_capture(false));
            }
            (current.generation().0, request)
        };
        let engine = crate::Engine {
            inner: self.clone(),
        };
        let changes = serde_json::Map::from_iter([("capture".into(), serde_json::json!(request))]);
        engine
            .set_device(rivulet_control::types::DeviceUpdate {
                base_generation: generation,
                changes,
            })
            .await?;
        Ok(self.observe_capture(false))
    }

    /// Moves capture from `before` to `request`. `restore` puts back what
    /// changed outside the kernel even where the request does not change.
    fn change_capture(
        self: &Arc<Self>,
        snapshot: &Snapshot,
        next: &Snapshot,
        before: &CaptureSettings,
        request: CaptureSettings,
        restore: bool,
        save: impl FnOnce() -> io::Result<()>,
    ) -> Result<(), EngineError> {
        let _transaction = self.env.capture.transaction.lock().unwrap();
        if self.env.options.platform.is_some() {
            return Err(EngineError::Unsupported(
                "device capture is controlled by the platform".into(),
            ));
        }
        if !self.accepting.load(Ordering::SeqCst)
            || self.is_retired()
            || self.inbounds_held.load(Ordering::SeqCst)
        {
            return Err(EngineError::InvalidRequest(
                "the engine is not accepting capture changes".into(),
            ));
        }
        if !request.system_proxy && request.inbound.is_some() {
            return Err(EngineError::InvalidRequest(
                "inbound can only be set with the system proxy on".into(),
            ));
        }
        let journal = self
            .env
            .network
            .journal()
            .map_err(|e| capture_error("open network change journal", e))?;
        let target = if request.system_proxy {
            if !SYSTEM_PROXY {
                return Err(EngineError::Unsupported(
                    "system proxy settings require macOS or Windows".into(),
                ));
            }
            let (_, target) = proxy_target(next, request.inbound.as_deref())?;
            Some(target)
        } else {
            None
        };

        let current_tun = tun_ids(&snapshot.effective)
            .find_map(|id| snapshot.components.get(id).map(|instance| (id, instance)));
        // TUN changes only when its switch does, or to restore it.
        let tun_moves = restore || request.tun != before.tun;
        let mut change = if request.tun && tun_moves {
            let (id, instance) = tun_ids(&next.effective)
                .find_map(|id| next.components.get(id).map(|instance| (id, instance)))
                .ok_or_else(|| EngineError::NotFound("no tun inbound on this device".into()))?;
            Some(tun_change(id, instance, next, &self.env.network, true)?)
        } else if request.tun || !tun_moves {
            None
        } else if let Some((id, instance)) = current_tun {
            Some(tun_change(
                id,
                instance,
                snapshot,
                &self.env.network,
                false,
            )?)
        } else {
            None
        };
        if let Some(change) = &mut change {
            if change.enable {
                change.redemption = self
                    .env
                    .capture
                    .grace
                    .lock()
                    .unwrap()
                    .as_ref()
                    .filter(|g| Arc::ptr_eq(&g.resource, &change.resource))
                    .map(|g| g.window.clone());
            } else if !request.system_proxy
                // Standby undoes every system change at once.
                && !crate::standby::on(&next.config)
                && cfg!(any(target_os = "macos", target_os = "linux"))
                && !self.env.options.ios_shape
                && !snapshot.effective.has_dns_servers()
                && let Some((id, _)) = current_tun
            {
                change.redemption =
                    crate::tun::redemption::Redemption::new(self, snapshot, id.tag.clone());
            }
        }
        let result = transition(
            change.as_ref().map(|change| change.enable),
            |on| change.as_mut().expect("a TUN change was prepared").set(on),
            || {
                if SYSTEM_PROXY {
                    switch_system_proxy(journal, target, save)
                        .map_err(|e| capture_error("switch device capture", e))
                } else {
                    save().map_err(|e| capture_error("save capture state", e))
                }
            },
        );
        if let Err(e) = result {
            self.observe_capture(true);
            return Err(e);
        }
        if let Some(change) = change {
            if change.enable {
                self.end_redemption(Some(&change.resource));
            } else if let (Some(window), Some((_, instance))) = (change.redemption, current_tun) {
                self.flows
                    .cancel(rivulet_control::FlowEndReason::Closed, |f| {
                        f.uses_instance(instance.id)
                    });
                *self.env.capture.grace.lock().unwrap() = Some(Grace {
                    instance: instance.clone(),
                    resource: change.resource.clone(),
                    window: window.clone(),
                });
                self.publish(Event::FakeipChanged(Reason::dns_exit_started()));
                let weak = Arc::downgrade(self);
                tokio::spawn(async move {
                    tokio::select! {
                        () = window.cancel.cancelled() => return,
                        () = tokio::time::sleep_until(window.deadline) => {}
                    }
                    if let Some(inner) = weak.upgrade() {
                        let _control = inner.control.lock().await;
                        let _transaction = inner.env.capture.transaction.lock().unwrap();
                        if !window.cancel.is_cancelled() {
                            inner.end_redemption(None);
                        }
                    }
                });
            }
        }
        Ok(())
    }

    pub(crate) async fn capture_status(self: &Arc<Self>) -> CaptureStatus {
        let _control = self.control.lock().await;
        let inner = self.clone();
        tokio::task::spawn_blocking(move || {
            let mut status = inner.read_capture();
            if inner.proxy_follows_network(&status) {
                status = inner.read_capture();
            }
            inner.report_capture(status, true, None)
        })
        .await
        .unwrap_or_else(|_| self.observe_capture(true))
    }

    /// Reads capture again and announces it if it changed, off the async
    /// threads (the reads are blocking system calls).
    pub(crate) fn announce_capture(self: &Arc<Self>) {
        let inner = self.clone();
        tokio::task::spawn_blocking(move || {
            inner.observe_capture(false);
        });
    }

    fn observe_capture(&self, external: bool) -> CaptureStatus {
        self.report_capture(self.read_capture(), external, None)
    }

    /// Announces the capture as it was read, if it is not as clients know it.
    /// Something else changed it only where it is not as wanted, and that
    /// only counts once it stays so: while the capture is being switched,
    /// one look finds the choice and the settings apart.
    pub(crate) fn report_capture(
        &self,
        status: CaptureStatus,
        external: bool,
        wake: Option<Reason>,
    ) -> CaptureStatus {
        // A kernel that is stopping gives the capture back itself.
        let external = external && self.accepting.load(Ordering::SeqCst);
        let mut seen = self.env.capture.seen.lock().unwrap();
        let known = seen.told.as_ref().is_none_or(|told| same(told, &status));
        if known && wake.is_none() {
            seen.differs = None;
            seen.told = Some(status.clone());
            return status;
        }
        let mut external = external && status.reason.is_some();
        if status.reason.is_some() && wake.is_none() {
            let now = self.now_ms();
            let (since, theirs) = *seen.differs.get_or_insert((now, external));
            if now.saturating_sub(since) < SURE_MS {
                // A single notification must suffice even when no second
                // change follows it. This also covers a manual capture.get.
                self.env.capture.recheck.notify_one();
                return status;
            }
            external = theirs;
        }
        self.publish(Event::CaptureChanged(Box::new(CaptureChange {
            external,
            status: status.clone(),
            details: Some(wake.unwrap_or_else(|| {
                if external {
                    Reason::capture_external_change()
                } else {
                    Reason::capture_changed()
                }
            })),
        })));
        *seen = Seen {
            told: Some(status.clone()),
            differs: None,
        };
        status
    }

    pub(crate) fn read_capture(&self) -> CaptureStatus {
        let snapshot = self.snapshot.load_full();
        let platform = self.env.options.platform.as_ref();
        let mut status = CaptureStatus {
            device_name: {
                let name = crate::os::host_name();
                (!name.is_empty()).then_some(name)
            },
            platform_controlled: platform.is_some(),
            // Compared with what is observed below, then replaced with the
            // saved choice.
            desired: self.env.capture.desired(&snapshot.config, platform),
            standby: platform.is_none() && crate::standby::on(&snapshot.config),
            actual: CaptureActual {
                system_proxy: Some(false),
                tun: Some(false),
            },
            reason: None,
            details: None,
            system_proxy: None,
            tun: tun_ids(&snapshot.effective).find_map(|id| {
                let resource = tun_resource(snapshot.components.get(id)?)?;
                Some(resource.capture_status(tun_settings(&snapshot, id)?))
            }),
        };
        if let Some(platform) = platform {
            status.actual.tun = Some(platform.tun.available());
        } else {
            match system_proxy_status(self.env.network.journal().ok()) {
                Ok(proxy) => {
                    status.system_proxy = proxy.map(|proxy| SystemProxyStatus {
                        services: proxy
                            .services
                            .into_iter()
                            .map(|service| CaptureNetworkService {
                                id: service.id,
                                name: service.name,
                            })
                            .collect(),
                        http: proxy_endpoint(proxy.http),
                        https: proxy_endpoint(proxy.https),
                        socks: proxy_endpoint(proxy.socks),
                        pac_enabled: proxy.pac_enabled,
                        auto_discovery: proxy.auto_discovery,
                        owned: proxy.owned,
                    })
                }
                Err(e) => {
                    status.actual.system_proxy = None;
                    status.reason = Some(e.to_string());
                    status.details = Some(Reason::capture_proxy_read_failed());
                }
            }
            if let Some(proxy) = &status.system_proxy {
                status.actual.system_proxy = Some(proxy.owned);
            }
            if let Some(tun) = &status.tun {
                if let Some(reason) = &tun.reason {
                    status.actual.tun = None;
                    status.reason = Some(reason.clone());
                    status.details = tun.details.clone();
                } else {
                    status.actual.tun = Some(
                        tun.interface_present == Some(true)
                            && tun.routes_missing.as_ref().is_some_and(Vec::is_empty),
                    );
                }
            }
        }
        if status.reason.is_none()
            && let Some((message, details)) = mismatch(&status)
        {
            status.reason = Some(message.into());
            status.details = Some(details);
        }
        status.desired = self.env.capture.saved(&snapshot.config, platform);
        status
    }
}

/// Whether both say the same of what is captured, whatever the interfaces and
/// services it is done with.
fn same(a: &CaptureStatus, b: &CaptureStatus) -> bool {
    fn why(s: &CaptureStatus) -> (bool, Option<&rivulet_control::ReasonCode>) {
        (s.reason.is_some(), s.details.as_ref().map(|r| &r.code))
    }
    (a.desired == b.desired && a.actual == b.actual && a.standby == b.standby) && why(a) == why(b)
}

/// `system proxy on, TUN off`; `?` where unknown.
pub(crate) fn ways(system_proxy: Option<bool>, tun: Option<bool>) -> String {
    let state = |on: Option<bool>| match on {
        Some(true) => "on",
        Some(false) => "off",
        None => "?",
    };
    format!("system proxy {}, TUN {}", state(system_proxy), state(tun))
}

/// Why the observed capture differs from the desired one, TUN first.
fn mismatch(status: &CaptureStatus) -> Option<(&'static str, Reason)> {
    let (desired, actual) = (&status.desired, &status.actual);
    if actual.tun == Some(!desired.tun) {
        return Some(match (&status.tun, desired.tun) {
            (Some(tun), true) => (
                "the TUN interface or one of its routes is missing",
                Reason::capture_tun_incomplete(tun.interface.clone()),
            ),
            (None, true) => ("there is no active TUN inbound", Reason::capture_no_tun()),
            (_, false) => (
                "Rivulet's TUN capture is still active",
                Reason::capture_still_active(),
            ),
        });
    }
    if actual.system_proxy == Some(!desired.system_proxy) {
        return Some(if !desired.system_proxy {
            (
                "Rivulet's system proxy is still active",
                Reason::capture_still_active(),
            )
        } else if !SYSTEM_PROXY {
            (
                "system proxy settings require macOS or Windows",
                Reason::capture_proxy_unsupported(),
            )
        } else if status
            .system_proxy
            .as_ref()
            .is_some_and(|proxy| proxy.services.is_empty())
        {
            (
                "no primary network service is active",
                Reason::capture_no_primary_service(),
            )
        } else {
            (
                "the active system proxy settings do not match Rivulet's settings",
                Reason::capture_proxy_mismatch(),
            )
        });
    }
    None
}

fn tun_change<'a>(
    id: &ComponentId,
    instance: &Instance,
    snapshot: &'a Snapshot,
    network: &'a Arc<crate::network::Network>,
    enable: bool,
) -> Result<TunChange<'a>, EngineError> {
    let resource =
        tun_resource(instance).ok_or_else(|| capture_error("find TUN interface", &id.tag))?;
    let settings = snapshot
        .tun
        .as_ref()
        .filter(|t| t.id == *id)
        .map(|t| &t.settings)
        .or_else(|| tun_settings(snapshot, id))
        .ok_or_else(|| capture_error("read TUN settings", &id.tag))?;
    Ok(TunChange {
        resource,
        settings,
        network,
        enable,
        previous: None,
        redemption: None,
    })
}

/// Coalesce a burst of route and proxy changes. Keep a slow safety check
/// for dropped notifications and use the original poll when unavailable.
async fn wait_for_check(changes: &tokio::sync::Notify, subscribed: bool) {
    let earliest = tokio::time::Instant::now() + Duration::from_secs(1);
    if subscribed {
        tokio::select! {
            () = changes.notified() => {}
            () = tokio::time::sleep(Duration::from_secs(60)) => return,
        }
    }
    tokio::time::sleep_until(earliest).await;
}

pub(crate) async fn watch(engine: Weak<Inner>) {
    let Some(inner) = engine.upgrade() else {
        return;
    };
    let changes = inner.env.capture.recheck.clone();
    let stop = inner.env.root.clone();
    let routes = inner.env.network.watching_routes();
    #[cfg(target_os = "macos")]
    let mut resumes = inner.power.subscribe();
    #[cfg(target_os = "macos")]
    let proxy = {
        let changes = changes.clone();
        rivulet_tun::watch_system_proxy(move || changes.notify_one())
    };
    #[cfg(target_os = "macos")]
    let subscribed = routes && proxy.is_ok();
    #[cfg(not(target_os = "macos"))]
    let subscribed = routes && !SYSTEM_PROXY;
    drop(inner);
    // Close the gap between startup_capture and subscribing.
    changes.notify_one();
    loop {
        let check = wait_for_check(&changes, subscribed);
        #[cfg(target_os = "macos")]
        let resumed = tokio::select! {
            () = stop.cancelled() => return,
            () = check => false,
            notice = resumes.recv() => match notice { Err(tokio::sync::broadcast::error::RecvError::Closed) => return, _ => true },
        };
        #[cfg(not(target_os = "macos"))]
        tokio::select! {
            () = stop.cancelled() => return,
            () = check => (),
        }
        let Some(inner) = engine.upgrade() else {
            return;
        };
        if inner.env.root.is_cancelled() {
            return;
        }
        if inner.is_retired() || inner.inbounds_held.load(Ordering::SeqCst) {
            continue;
        }
        #[cfg(target_os = "macos")]
        if resumed {
            let _control = inner.control.lock().await;
            let snapshot = inner.snapshot.load_full();
            if inner
                .env
                .capture
                .desired(&snapshot.config, inner.env.options.platform.as_ref())
                .tun
            {
                let resources: Vec<_> = tun_resources(&snapshot).collect();
                let engine = inner.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    let wake = resources
                        .iter()
                        .find_map(|resource| resource.verify_dns_after_wake());
                    engine.report_capture(engine.read_capture(), true, wake);
                })
                .await;
                continue;
            }
        }
        inner.capture_status().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    #[tokio::test(start_paused = true)]
    async fn capture_waits_for_changes_but_confirms_a_lone_notification() {
        let changes = tokio::sync::Notify::new();
        let start = tokio::time::Instant::now();
        wait_for_check(&changes, true).await;
        assert_eq!(start.elapsed(), Duration::from_secs(60));
        for _ in 0..20 {
            changes.notify_one();
        }
        wait_for_check(&changes, true).await;
        assert_eq!(start.elapsed(), Duration::from_secs(61));
        wait_for_check(&changes, true).await;
        assert_eq!(start.elapsed(), Duration::from_secs(121));
        wait_for_check(&changes, false).await;
        assert_eq!(start.elapsed(), Duration::from_secs(122));
    }

    #[test]
    fn capture_defaults_to_off_and_reads_both_switches() {
        let registry = crate::Registry::new();
        let settings = |system_proxy, tun, inbound: Option<&str>| CaptureSettings {
            system_proxy,
            tun,
            inbound: inbound.map(Into::into),
        };
        for (input, expected) in [
            ("{}", settings(false, false, None)),
            (
                r#"{"capture":{"system_proxy":true,"inbound":"local"}}"#,
                settings(true, false, Some("local")),
            ),
            (
                r#"{"capture":{"system_proxy":true,"tun":true}}"#,
                settings(true, true, None),
            ),
            // Saved while capture was one of three, read as the switches.
            (
                r#"{"capture":{"mode":"system_proxy","inbound":"local"}}"#,
                settings(true, false, Some("local")),
            ),
            (r#"{"capture":{"mode":"tun"}}"#, settings(false, true, None)),
            (
                r#"{"capture":{"mode":"off"}}"#,
                settings(false, false, None),
            ),
        ] {
            let config =
                rivulet_config::parse_config_with_device(r#"{"final":"direct"}"#, input, &registry)
                    .unwrap();
            assert_eq!(
                Capture::default().desired(&config, None),
                expected,
                "{input}"
            );
            assert!(config.device()["capture"].get("mode").is_none(), "{input}");
        }
        let invalid = rivulet_config::parse_config_with_device(
            r#"{"final":"direct"}"#,
            r#"{"capture":{"tun":true,"inbound":"local"}}"#,
            &registry,
        );
        assert!(invalid.is_err(), "an inbound needs the system proxy on");
        // Only read from older state directories: a change cannot use it.
        let changes = serde_json::json!({"capture":{"mode":"tun"}});
        let stale = rivulet_config::structure::update_device(
            &serde_json::json!({}),
            changes.as_object().unwrap(),
        );
        assert!(stale.is_err());
    }

    #[test]
    fn updates_change_only_the_switches_they_name() {
        let both = CaptureSettings {
            system_proxy: true,
            tun: true,
            inbound: Some("local".into()),
        };
        let tun_off = both.updated(&CaptureUpdate {
            tun: Some(false),
            ..CaptureUpdate::default()
        });
        assert_eq!((tun_off.system_proxy, tun_off.tun), (true, false));
        assert_eq!(tun_off.inbound.as_deref(), Some("local"));
        let proxy_off = both.updated(&CaptureUpdate {
            system_proxy: Some(false),
            ..CaptureUpdate::default()
        });
        assert_eq!((proxy_off.system_proxy, proxy_off.tun), (false, true));
        assert_eq!(proxy_off.inbound, None, "the inbound goes with the proxy");
    }

    /// Every move between the four combinations, with the save failing or
    /// not: TUN changes only when its switch does, and a failure leaves both
    /// as they were.
    #[test]
    fn every_combination_switches_and_rolls_back() {
        let combos = [(false, false), (true, false), (false, true), (true, true)];
        for (from_proxy, from_tun) in combos {
            for (to_proxy, to_tun) in combos {
                for fail in [false, true] {
                    let tun = Cell::new(from_tun);
                    let proxy = Cell::new(from_proxy);
                    let tun_steps = RefCell::new(Vec::new());
                    let result = transition(
                        (to_tun != from_tun).then_some(to_tun),
                        |on| {
                            tun_steps.borrow_mut().push(on);
                            tun.set(on);
                            Ok(())
                        },
                        || {
                            if fail {
                                return Err(capture_error("save capture state", "test failure"));
                            }
                            proxy.set(to_proxy);
                            Ok(())
                        },
                    );
                    let case =
                        format!("{from_proxy}/{from_tun} -> {to_proxy}/{to_tun}, fail {fail}");
                    assert_eq!(result.is_err(), fail, "{case}");
                    let expected = if fail {
                        (from_proxy, from_tun)
                    } else {
                        (to_proxy, to_tun)
                    };
                    assert_eq!((proxy.get(), tun.get()), expected, "{case}");
                    let steps = match (to_tun != from_tun, fail) {
                        (false, _) => vec![],
                        (true, false) => vec![to_tun],
                        (true, true) => vec![to_tun, from_tun],
                    };
                    assert_eq!(*tun_steps.borrow(), steps, "{case}");
                }
            }
        }
    }

    #[test]
    fn a_failed_commit_restores_mock_system_state() {
        for was_on in [true, false] {
            let tun = Cell::new(was_on);
            let steps = RefCell::new(Vec::new());
            let result = transition(
                Some(!was_on),
                |on| {
                    steps.borrow_mut().push(on);
                    tun.set(on);
                    Ok(())
                },
                || Err(capture_error("save capture state", "test failure")),
            );
            assert!(
                result
                    .unwrap_err()
                    .to_string()
                    .contains("save capture state")
            );
            assert_eq!(tun.get(), was_on);
            assert_eq!(*steps.borrow(), [!was_on, was_on]);
        }
    }

    #[test]
    fn a_partial_tun_failure_is_undone_before_commit() {
        let tun = Cell::new(false);
        let result = transition(
            Some(true),
            |on| {
                tun.set(on);
                if on {
                    Err("could not add all routes".into())
                } else {
                    Ok(())
                }
            },
            || panic!("cannot commit after a failed TUN change"),
        );
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("could not add all routes")
        );
        assert!(!tun.get());
    }
}
