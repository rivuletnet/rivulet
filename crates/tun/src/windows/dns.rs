//! The system resolver pointed at Rivulet: DNS servers on the TUN
//! interface, which is the preferred one. Windows still asks the servers of
//! every other interface at the same time and takes the first answer, so
//! filters keep its DNS client from reaching those. Both go away with the
//! process.
use crate::{Error, Iface, Journal, handover::DnsHeld, system_dns::DnsMechanism};
use rivulet_windows::{
    adapter, system,
    wfp::{Filters, Match, Rule},
};
use std::{
    io,
    net::IpAddr,
    os::windows::process::CommandExt,
    path::PathBuf,
    process::{Command, Stdio},
};

#[derive(Debug)]
pub(crate) struct Dns {
    index: u32,
    interface: String,
    /// `None` once reverted.
    filters: Option<Filters>,
}

fn system_file(name: &str) -> io::Result<PathBuf> {
    Ok(system::system_dir()?.join(name))
}

/// Lets the DNS client, a part of `svchost.exe`, ask only through `luid`.
fn rules(luid: u64, client: PathBuf) -> Vec<Rule> {
    let mut rules = Vec::new();
    for v6 in [false, true] {
        for of in [Match::Interface(luid), Match::Loopback] {
            rules.push(Rule {
                allow: true,
                v6,
                of: vec![of],
            });
        }
        rules.push(Rule {
            allow: false,
            v6,
            of: vec![Match::Program(client.clone()), Match::RemotePort(53)],
        });
    }
    rules
}

impl Dns {
    fn protect(iface: &Iface) -> Result<Self, Error> {
        let luid = adapter::luid(iface.index).map_err(Error::at("find the TUN interface"))?;
        let mut filters =
            Filters::new("Rivulet system DNS").map_err(Error::at("open the firewall engine"))?;
        system_file("svchost.exe")
            .and_then(|client| filters.set(&rules(luid, client)))
            .map_err(Error::at("keep the DNS client on the TUN interface"))?;
        Ok(Self {
            index: iface.index,
            interface: iface.name.clone(),
            filters: Some(filters),
        })
    }
    pub(crate) fn set(iface: &Iface, servers: &[IpAddr], _: &Journal) -> Result<Self, Error> {
        let mut dns = Self::protect(iface)?;
        dns.update(servers)?;
        Ok(dns)
    }
    pub(crate) fn update(&mut self, servers: &[IpAddr]) -> Result<(), Error> {
        adapter::set_dns_servers(self.index, servers)
            .map_err(Error::at("set the TUN interface's DNS servers"))?;
        flush_cache();
        Ok(())
    }
    pub(crate) fn mechanism(&self) -> DnsMechanism {
        DnsMechanism::Interface
    }
    pub(crate) fn revert(&mut self) -> Result<(), Error> {
        if self.filters.take().is_none() {
            return Ok(());
        }
        let cleared = adapter::set_dns_servers(self.index, &[]);
        flush_cache();
        match cleared {
            // Gone with the interface.
            Err(_) if crate::interface_index(&self.interface) != Some(self.index) => Ok(()),
            result => result.map_err(Error::at("clear the TUN interface's DNS servers")),
        }
    }
    pub(crate) fn adopt(
        iface: &Iface,
        _: &[IpAddr],
        _: &Journal,
        ticket: &DnsHeld,
    ) -> Result<Self, Error> {
        if !matches!(ticket,DnsHeld::Resolved{interface} if *interface==iface.name) {
            return Err(Error::InvalidConfig("the DNS interface changed".into()));
        }
        Self::protect(iface)
    }
    pub(crate) fn ticket(&self) -> DnsHeld {
        DnsHeld::Resolved {
            interface: self.interface.clone(),
        }
    }
    pub(crate) fn disarm(mut self) -> Option<DnsHold> {
        self.filters.take().map(DnsHold)
    }
}
impl Drop for Dns {
    fn drop(&mut self) {
        let _ = self.revert();
    }
}

/// The filters, which cannot be passed on.
#[derive(Debug)]
#[allow(dead_code, reason = "held for its drop")]
pub(crate) struct DnsHold(Filters);

fn flush_cache() {
    /// `CREATE_NO_WINDOW`
    const NO_WINDOW: u32 = 0x0800_0000;
    let Ok(program) = system_file("ipconfig.exe") else {
        return;
    };
    let _: io::Result<_> = Command::new(program)
        .arg("/flushdns")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(NO_WINDOW)
        .status();
}
