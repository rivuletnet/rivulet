//! Multicast DNS spoken here, where the system offers no service for it
//! that every version has (Windows, Linux).
use super::{Report, Reports, SERVICE, Sight, Trouble, wire};
use mdns_sd::{ScopedIp, ServiceDaemon, ServiceEvent, ServiceInfo};
use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr, SocketAddrV6},
    time::Duration,
};
use tokio::{task::AbortHandle, time::timeout};

pub(super) struct System {
    reports: Reports,
    daemon: Option<ServiceDaemon>,
    shown: Option<String>,
    looking: Option<AbortHandle>,
}

fn service() -> String {
    format!("{SERVICE}.local.")
}

impl System {
    pub fn new(reports: Reports) -> Self {
        Self {
            reports,
            daemon: None,
            shown: None,
            looking: None,
        }
    }

    fn daemon(&mut self) -> mdns_sd::Result<&ServiceDaemon> {
        if self.daemon.is_none() {
            self.daemon = Some(ServiceDaemon::new()?);
        }
        Ok(self.daemon.as_ref().expect("made above"))
    }

    fn report(&self, result: mdns_sd::Result<()>) {
        if result.is_err() {
            let _ = self.reports.send(Report::Trouble(Some(Trouble::Failed)));
        }
    }

    pub fn show(&mut self, port: u16, txt: &HashMap<String, String>) {
        let result = (|| {
            // Neither says who this is: that is in the TXT entries.
            let name = wire::text(&wire::nonce()).replace(['_', '-'], "0");
            let host = format!("{name}.local.");
            let info = ServiceInfo::new(&service(), &name, &host, "", port, txt.clone())?
                .enable_addr_auto();
            let full = info.get_fullname().to_owned();
            self.daemon()?.register(info)?;
            self.shown = Some(full);
            Ok(())
        })();
        self.report(result);
    }

    pub fn hide(&mut self) {
        if let (Some(daemon), Some(name)) = (&self.daemon, self.shown.take()) {
            let _ = daemon.unregister(&name);
        }
    }

    pub fn look(&mut self) {
        let found = match self.daemon().and_then(|daemon| daemon.browse(&service())) {
            Ok(found) => found,
            Err(error) => return self.report(Err(error)),
        };
        let reports = self.reports.clone();
        let task = tokio::task::spawn_local(async move {
            while let Ok(event) = found.recv_async().await {
                let report = match event {
                    ServiceEvent::ServiceResolved(service) => Report::Saw(Sight {
                        addresses: service
                            .addresses
                            .iter()
                            .map(|address| place(address, service.port))
                            .collect(),
                        txt: service
                            .txt_properties
                            .iter()
                            .map(|entry| (entry.key().to_owned(), entry.val_str().to_owned()))
                            .collect(),
                        instance: service.fullname.clone(),
                    }),
                    ServiceEvent::ServiceRemoved(_, name) => Report::Lost(name),
                    _ => continue,
                };
                if reports.send(report).is_err() {
                    break;
                }
            }
        });
        self.looking = Some(task.abort_handle());
    }

    pub fn rest(&mut self) {
        if let Some(task) = self.looking.take() {
            task.abort();
        }
        if let Some(daemon) = &self.daemon {
            let _ = daemon.stop_browse(&service());
        }
    }

    /// Says goodbye, so that nobody keeps seeing this device.
    pub async fn leave(&mut self) {
        let Some(daemon) = self.daemon.take() else {
            return;
        };
        if let Some(name) = self.shown.take()
            && let Ok(done) = daemon.unregister(&name)
        {
            let _ = timeout(Duration::from_millis(500), done.recv_async()).await;
        }
        let _ = daemon.shutdown();
    }
}

fn place(address: &ScopedIp, port: u16) -> SocketAddr {
    match (address, address.to_ip_addr()) {
        (ScopedIp::V6(scoped), IpAddr::V6(ip)) if ip.is_unicast_link_local() => {
            SocketAddrV6::new(ip, port, 0, scoped.scope_id().index).into()
        }
        (_, ip) => (ip, port).into(),
    }
}
