//! Who started a flow and where it goes: the two axes flows are grouped by.
use rivulet_control::types::{FlowOrigin, FlowOriginKind, FlowTarget, FlowTargetKind, KernelRoute};
use rivulet_core::component::TailnetNode;
use rivulet_route::ProcessIdentity;
use std::net::{IpAddr, SocketAddr};

/// The key of `local` origins.
pub(crate) const LOCAL: &str = "local";
/// The key of `system` origins whose process the platform did not name.
pub(crate) const UNKNOWN_PROCESS: &str = "unknown";
/// The key of `lan` targets.
pub(crate) const LAN: &str = "lan";

/// Where an application flow came from, decided at admission.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Locality {
    /// A local process (a TUN flow, or a proxy client on a loopback
    /// address) on a platform that looks processes up.
    Process,
    /// A local flow on a platform that names no process (iOS).
    Opaque,
    /// Another device: a proxy client or an endpoint's peer on another
    /// address.
    Device,
}

impl Locality {
    /// The locality of a flow from `source`: local when it came from a
    /// loopback address, or through a TUN inbound from an address of this
    /// machine (`is_local`); a TUN flow from another address was forwarded
    /// for another device, as by a Linux gateway.
    pub fn of(
        tun: bool,
        source: IpAddr,
        identifies: bool,
        is_local: impl FnOnce(IpAddr) -> bool,
    ) -> Self {
        let source = source.to_canonical();
        if !source.is_loopback() && !(tun && is_local(source)) {
            Self::Device
        } else if identifies {
            Self::Process
        } else {
            Self::Opaque
        }
    }
}

/// Whether `ip` is an address of one of this machine's interfaces, by a
/// list read at most every [`LOCAL_EVERY`]; an address missing from it
/// rereads a list older than [`LOCAL_MISS_EVERY`], so an address just
/// added (a TUN reconfigured by a reload) is soon seen, while a gateway's
/// stream of other devices reads it at most that often.
pub(crate) fn is_local_address(ip: IpAddr) -> bool {
    use std::sync::Mutex;
    let ip = ip.to_canonical();
    static LIST: Mutex<Option<(std::time::Instant, Vec<IpAddr>)>> = Mutex::new(None);
    let mut list = LIST
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let now = std::time::Instant::now();
    let stale = |list: &Option<(std::time::Instant, Vec<IpAddr>)>, after| {
        list.as_ref()
            .is_none_or(|(read, _)| now.duration_since(*read) >= after)
    };
    let found = |list: &Option<(std::time::Instant, Vec<IpAddr>)>| {
        list.as_ref()
            .is_some_and(|(_, addresses)| addresses.contains(&ip))
    };
    if stale(&list, LOCAL_EVERY) || (!found(&list) && stale(&list, LOCAL_MISS_EVERY)) {
        *list = Some((now, rivulet_transport::local_addresses()));
    }
    found(&list)
}

/// How long the list of this machine's addresses is used.
const LOCAL_EVERY: std::time::Duration = std::time::Duration::from_secs(5);
/// How old the list may be before an address missing from it rereads it.
const LOCAL_MISS_EVERY: std::time::Duration = std::time::Duration::from_secs(1);

/// The purpose of a kernel request, from its own fact key and whether it
/// is a latency test or diagnosis. The purpose follows the configuration
/// section the request belongs to; a request of a section not listed here
/// is `other`, so a new kind of request needs no change here to be
/// counted.
pub(crate) fn kernel_purpose(route: &KernelRoute, probe: bool) -> &'static str {
    if probe {
        return "diagnostics";
    }
    let section = route.key.split('.').next().unwrap_or_default();
    match section {
        "endpoints" => "endpoints",
        "service_icon" => "icons",
        "subscriptions" | "managed" => "subscriptions",
        "rule_sets" => "rule_sets",
        "dns" => "dns",
        "nodes" => "nodes",
        _ => "other",
    }
}

