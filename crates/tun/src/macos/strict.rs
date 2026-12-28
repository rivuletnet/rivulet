//! Journaled reject routes and the pf anchor used by strict routing.
use super::route::RouteSocket;
use crate::{
    Error, Iface, StrictRouteConfig, StrictTicket, interface_index,
    journal::{Change, EntryId, Journal, MacStrictState, PfReference},
};
use ipnet::IpNet;
use rustix::fs::{FlockOperation, flock};
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::{
        fd::OwnedFd,
        unix::fs::{MetadataExt, OpenOptionsExt},
    },
    process::{Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const ANCHOR: &str = "com.apple/dev.rivulet.strict-route";
const LOCK: &str = "/var/run/rivulet-strict-route.lock";
const TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug)]
pub(crate) struct Strict {
    lock: File,
    journal: Journal,
    id: EntryId,
    state: MacStrictState,
    interface: String,
    armed: bool,
}

impl Strict {
    pub(crate) fn install(
        iface: &Iface,
        config: &StrictRouteConfig,
        journal: &Journal,
    ) -> Result<Self, Error> {
        let lock = lock(None).map_err(Error::at("lock macOS strict_route"))?;
        check_main().map_err(Error::at("check the pf ruleset"))?;
        if owned_rules(None).map_err(Error::at("check the strict_route anchor"))? {
            return Err(Error::Conflict(
                "the strict_route pf anchor is already in use".into(),
            ));
        }
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let state = MacStrictState {
            routes: Vec::new(),
            label: format!("rivulet_{}_{:x}", std::process::id(), stamp.as_nanos()),
            reference: PfReference::None,
        };
        let id = journal.record(Change::MacStrict(state.clone()))?;
        let mut strict = Self {
            lock,
            journal: journal.clone(),
            id,
            state,
            interface: iface.name.clone(),
            armed: true,
        };
        strict.add_routes(&wanted(config))?;
        set_rules(iface, &strict.state.label)
            .map_err(Error::at("install the strict_route anchor"))?;
        strict.state.reference = PfReference::Pending;
        strict.save()?;
        strict.state.reference = enable_pf().map_err(Error::at("enable pf with a reference"))?;
        strict.save()?;
        Ok(strict)
    }

    pub(crate) fn update(
        &mut self,
        iface: &Iface,
        config: &StrictRouteConfig,
    ) -> Result<(), Error> {
        self.check_active()?;
        let routes = wanted(config);
        self.add_routes(&routes)?;
        if self.interface != iface.name {
            set_rules(iface, &self.state.label)
                .map_err(Error::at("update the strict_route anchor"))?;
            self.interface.clone_from(&iface.name);
        }
        let mut socket = RouteSocket::open().map_err(Error::at("open a routing socket"))?;
        let loopback = loopback().map_err(Error::at("find the loopback interface"))?;
        for stale in self.state.routes.clone() {
            if !routes.contains(&stale) {
                socket
                    .delete_reject(&loopback, stale)
                    .map_err(Error::at("delete a reject route"))?;
                self.state.routes.retain(|route| *route != stale);
                self.save()?;
            }
        }
        Ok(())
    }

    fn add_routes(&mut self, wanted: &[IpNet]) -> Result<(), Error> {
        let mut socket = RouteSocket::open().map_err(Error::at("open a routing socket"))?;
        for &net in wanted {
            if self.state.routes.contains(&net) {
                continue;
            }
            if socket
                .has_unscoped_route(net)
                .map_err(Error::at("check the reject route"))?
            {
                return Err(Error::Conflict(format!("a route to {net} already exists")));
            }
            self.state.routes.push(net);
            if let Err(err) = self.save() {
                self.state.routes.pop();
                return Err(err);
            }
            add_reject(net).map_err(Error::at("add a reject route"))?;
        }
        Ok(())
    }

    fn check_active(&self) -> Result<(), Error> {
        check_main().map_err(Error::at("check the pf ruleset"))?;
        let label = Some(self.state.label.as_str());
        if !owned_rules(label).map_err(Error::at("check the strict_route anchor"))?
            || !has_reference(self.state.reference).map_err(Error::at("check the pf reference"))?
        {
            return Err(Error::Conflict(
                "the strict_route pf anchor or reference disappeared".into(),
            ));
        }
        Ok(())
    }

    fn save(&self) -> Result<(), Error> {
        self.journal
            .replace(self.id, Change::MacStrict(self.state.clone()))
    }

