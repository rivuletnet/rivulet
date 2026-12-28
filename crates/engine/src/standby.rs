//! Standby: the daemon keeps running with its control interface only. No
//! inbound listens, no endpoint runs and nothing captures the device's
//! traffic; resuming builds them again. The state is the device setting
//! `standby`, so restarts, the supervisor and upgrades keep it.
use crate::engine::{ControlGuard, Engine, EngineError, FlowPolicy};
use rivulet_config::Config;
use rivulet_control::types::{DeviceUpdate, Standby};
use std::sync::atomic::Ordering;

/// The device setting that holds the state.
pub(crate) const KEY: &str = "standby";

/// The names of an endpoint on standby: none.
pub(crate) fn no_names() -> std::sync::Arc<dyn rivulet_core::component::NameService> {
    struct NoNames;
    impl rivulet_core::component::NameService for NoNames {
        fn lookup(
            &self,
            _: &rivulet_core::addr::DomainName,
            _: bool,
        ) -> rivulet_core::component::NameLookup {
            rivulet_core::component::NameLookup::NotOwned
        }
        fn reverse(&self, _: std::net::IpAddr) -> Option<rivulet_core::addr::DomainName> {
            None
        }
        fn owns(&self, _: &rivulet_core::addr::DomainName) -> bool {
            false
        }
    }
    std::sync::Arc::new(NoNames)
}

/// Whether `config`'s device settings put the daemon on standby.
pub(crate) fn on(config: &Config) -> bool {
    config
        .device()
        .get(KEY)
        .and_then(serde_json::Value::as_bool)
        == Some(true)
}

impl Engine {
    /// Whether the daemon is on standby.
    pub fn standby(&self) -> Standby {
        Standby {
            standby: on(self.snapshot().config()),
        }
    }

    /// Since when it has been serving, in Unix milliseconds: its start or the
    /// end of its last standby.
    pub(crate) fn active_since(&self) -> Option<u64> {
        let resumed = self.inner.resumed_at_ms.load(Ordering::Relaxed);
        (!self.standby().standby).then(|| resumed.max(self.inner.started_at_ms))
    }

    /// Goes on standby or resumes, closing every connection through the
    /// inbounds and endpoints that stop or start.
    pub async fn set_standby(&self, standby: bool) -> Result<Standby, EngineError> {
        self.set_standby_guarded(standby, ControlGuard::Open).await
    }

    pub(crate) async fn set_standby_guarded(
        &self,
        standby: bool,
        guard: ControlGuard,
    ) -> Result<Standby, EngineError> {
        if self.inner.env.options.platform.is_some() {
            return Err(EngineError::Unsupported(
                "the platform's VPN service starts and stops the engine".into(),
            ));
        }
        let current = self.snapshot();
        if on(current.config()) != standby {
            let changes = serde_json::Map::from_iter([(
                KEY.into(),
                // Resuming removes the setting: no standby is the default.
                if standby {
                    serde_json::Value::Bool(true)
                } else {
                    serde_json::Value::Null
                },
            )]);
            self.set_device_with(
                DeviceUpdate {
                    base_generation: current.generation().0,
                    changes,
                },
                guard,
                Some(FlowPolicy::Interrupt),
            )
            .await?;
            if !standby {
                let now = crate::layers::now_ms();
                self.inner.resumed_at_ms.store(now, Ordering::Relaxed);
            }
        }
        if standby {
            // Nothing of the device's traffic goes through the daemon.
            self.inner.env.network.clear_mtu_routes();
        }
        // Capture reports standby too: its event tells clients.
        self.inner.announce_capture();
        Ok(self.standby())
    }
}
