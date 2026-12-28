//! The rules of `block_when_down` on macOS: reject routes on a `utun`
//! interface of their own, and a pf rule for name servers whose
//! destinations are that interface's prefixes. Without the interface the
//! kernel drops the routes, and the rule matches nothing.
//!
//! **Lifetime.** The interface lasts as long as its control socket, and
//! nothing in launchd keeps descriptors. It does keep the queue of a job's
//! Mach service (`MachServices` in the job): the receive right goes back to
//! it when the process that checked in dies, with the messages in it, and
//! is destroyed when the job is removed. So the socket waits there, in a
//! message nobody reads (`fileport_makeport`), and `launchctl bootout` ends
//! the interface even when no process of the job is left.
use super::{
    configure, connect, control_socket,
    route::{RouteSocket, reject_routes},
    strict::{check_main, enable_pf, has_reference, pf},
};
use crate::{BlockRules, Error, Iface, TunConfig, interface_index, journal::PfReference};
use ipnet::IpNet;
use libc::{c_char, c_int, kern_return_t, mach_msg_type_number_t, mach_port_t};
use std::{
    ffi::CString,
    io,
    mem::size_of,
    os::fd::{AsRawFd as _, OwnedFd},
    sync::{Mutex, PoisonError},
    thread,
    time::{Duration, Instant},
};

/// Far from the numbers the system hands out.
const NAME: &str = "utun5256";
/// Two halves of each family, for the pf rule. No route leads to them: the
/// IPv4 ones are point-to-point, and the IPv6 ones are deleted.
const PREFIXES: [&str; 4] = [
    "127.82.86.1/1",
    "192.0.2.82/1",
    "100::5256:1/1",
    "fd52:5675::1/1",
];
const ANCHOR: &str = "com.apple/dev.rivulet.block";
/// Starts the label of every rule; the reference that keeps pf enabled
/// follows, so whoever clears the rules can let go of it.
const LABEL: &str = "rivulet_block";

/// Has whoever holds the receive right empty the queue.
type Release = Box<dyn Fn() -> io::Result<()> + Send + Sync>;

/// A handle on the rules that refuse traffic while Rivulet does not run.
///
/// The rules last until [`Block::clear`] or until launchd no longer keeps the
/// interface they belong to for a job. They go when the service stops, and
/// nothing else has to run for that.
pub struct Block {
    service: CString,
    hold: Hold,
    /// The pf rules last put in place.
    rules: Mutex<Vec<String>>,
}

enum Hold {
    Receive(mach_port_t),
    Elsewhere(Release),
}

impl std::fmt::Debug for Block {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Block").field(&self.service).finish()
    }
}

impl Block {
    /// The handle of the launchd job that `service` (in its `MachServices`)
    /// belongs to.
    pub fn check_in(service: &str) -> io::Result<Self> {
        let service = CString::new(service)?;
        let mut port = 0;
        // SAFETY: a NUL-terminated name, and room for the port's name.
        kernel(unsafe { bootstrap_check_in(bootstrap_port, service.as_ptr(), &mut port) })?;
        let block = Self {
            service,
            hold: Hold::Receive(port),
            rules: Mutex::default(),
        };
        if interface().is_none() {
            // Left by a job that was removed while no process of it ran.
            clear_pf()?;
        }
        Ok(block)
    }

    /// A handle for another process than the job's own. It has `release`
    /// make the job lift the rules.
    pub fn attach(
        service: &str,
        release: impl Fn() -> io::Result<()> + Send + Sync + 'static,
    ) -> io::Result<Self> {
        Ok(Self {
            service: CString::new(service)?,
            hold: Hold::Elsewhere(Box::new(release)),
            rules: Mutex::default(),
        })
    }