    pub(crate) fn adopt(
        iface: &Iface,
        ticket: &StrictTicket,
        descriptor: Option<OwnedFd>,
        journal: &Journal,
    ) -> Result<Self, Error> {
        let Some((id, state)) = &ticket.macos else {
            return Err(Error::InvalidConfig(
                "the macOS strict_route state did not come with the handover".into(),
            ));
        };
        let descriptor = descriptor.ok_or_else(|| {
            Error::InvalidConfig(
                "the macOS strict_route lock did not come with the handover".into(),
            )
        })?;
        let mut strict = Self {
            lock: lock(Some(File::from(descriptor)))
                .map_err(Error::at("take over the strict_route lock"))?,
            journal: journal.clone(),
            id: *id,
            state: state.clone(),
            interface: iface.name.clone(),
            armed: false,
        };
        strict.check_active()?;
        strict.armed = true;
        Ok(strict)
    }

    pub(crate) fn ticket(&self) -> io::Result<(StrictTicket, Option<OwnedFd>)> {
        Ok((
            StrictTicket {
                macos: Some((self.id, self.state.clone())),
                ..StrictTicket::default()
            },
            Some(self.lock.try_clone()?.into()),
        ))
    }

    pub(crate) fn disarm(mut self) {
        self.armed = false;
    }

    pub(crate) fn remove(&mut self) -> Result<(), Error> {
        if self.armed {
            restore(&self.state).map_err(Error::at("restore macOS strict_route"))?;
            self.journal.forget(self.id)?;
            self.armed = false;
        }
        Ok(())
    }
}

impl Drop for Strict {
    fn drop(&mut self) {
        let _ = self.remove();
    }
}

pub(super) fn revert(state: &MacStrictState) -> io::Result<()> {
    let _lock = lock(None)?;
    restore(state)
}

fn restore(state: &MacStrictState) -> io::Result<()> {
    let pf_result = clear_pf(state);
    let routes = (|| {
        if !state.routes.is_empty() {
            let loopback = loopback()?;
            let mut socket = RouteSocket::open()?;
            for &route in &state.routes {
                socket.delete_reject(&loopback, route)?;
            }
        }
        Ok(())
    })();
    pf_result.and(routes)
}

fn lock(inherited: Option<File>) -> io::Result<File> {
    let path = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(LOCK)?;
    let file = match inherited {
        Some(file) => {
            let expected = path.metadata()?;
            let given = file.metadata()?;
            if (expected.dev(), expected.ino()) != (given.dev(), given.ino()) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "unexpected strict_route lock descriptor",
                ));
            }
            file
        }
        None => path,
    };
    flock(&file, FlockOperation::NonBlockingLockExclusive)?;
    Ok(file)
}

fn wanted(config: &StrictRouteConfig) -> Vec<IpNet> {
    [
        (config.families.ipv4, ["0.0.0.0/1", "128.0.0.0/1"]),
        (config.families.ipv6, ["::/1", "8000::/1"]),
    ]
    .into_iter()
    .filter(|(routed, _)| !routed)
    .flat_map(|(_, nets)| nets.map(|prefix| prefix.parse().expect("valid split default")))
    .collect()
}

fn loopback() -> io::Result<Iface> {
    let name = "lo0";
    let index = interface_index(name)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "lo0 is missing"))?;
    Ok(Iface {
        name: name.into(),
        index,
    })
}

fn add_reject(net: IpNet) -> io::Result<()> {
    // The unscoped link-layer gateway keeps RTF_GATEWAY without using an
    // existing IP route as the next hop. -ifp selects the loopback
    // interface separately, so sockets scoped to the uplink can bypass it.
    let family = if net.addr().is_ipv4() {
        "-inet"
    } else {
        "-inet6"
    };
    let prefix = net.to_string();
    command(
        "/sbin/route",
        &[
            "-n", "add", family, "-net", &prefix, "-link", "lo0", "-ifp", "lo0", "-reject",
            "-proto1",
        ],
        None,
    )?;
    Ok(())
}