/// Who started a flow, in this order: the kernel itself, an app the
/// platform identified, a local process without an app identity, another
/// device, and the device itself on a platform that names no process.
pub(crate) fn origin(
    kernel: Option<&KernelRoute>,
    probe: bool,
    identity: Option<&ProcessIdentity>,
    source: &SocketAddr,
    locality: Locality,
) -> FlowOrigin {
    let mut name = None;
    let (kind, key) = if let Some(route) = kernel {
        (FlowOriginKind::Rivulet, kernel_purpose(route, probe).into())
    } else if let Some((p, app)) = identity.and_then(|p| Some((p, p.app()?))) {
        // An Android package is always an app; its system UIDs have none.
        if p.package.is_none()
            && system_process(
                p.serves.as_deref().or(p.path.as_deref()),
                p.uid,
                SYSTEM_UID_BELOW,
            )
        {
            (
                FlowOriginKind::System,
                p.display_name().unwrap_or(app).to_owned(),
            )
        } else {
            // The bundle's own name, for an app known by its bundle.
            if p.package.is_none() && p.bundle.is_some() {
                name = p.bundle_name.clone();
            }
            (FlowOriginKind::App, app.to_owned())
        }
    } else {
        match locality {
            Locality::Device => (
                FlowOriginKind::Device,
                source.ip().to_canonical().to_string(),
            ),
            Locality::Process => (FlowOriginKind::System, UNKNOWN_PROCESS.into()),
            Locality::Opaque => (FlowOriginKind::Local, LOCAL.into()),
        }
    };
    FlowOrigin { kind, key, name }
}

/// Where the operating system keeps its own programs. Programs the user
/// installs or runs from elsewhere (`/Applications`, `/usr/bin`,
/// `/usr/local`, a home directory) are apps.
const SYSTEM_LOCATIONS: [&str; 3] = ["/System/Library/", "/usr/libexec/", "/usr/sbin/"];

/// User IDs below this belong to the system: macOS gives people 501 and
/// up, Linux distributions 1000 and up.
const SYSTEM_UID_BELOW: u32 = if cfg!(target_vendor = "apple") {
    500
} else {
    1000
};

/// Whether a local process belongs to the operating system rather than to
/// an app: its executable is in one of [`SYSTEM_LOCATIONS`], or it runs as
/// a user below `uid_below` (root and the system's service users).
fn system_process(path: Option<&str>, uid: Option<u32>, uid_below: u32) -> bool {
    path.is_some_and(|path| SYSTEM_LOCATIONS.iter().any(|dir| path.starts_with(dir)))
        || uid.is_some_and(|uid| uid < uid_below)
}

/// Whether `ip` belongs to a local network: private, shared (CGNAT),
/// link-local, loopback, unique local and unspecified addresses.
pub(super) fn local_network(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || (a == 100 && (64..128).contains(&b))
        }
        IpAddr::V6(v6) => {
            let first = v6.segments()[0];
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (first & 0xfe00) == 0xfc00
                || (first & 0xffc0) == 0xfe80
        }
    }
}

/// The host of a `host:port` destination, without brackets.
fn host(destination: &str) -> &str {
    let host = destination
        .rsplit_once(':')
        .filter(|(_, port)| port.parse::<u16>().is_ok())
        .map_or(destination, |(host, _)| host);
    host.strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host)
}