    /// Puts `rules` in place, or changes those there to them. Call it again
    /// when the routes change. Needs root.
    pub fn set(&self, rules: &BlockRules) -> Result<(), Error> {
        let iface = match interface() {
            Some(iface) => iface,
            None => self.create()?,
        };
        let sets = [false, true].map(|v6| {
            let nets = rules.captured.nets().iter().copied();
            // One address cannot be refused beside the route of the TUN
            // interface to it: they would be the same route.
            nets.filter(|net| net.addr().is_ipv6() == v6 && net.prefix_len() < net.max_prefix_len())
                .collect::<Vec<_>>()
        });
        for (wanted, v6) in sets.iter().zip([false, true]) {
            set_routes(&iface, wanted, v6, rules)?;
        }
        let mut text = Vec::new();
        for tun in rules.tuns.iter().filter(|t| interface_index(t).is_some()) {
            text.push(format!(
                "pass out quick on {tun} proto {{ tcp udp }} from any to any port 53 no state"
            ));
        }
        for (family, loopback) in [("inet", "127.0.0.0/8"), ("inet6", "::1")] {
            text.push(format!(
                "block return out quick {family} proto {{ tcp udp }} from ! {loopback} to ({NAME}:network) port 53 user != 0"
            ));
        }
        self.set_pf(text).map_err(Error::at("install the pf rules"))
    }

    /// Puts `rules`, each without its label, in the anchor.
    fn set_pf(&self, rules: Vec<String>) -> io::Result<()> {
        let mut last = self.rules.lock().unwrap_or_else(PoisonError::into_inner);
        let there = pf_reference()?;
        let held = match there {
            Some(reference) if has_reference(reference)? => Some(reference),
            _ => None,
        };
        if held.is_some() && *last == rules {
            return Ok(());
        }
        check_main()?;
        let reference = match held {
            Some(reference) => reference,
            None => enable_pf()?,
        };
        let PfReference::Held { token, pid } = reference else {
            return Err(io::ErrorKind::InvalidData.into());
        };
        let text: String = rules
            .iter()
            .map(|rule| format!("{rule} label \"{LABEL}:{pid}:{token}\"\n"))
            .collect();
        if let Err(e) = pf(&["-a", ANCHOR, "-R", "-f", "-"], Some(text.as_bytes())) {
            if held.is_none() {
                let _ = pf(&["-X", &token.to_string()], None);
            }
            return Err(e);
        }
        *last = rules;
        Ok(())
    }

    /// Makes the interface and leaves its socket with launchd.
    fn create(&self) -> Result<Iface, Error> {
        let fd = control_socket()?;
        connect(&fd, Some(NAME))?;
        let config = TunConfig {
            addresses: PREFIXES
                .iter()
                .map(|p| p.parse().expect("valid prefix"))
                .collect(),
            mtu: 1500,
            ..TunConfig::default()
        };
        configure(NAME, &config)?;
        let sent = self.deposit(&fd).or_else(|_| {
            // Anyone may fill the queue; what is in it is of no use then.
            if let Hold::Elsewhere(release) = &self.hold {
                release()?;
            }
            self.deposit(&fd)
        });
        sent.map_err(Error::at("leave the interface with launchd"))?;
        interface().ok_or_else(|| Error::sys("find the interface", io::ErrorKind::NotFound))
    }