pub(super) fn check_main() -> io::Result<()> {
    if !pf(&["-sr"], None)?
        .stdout
        .lines()
        .any(|line| line.trim() == r#"anchor "com.apple/*" all"#)
    {
        return Err(io::Error::other(
            r#"this needs an active anchor "com.apple/*" all in the main pf ruleset"#,
        ));
    }
    Ok(())
}

fn owned_rules(label: Option<&str>) -> io::Result<bool> {
    let rules = pf(&["-a", ANCHOR, "-sr"], None)?.stdout;
    let tables = pf(&["-a", ANCHOR, "-s", "Tables"], None)?.stdout;
    if !tables.trim().is_empty() {
        return Err(io::Error::other(
            "the strict_route pf anchor contains unexpected tables",
        ));
    }
    let present = !rules.trim().is_empty();
    if let Some(label) = label
        && rules
            .lines()
            .any(|line| !line.contains(&format!("label \"{label}\"")))
    {
        return Err(io::Error::other(
            "the strict_route pf anchor contains rules owned by another instance",
        ));
    }
    Ok(present)
}

fn set_rules(iface: &Iface, label: &str) -> io::Result<()> {
    if !iface.name.bytes().all(|byte| byte.is_ascii_alphanumeric()) || iface.name.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid pf interface name",
        ));
    }
    let rules = format!(
        "block return out quick on ! {} proto {{ tcp udp }} from any to any port 53 user != 0 label \"{label}\"\n",
        iface.name
    );
    pf(
        &["-a", ANCHOR, "-n", "-R", "-f", "-"],
        Some(rules.as_bytes()),
    )?;
    pf(&["-a", ANCHOR, "-R", "-f", "-"], Some(rules.as_bytes()))?;
    Ok(())
}

pub(super) fn enable_pf() -> io::Result<PfReference> {
    let output = pf(&["-E"], None)?;
    let token = output
        .stdout
        .lines()
        .chain(output.stderr.lines())
        .find_map(|line| {
            let (field, value) = line.split_once(':')?;
            (field.trim() == "Token")
                .then(|| value.trim().parse::<u64>().ok())
                .flatten()
        })
        .ok_or_else(|| io::Error::other("pfctl did not return the enable reference token"))?;
    Ok(PfReference::Held {
        token,
        pid: output.pid,
    })
}

pub(super) fn has_reference(reference: PfReference) -> io::Result<bool> {
    let PfReference::Held { token, pid } = reference else {
        return Ok(false);
    };
    let refs = pf(&["-s", "References"], None)?;
    Ok(refs.stdout.lines().chain(refs.stderr.lines()).any(|line| {
        let mut columns = line.split_whitespace();
        columns.next().and_then(|value| value.parse().ok()) == Some(pid)
            && columns.next() == Some("pfctl")
            && columns.next().and_then(|value| value.parse().ok()) == Some(token)
    }))
}

fn clear_pf(state: &MacStrictState) -> io::Result<()> {
    if owned_rules(Some(&state.label))? {
        pf(&["-a", ANCHOR, "-F", "rules"], None)?;
    }
    if let PfReference::Held { token, .. } = state.reference
        && has_reference(state.reference)?
    {
        pf(&["-X", &token.to_string()], None)?;
    }
    Ok(())
}

pub(super) struct CommandOutput {
    pid: u32,
    pub(super) stdout: String,
    stderr: String,
}

pub(super) fn pf(args: &[&str], input: Option<&[u8]>) -> io::Result<CommandOutput> {
    command("/sbin/pfctl", args, input)
}

fn command(program: &str, args: &[&str], input: Option<&[u8]>) -> io::Result<CommandOutput> {
    let mut child = Command::new(program)
        .args(args)
        .env("LC_ALL", "C")
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let pid = child.id();
    let deadline = Instant::now() + TIMEOUT;
    let mut stdout = child.stdout.take().expect("piped stdout");
    let mut stderr = child.stderr.take().expect("piped stderr");
    thread::scope(|scope| {
        let stdout = scope.spawn(move || read_output(&mut stdout));
        let stderr = scope.spawn(move || read_output(&mut stderr));
        let status = (|| {
            if let Some(input) = input {
                child.stdin.take().expect("piped stdin").write_all(input)?;
            }
            wait(&mut child, deadline)
        })();
        if status.is_err() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let stdout = stdout.join().expect("read command stdout")?;
        let stderr = stderr.join().expect("read command stderr")?;
        let status =
            status.map_err(|error| io::Error::new(error.kind(), format!("{program}: {error}")))?;
        if status.success() {
            Ok(CommandOutput {
                pid,
                stdout,
                stderr,
            })
        } else {
            Err(io::Error::other(format!(
                "{program} {args:?} exited with {status}: {} {}",
                stdout.trim(),
                stderr.trim()
            )))
        }
    })
}

fn read_output(stream: &mut impl Read) -> io::Result<String> {
    let mut text = String::new();
    stream.read_to_string(&mut text)?;
    Ok(text)
}

fn wait(child: &mut std::process::Child, deadline: Instant) -> io::Result<ExitStatus> {
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "command timed out"));
        }
        thread::sleep(Duration::from_millis(10));
    }
}