/// Where a flow goes: its domain grouped by site, else a tailnet peer by
/// its stable identifier, else a local network address, else the address.
pub(crate) fn target(
    domain: Option<&str>,
    destination: &str,
    peer: Option<&TailnetNode>,
) -> FlowTarget {
    if let Some(name) = domain {
        return FlowTarget {
            kind: FlowTargetKind::Domain,
            key: rivulet_route::site_domain(name).unwrap_or(name).to_owned(),
            host: Some(name.to_owned()),
            name: None,
            site: crate::sites::elsewhere(name),
        };
    }
    let host = host(destination);
    let address = host.parse::<IpAddr>().ok().map(|ip| ip.to_canonical());
    let shown = address.map_or_else(|| host.to_owned(), |ip| ip.to_string());
    if let Some(peer) = peer {
        return FlowTarget {
            kind: FlowTargetKind::Peer,
            key: peer.id.clone(),
            host: Some(shown),
            name: Some(peer.name.clone()),
            site: None,
        };
    }
    match address {
        Some(ip) if local_network(ip) => FlowTarget {
            kind: FlowTargetKind::Lan,
            key: LAN.into(),
            host: Some(shown),
            name: None,
            site: None,
        },
        // A destination that is neither a name nor an address does not
        // happen; it is kept as it is.
        _ => FlowTarget {
            kind: FlowTargetKind::Address,
            key: shown.clone(),
            host: Some(shown),
            name: None,
            site: None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kernel(key: &str, class: &str) -> KernelRoute {
        KernelRoute {
            key: key.into(),
            class: class.into(),
            decision: None,
        }
    }

    fn source(s: &str) -> SocketAddr {
        s.parse().unwrap()
    }

    #[test]
    fn kernel_requests_get_their_purpose_from_their_key() {
        for (key, class, purpose) in [
            ("endpoints.ts.peer_route", "peer_udp", "endpoints"),
            ("endpoints.ts.control_route", "request", "endpoints"),
            ("service_icon.download_route", "request", "icons"),
            (
                "subscriptions.airport.download_route",
                "request",
                "subscriptions",
            ),
            ("managed.download_route", "request", "subscriptions"),
            ("rule_sets.ads.download_route", "request", "rule_sets"),
            ("dns.servers.remote.route", "request", "dns"),
            ("dns.servers.remote.node_route", "node", "dns"),
            ("dns.negative_confirmation", "request", "dns"),
            ("nodes.tokyo.transport_route", "node", "nodes"),
            // A request of a section added later.
            ("weather.forecast.download_route", "request", "other"),
            ("", "request", "other"),
        ] {
            let got = origin(
                Some(&kernel(key, class)),
                false,
                None,
                &source("0.0.0.0:0"),
                Locality::Process,
            );
            assert_eq!(got.kind, FlowOriginKind::Rivulet, "{key}");
            assert_eq!(got.key, purpose, "{key}");
        }
        let probe = origin(
            Some(&kernel("nodes.tokyo.transport_route", "node")),
            true,
            None,
            &source("0.0.0.0:0"),
            Locality::Process,
        );
        assert_eq!(probe.key, "diagnostics");
    }

    /// An app known by its bundle carries the name its bundle gives;
    /// Android packages and plain programs carry none.
    #[test]
    fn apps_carry_their_bundles_name() {
        let python = ProcessIdentity {
            name: Some("Python".into()),
            path: Some(
                "/Library/Developer/CommandLineTools/Library/Frameworks/Python3.framework/Versions/3.9/Resources/Python.app/Contents/MacOS/Python"
                    .into(),
            ),
            uid: Some(SYSTEM_UID_BELOW),
            bundle: Some("com.apple.python3".into()),
            bundle_name: Some("Python".into()),
            ..Default::default()
        };
        let at = source("127.0.0.1:5000");
        let found = origin(None, false, Some(&python), &at, Locality::Process);
        assert_eq!(
            found,
            FlowOrigin {
                kind: FlowOriginKind::App,
                key: "com.apple.python3".into(),
                name: Some("Python".into()),
            }
        );
        let package = ProcessIdentity {
            package: Some("org.example.app".into()),
            ..Default::default()
        };
        let found = origin(None, false, Some(&package), &at, Locality::Process);
        assert_eq!((found.key.as_str(), found.name), ("org.example.app", None));
    }

    #[test]
    fn the_systems_own_programs_are_not_apps() {
        let person = Some(SYSTEM_UID_BELOW);
        let process = |name: &str, path: &str, uid: Option<u32>| ProcessIdentity {
            name: Some(name.into()),
            path: Some(path.into()),
            uid,
            ..Default::default()
        };
        let mail = ProcessIdentity {
            bundle: Some("com.apple.mail".into()),
            ..process(
                "Mail",
                "/System/Applications/Mail.app/Contents/MacOS/Mail",
                person,
            )
        };
        // A service of the system is the app's that it works for.
        let webkit = |app: &str, path: &str| ProcessIdentity {
            bundle: Some(app.into()),
            serves: Some(path.into()),
            ..process(
                "com.apple.WebKit.Networking",
                "/System/Library/Frameworks/WebKit.framework/XPCServices/com.apple.WebKit.Networking.xpc/Contents/MacOS/com.apple.WebKit.Networking",
                person,
            )
        };
        let cases = [
            (
                webkit(
                    "com.apple.Safari",
                    "/System/Volumes/Preboot/Cryptexes/App/System/Applications/Safari.app/Contents/MacOS/Safari",
                ),
                FlowOriginKind::App,
                "com.apple.Safari",
            ),
            (
                webkit(
                    "com.apple.finder",
                    "/System/Library/CoreServices/Finder.app/Contents/MacOS/Finder",
                ),
                FlowOriginKind::System,
                "com.apple.WebKit.Networking",
            ),
            (
                process(
                    "claude.exe",
                    "/Users/me/.local/share/claude/versions/2.1.0/claude.exe",
                    person,
                ),
                FlowOriginKind::App,
                "claude.exe",
            ),
            (
                process("curl", "/usr/bin/curl", person),
                FlowOriginKind::App,
                "curl",
            ),
            (
                process(
                    "python3.14",
                    "/opt/homebrew/Cellar/python@3.14/3.14.2/bin/python3.14",
                    person,
                ),
                FlowOriginKind::App,
                "python3.14",
            ),
            (mail, FlowOriginKind::App, "com.apple.mail"),
            // A user's own session daemons, by where they are.
            (
                process("trustd", "/usr/libexec/trustd", person),
                FlowOriginKind::System,
                "trustd",
            ),
            (
                process(
                    "cloudd",
                    "/System/Library/PrivateFrameworks/CloudKitDaemon.framework/Support/cloudd",
                    person,
                ),
                FlowOriginKind::System,
                "cloudd",
            ),
            (
                process("netbiosd", "/usr/sbin/netbiosd", person),
                FlowOriginKind::System,
                "netbiosd",
            ),
            // Anything run as root or a service user.
            (
                process("curl", "/usr/bin/curl", Some(0)),
                FlowOriginKind::System,
                "curl",
            ),
            (
                process(
                    "cloudflared",
                    "/usr/local/bin/cloudflared",
                    Some(SYSTEM_UID_BELOW - 1),
                ),
                FlowOriginKind::System,
                "cloudflared",
            ),
            // Unknown user, ordinary place.
            (
                process("gh", "/opt/homebrew/bin/gh", None),
                FlowOriginKind::App,
                "gh",
            ),
        ];
        for (identity, kind, key) in cases {
            let o = origin(
                None,
                false,
                Some(&identity),
                &source("127.0.0.1:1"),
                Locality::Process,
            );
            assert_eq!((o.kind, o.key.as_str()), (kind, key), "{identity:?}");
        }
        // The user boundary of each platform.
        assert!(system_process(
            Some("/usr/lib/systemd/systemd-resolved"),
            Some(193),
            1000
        ));
        assert!(!system_process(
            Some("/usr/lib64/firefox/firefox"),
            Some(1000),
            1000
        ));
        assert!(system_process(None, Some(499), 500));
        assert!(!system_process(None, Some(501), 500));
        assert!(!system_process(None, None, 500));
        // An Android package is an app whatever its UID.
        let package = ProcessIdentity {
            package: Some("com.android.vending".into()),
            uid: Some(0),
            ..Default::default()
        };
        let o = origin(
            None,
            false,
            Some(&package),
            &source("10.0.0.2:1"),
            Locality::Process,
        );
        assert_eq!(
            (o.kind, o.key.as_str()),
            (FlowOriginKind::App, "com.android.vending")
        );
    }

    #[test]
    fn each_origin_kind() {
        let app = ProcessIdentity {
            name: Some("Google Chrome Helper".into()),
            bundle: Some("com.google.Chrome".into()),
            ..Default::default()
        };
        let package = ProcessIdentity {
            package: Some("com.example.app".into()),
            ..Default::default()
        };
        let tool = ProcessIdentity {
            name: Some("curl".into()),
            path: Some("/usr/bin/curl".into()),
            ..Default::default()
        };
        let local = source("172.19.0.1:40000");
        let case = |identity: Option<&ProcessIdentity>, source: &SocketAddr, locality| {
            let o = origin(None, false, identity, source, locality);
            (o.kind, o.key)
        };
        use FlowOriginKind::*;
        assert_eq!(
            case(Some(&app), &local, Locality::Process),
            (App, "com.google.Chrome".into())
        );
        assert_eq!(
            case(Some(&package), &local, Locality::Process),
            (App, "com.example.app".into())
        );
        assert_eq!(
            case(Some(&tool), &local, Locality::Process),
            (App, "curl".into())
        );
        assert_eq!(
            case(None, &local, Locality::Process),
            (System, UNKNOWN_PROCESS.into())
        );
        assert_eq!(
            case(
                None,
                &source("[::ffff:192.168.1.20]:5000"),
                Locality::Device
            ),
            (Device, "192.168.1.20".into())
        );
        assert_eq!(case(None, &local, Locality::Opaque), (Local, LOCAL.into()));
        // The kernel's own request wins over anything else known.
        let kernel = kernel("service_icon.download_route", "request");
        assert_eq!(
            origin(Some(&kernel), false, Some(&app), &local, Locality::Process).kind,
            Rivulet
        );
    }

    #[test]
    fn localities() {
        let lo: IpAddr = "127.0.0.1".parse().unwrap();
        let lan: IpAddr = "192.168.1.5".parse().unwrap();
        let mine = |ip: IpAddr| ip == "192.168.1.5".parse::<IpAddr>().unwrap();
        let other: IpAddr = "192.168.1.20".parse().unwrap();
        assert_eq!(Locality::of(false, lo, true, mine), Locality::Process);
        assert_eq!(Locality::of(false, lo, false, mine), Locality::Opaque);
        assert_eq!(Locality::of(true, lan, true, mine), Locality::Process);
        assert_eq!(Locality::of(true, lan, false, mine), Locality::Opaque);
        // A proxy client on another address is another device.
        assert_eq!(Locality::of(false, lan, true, mine), Locality::Device);
        // A Linux gateway forwards another device's packets into its TUN:
        // their source is none of this machine's addresses.
        assert_eq!(Locality::of(true, other, true, mine), Locality::Device);
        assert_eq!(
            origin(
                None,
                false,
                None,
                &SocketAddr::new(other, 1234),
                Locality::of(true, other, true, mine)
            ),
            FlowOrigin {
                kind: FlowOriginKind::Device,
                key: "192.168.1.20".into(),
                name: None,
            }
        );
        // The list of this machine's addresses has the loopback address.
        assert!(is_local_address(lo));
    }

    #[test]
    fn each_target_kind() {
        let t = target(
            Some("camo.githubusercontent.com"),
            "camo.githubusercontent.com:443",
            None,
        );
        assert_eq!(
            (t.kind, t.key.as_str(), t.host.as_deref()),
            (
                FlowTargetKind::Domain,
                "githubusercontent.com",
                Some("camo.githubusercontent.com")
            )
        );
        let t = target(Some("x.github.io"), "185.199.108.153:443", None);
        assert_eq!(
            (t.kind, t.key.as_str()),
            (FlowTargetKind::Domain, "github.io")
        );
        // A public suffix itself is its own group.
        let t = target(Some("co.uk"), "co.uk:443", None);
        assert_eq!((t.kind, t.key.as_str()), (FlowTargetKind::Domain, "co.uk"));
        let peer = TailnetNode {
            id: "nStable1".into(),
            name: "laptop.tail1234.ts.net".into(),
        };
        let t = target(None, "100.64.0.2:22", Some(&peer));
        assert_eq!(
            (t.kind, t.key.as_str(), t.name.as_deref(), t.host.as_deref()),
            (
                FlowTargetKind::Peer,
                "nStable1",
                Some("laptop.tail1234.ts.net"),
                Some("100.64.0.2")
            )
        );
        for lan in [
            "192.168.1.1:80",
            "[fe80::1]:53",
            "10.0.0.8:445",
            "127.0.0.1:8080",
        ] {
            let t = target(None, lan, None);
            assert_eq!(
                (t.kind, t.key.as_str()),
                (FlowTargetKind::Lan, LAN),
                "{lan}"
            );
        }
        let t = target(None, "[2001:db8::1]:443", None);
        assert_eq!(
            (t.kind, t.key.as_str(), t.host.as_deref()),
            (FlowTargetKind::Address, "2001:db8::1", Some("2001:db8::1"))
        );
        let t = target(None, "1.1.1.1:3478", None);
        assert_eq!(
            (t.kind, t.key.as_str()),
            (FlowTargetKind::Address, "1.1.1.1")
        );
    }
}