    fn deposit(&self, fd: &OwnedFd) -> io::Result<()> {
        let mut to = 0;
        // SAFETY: a NUL-terminated name, and room for the port's name.
        kernel(unsafe { bootstrap_look_up(bootstrap_port, self.service.as_ptr(), &mut to) })?;
        let to = Port(to);
        let mut file = 0;
        // SAFETY: a valid descriptor, and room for the port's name.
        if unsafe { fileport_makeport(fd.as_raw_fd(), &mut file) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let file = Port(file);
        let mut message = Message {
            header: Header {
                bits: MACH_MSGH_BITS_COMPLEX | COPY_SEND,
                size: size_of::<Message>() as u32,
                remote: to.0,
                local: 0,
                voucher: 0,
                id: 0,
            },
            descriptors: 1,
            port: Descriptor {
                name: file.0,
                pad1: 0,
                // `msgh_descriptor_t`: disposition above a zero type.
                kind: COPY_SEND << 16,
            },
        };
        // SAFETY: a message laid out as its header says, only sent.
        kernel(unsafe {
            mach_msg(
                &mut message.header,
                MACH_SEND_MSG | MACH_SEND_TIMEOUT,
                size_of::<Message>() as u32,
                0,
                0,
                1000,
                0,
            )
        })
    }

    /// Lifts the rules, if there are any. The network is back even if the
    /// job does not answer.
    pub fn clear(&self) -> io::Result<()> {
        // The network is back with these two, whatever becomes of the rest.
        let routes = clear_routes();
        let pf = clear_pf();
        if interface().is_some() {
            match &self.hold {
                Hold::Receive(port) => drain(*port),
                Hold::Elsewhere(release) => release()?,
            }
            let deadline = Instant::now() + Duration::from_secs(1);
            while interface().is_some() {
                if Instant::now() > deadline {
                    return Err(io::Error::other(format!("{NAME} is still there")));
                }
                thread::sleep(Duration::from_millis(10));
            }
        }
        routes.and(pf)
    }

    /// Whether the rules, or what is left of them, are in place.
    pub fn present(&self) -> io::Result<bool> {
        Ok(interface().is_some() || pf_reference()?.is_some())
    }

    /// The interface the rules belong to, while they are in place.
    pub fn interface(&self) -> Option<u32> {
        own_interface()
    }
}

/// The interface the rules belong to, while there is one.
pub(crate) fn own_interface() -> Option<u32> {
    interface().map(|iface| iface.index)
}

fn interface() -> Option<Iface> {
    Some(Iface {
        index: interface_index(NAME)?,
        name: NAME.into(),
    })
}

fn set_routes(iface: &Iface, wanted: &[IpNet], v6: bool, rules: &BlockRules) -> Result<(), Error> {
    let mut socket = RouteSocket::open().map_err(Error::at("open a routing socket"))?;
    if v6 {
        for prefix in &PREFIXES[2..] {
            let net: IpNet = prefix.parse().expect("valid prefix");
            socket
                .delete_plain(iface, net.trunc())
                .map_err(Error::at("delete a prefix route"))?;
        }
    }
    let there = reject_routes(iface.index, v6).map_err(Error::at("read the reject routes"))?;
    let (there, wanted) = (sorted(&there), sorted(wanted));
    let tuns: Vec<u32> = rules
        .tuns
        .iter()
        .filter_map(|t| interface_index(t))
        .collect();
    let loopback = interface_index("lo0");
    for net in wanted.difference(&there) {
        if let Some(index) = socket
            .add_reject(iface, *net)
            .map_err(Error::at("add a reject route"))?
            // Until the TUN interface has more specific ones, or refused
            // already (`strict_route`).
            && !tuns.contains(&index)
            && Some(index) != loopback
        {
            return Err(Error::Conflict(format!("a route to {net} already exists")));
        }
    }
    for net in there.difference(&wanted) {
        socket
            .delete(iface, *net)
            .map_err(Error::at("delete a reject route"))?;
    }
    Ok(())
}

fn sorted(nets: &[IpNet]) -> std::collections::BTreeSet<IpNet> {
    nets.iter().copied().collect()
}

fn clear_routes() -> io::Result<()> {
    let Some(iface) = interface() else {
        return Ok(());
    };
    let mut socket = RouteSocket::open()?;
    for v6 in [false, true] {
        for net in reject_routes(iface.index, v6)? {
            socket.delete(&iface, net)?;
        }
    }
    Ok(())
}

/// The reference the rules in the anchor name; none without rules.
fn pf_reference() -> io::Result<Option<PfReference>> {
    let rules = pf(&["-a", ANCHOR, "-sr"], None)?.stdout;
    let Some((_, label)) = rules.split_once(LABEL) else {
        return Ok(None);
    };
    let mut fields = label.trim_start_matches(':').split([':', '"']);
    let pid = fields.next().and_then(|pid| pid.parse().ok());
    let token = fields.next().and_then(|token| token.parse().ok());
    Ok(Some(match (pid, token) {
        (Some(pid), Some(token)) => PfReference::Held { token, pid },
        _ => PfReference::None,
    }))
}

fn clear_pf() -> io::Result<()> {
    let Some(reference) = pf_reference()? else {
        return Ok(());
    };
    pf(&["-a", ANCHOR, "-F", "rules"], None)?;
    if let PfReference::Held { token, .. } = reference
        && has_reference(reference)?
    {
        pf(&["-X", &token.to_string()], None)?;
    }
    Ok(())
}

/// Drops every message in the queue, and the descriptors in them.
fn drain(port: mach_port_t) {
    #[repr(C)]
    struct Buffer {
        header: Header,
        rest: [u32; 256],
    }
    loop {
        let mut buffer = Buffer {
            header: Header::default(),
            rest: [0; 256],
        };
        let size = size_of::<Buffer>() as u32;
        // SAFETY: room for `size` bytes; `port` is this process's receive right.
        let received = unsafe {
            mach_msg(
                &mut buffer.header,
                MACH_RCV_MSG | MACH_RCV_TIMEOUT,
                0,
                size,
                port,
                0,
                0,
            )
        };
        match received {
            // SAFETY: a message just received, destroyed once.
            0 => unsafe { mach_msg_destroy(&mut buffer.header) },
            // Gone from the queue as well.
            MACH_RCV_TOO_LARGE => {}
            _ => return,
        }
    }
}

/// A send right, let go of when dropped.
struct Port(mach_port_t);

impl Drop for Port {
    fn drop(&mut self) {
        // SAFETY: a right this process owns once.
        #[allow(deprecated)]
        unsafe {
            mach_port_deallocate(libc::mach_task_self(), self.0);
        }
    }
}

fn kernel(result: kern_return_t) -> io::Result<()> {
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::other(format!("Mach error {result:#x}")))
    }
}

const MACH_MSGH_BITS_COMPLEX: u32 = 0x8000_0000;
/// `MACH_MSG_TYPE_COPY_SEND`.
const COPY_SEND: u32 = 19;
const MACH_SEND_MSG: c_int = 1;
const MACH_RCV_MSG: c_int = 2;
const MACH_SEND_TIMEOUT: c_int = 0x10;
const MACH_RCV_TIMEOUT: c_int = 0x100;
const MACH_RCV_TOO_LARGE: kern_return_t = 0x1000_4004;

/// `mach_msg_header_t`.
#[repr(C)]
#[derive(Default)]
struct Header {
    bits: u32,
    size: mach_msg_type_number_t,
    remote: mach_port_t,
    local: mach_port_t,
    voucher: mach_port_t,
    id: c_int,
}

/// `mach_msg_port_descriptor_t`.
#[repr(C)]
struct Descriptor {
    name: mach_port_t,
    pad1: u32,
    kind: u32,
}

#[repr(C)]
struct Message {
    header: Header,
    descriptors: u32,
    port: Descriptor,
}

unsafe extern "C" {
    static bootstrap_port: mach_port_t;
    fn bootstrap_check_in(
        bootstrap: mach_port_t,
        name: *const c_char,
        port: *mut mach_port_t,
    ) -> kern_return_t;
    fn bootstrap_look_up(
        bootstrap: mach_port_t,
        name: *const c_char,
        port: *mut mach_port_t,
    ) -> kern_return_t;
    fn fileport_makeport(fd: c_int, port: *mut mach_port_t) -> c_int;
    fn mach_msg(
        message: *mut Header,
        option: c_int,
        send_size: u32,
        receive_size: u32,
        receive_from: mach_port_t,
        timeout_ms: u32,
        notify: mach_port_t,
    ) -> kern_return_t;
    fn mach_msg_destroy(message: *mut Header);
    fn mach_port_deallocate(task: mach_port_t, name: mach_port_t) -> kern_return_t;
}
