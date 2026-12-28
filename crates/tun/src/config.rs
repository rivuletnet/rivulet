//! TUN device configuration and its validation.
use crate::error::Error;
use ipnet::IpNet;
use std::collections::HashSet;

/// Most queues a Linux multi-queue TUN device accepts (`MAX_TAP_QUEUES`).
pub(crate) const MAX_QUEUES: usize = 256;
/// Largest headroom a queue reserves in front of received packets.
pub(crate) const MAX_HEADROOM: usize = 64 * 1024;
/// Smallest MTU an IPv6 link may have (RFC 8200).
const IPV6_MIN_MTU: u16 = 1280;
/// Smallest MTU an IPv4 link may have (RFC 791).
const IPV4_MIN_MTU: u16 = 68;

/// How to create a TUN device.
///
/// Start from [`TunConfig::default`] and set the fields that matter.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct TunConfig {
    /// Interface name.
    ///
    /// On Linux, any valid interface name (at most 15 bytes); a `%d` in it is
    /// replaced by the kernel with the first free number. `None` lets the
    /// kernel pick `tunN`. On macOS, `utunN` asks for that unit; `None` takes
    /// the first free one. On Windows, the alias of the network adapter,
    /// "Rivulet" by default.
    pub name: Option<String>,
    /// Interface MTU in bytes. At least 68, and at least 1280 when an IPv6
    /// address is configured.
    pub mtu: u16,
    /// Addresses assigned to the interface, each with its prefix length.
    ///
    /// Each address also routes its subnet to the interface: on Linux the
    /// kernel installs the prefix route of any interface address; on macOS,
    /// where an IPv4 address on the point-to-point `utun` (set with itself as
    /// the destination) only gets a host route, the device adds the subnet
    /// route itself. Either way the route goes away with the interface.
    pub addresses: Vec<IpNet>,
    /// Linux only: open the device with `IFF_VNET_HDR` and negotiate checksum
    /// and segmentation offload. Ignored on macOS, whose `utun` has no
    /// offload; the result is visible in [`OffloadCaps`](rivulet_core::packet::OffloadCaps).
    pub vnet_hdr: bool,
    /// Number of queues. More than one needs Linux `IFF_MULTI_QUEUE`; macOS
    /// supports exactly one.
    pub queues: usize,
    /// Bytes reserved in front of every received packet, so a stack can
    /// prepend headers in place. At most 64 KiB.
    pub headroom: usize,
    /// Bytes the kernel may hold for packets written but not yet consumed,
    /// beyond which writes report the device full.
    ///
    /// On Linux this is `TUNSETSNDBUF`; `None` keeps the kernel default,
    /// which is effectively unlimited. On macOS it is `SO_SNDBUF` of the
    /// control socket; `None` keeps the crate's default.
    pub send_buffer: Option<usize>,
}

impl Default for TunConfig {
    fn default() -> Self {
        Self {
            name: None,
            mtu: 1500,
            addresses: Vec::new(),
            vnet_hdr: true,
            queues: 1,
            headroom: 64,
            send_buffer: None,
        }
    }
}

/// The platform rules a configuration is checked against.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Platform {
    Linux,
    MacOs,
    Windows,
    /// Android and iOS: only the platform opens a TUN interface, for an app
    /// ([`crate::Tun::from_fd`]); the name is the app's label for it.
    Embedded,
    Other,
}

impl Platform {
    pub(crate) const CURRENT: Self = if cfg!(target_os = "linux") {
        Self::Linux
    } else if cfg!(target_os = "macos") {
        Self::MacOs
    } else if cfg!(windows) {
        Self::Windows
    } else if cfg!(any(target_os = "android", target_os = "ios")) {
        Self::Embedded
    } else {
        Self::Other
    };
}

impl TunConfig {
    /// Checks the configuration against the rules of the current platform.
    pub fn validate(&self) -> Result<(), Error> {
        self.validate_for(Platform::CURRENT)
    }

    pub(crate) fn validate_for(&self, platform: Platform) -> Result<(), Error> {
        let invalid = |msg: String| Err(Error::InvalidConfig(msg));
        if platform == Platform::Other {
            return Err(Error::Unsupported("TUN"));
        }
        if let Some(name) = &self.name {
            match platform {
                Platform::Linux => validate_linux_name(name)?,
                Platform::MacOs => {
                    utun_unit(name)?;
                }
                Platform::Windows => validate_windows_name(name)?,
                Platform::Embedded | Platform::Other => {}
            }
        }
        if self.mtu < IPV4_MIN_MTU {
            return invalid(format!("MTU {} is below {IPV4_MIN_MTU}", self.mtu));
        }
        let mut seen = HashSet::new();
        for net in &self.addresses {
            let addr = net.addr();
            if addr.is_unspecified() || addr.is_multicast() {
                return invalid(format!("{net} is not a unicast address"));
            }
            if let ipnet::IpNet::V4(v4) = net
                && v4.addr().is_broadcast()
            {
                return invalid(format!("{net} is not a unicast address"));
            }
            if !seen.insert(addr) {
                return invalid(format!("address {addr} is configured twice"));
            }
            if net.addr().is_ipv6() && self.mtu < IPV6_MIN_MTU {
                return invalid(format!(
                    "MTU {} is below the IPv6 minimum {IPV6_MIN_MTU}",
                    self.mtu
                ));
            }
        }
        match (platform, self.queues) {
            (_, 0) => return invalid("at least one queue is required".into()),
            (Platform::Linux, n) if n > MAX_QUEUES => {
                return invalid(format!("{n} queues exceed the limit of {MAX_QUEUES}"));
            }
            (Platform::MacOs | Platform::Windows | Platform::Embedded, n) if n > 1 => {
                return Err(Error::Unsupported("multi-queue TUN"));
            }
            _ => {}
        }
        if self.headroom > MAX_HEADROOM {
            return invalid(format!("headroom {} exceeds {MAX_HEADROOM}", self.headroom));
        }
        if let Some(bytes) = self.send_buffer
            && (bytes == 0 || bytes > i32::MAX as usize)
        {
            return invalid(format!("send buffer of {bytes} bytes is out of range"));
        }
        Ok(())
    }
}

/// Linux `IFNAMSIZ` minus the terminating NUL.
const LINUX_NAME_MAX: usize = 15;

fn validate_linux_name(name: &str) -> Result<(), Error> {
    let invalid = |why: &str| {
        Err(Error::InvalidConfig(format!(
            "interface name {name:?} {why}"
        )))
    };
    if name.is_empty() || name.len() > LINUX_NAME_MAX {
        return invalid("must be 1 to 15 bytes long");
    }
    if name == "." || name == ".." {
        return invalid("is reserved");
    }
    if name
        .bytes()
        .any(|b| !b.is_ascii_graphic() || b == b'/' || b == b':')
    {
        return invalid("may only contain printable ASCII without '/' or ':'");
    }
    let percents = name.matches('%').count();
    if percents > 1 || (percents == 1 && !name.contains("%d")) {
        return invalid("may contain '%' only as a single \"%d\"");
    }
    Ok(())
}

/// The longest interface alias Wintun takes.
const WINDOWS_NAME_MAX: usize = 127;

fn validate_windows_name(name: &str) -> Result<(), Error> {
    let length = name.encode_utf16().count();
    let reserved = |c: char| c.is_control() || r#"\/:*?"<>|"#.contains(c);
    if length == 0 || length > WINDOWS_NAME_MAX || name.trim() != name || name.contains(reserved) {
        return Err(Error::InvalidConfig(format!(
            "interface name {name:?} must be 1 to {WINDOWS_NAME_MAX} characters long, without \\ / : * ? \" < > | or spaces around it"
        )));
    }
    Ok(())
}

/// Returns the control socket unit for a `utunN` name: `N + 1`.
pub(crate) fn utun_unit(name: &str) -> Result<u32, Error> {
    let invalid = || {
        Error::InvalidConfig(format!(
            "interface name {name:?} must be \"utun\" followed by a number"
        ))
    };
    let digits = name.strip_prefix("utun").ok_or_else(invalid)?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(invalid());
    }
    if digits.len() > 1 && digits.starts_with('0') {
        return Err(invalid());
    }
    digits
        .parse::<u32>()
        .ok()
        .and_then(|n| n.checked_add(1))
        .ok_or_else(invalid)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> TunConfig {
        TunConfig::default()
    }

    fn ok(c: &TunConfig, p: Platform) -> bool {
        c.validate_for(p).is_ok()
    }

    #[test]
    fn default_is_valid_on_supported_platforms() {
        assert!(ok(&config(), Platform::Linux));
        assert!(ok(&config(), Platform::MacOs));
        // The platform names the interface it opens.
        let mut named = config();
        named.name = Some("Rivulet VPN".into());
        assert!(ok(&named, Platform::Embedded));
        assert!(matches!(
            config().validate_for(Platform::Other),
            Err(Error::Unsupported(_))
        ));
    }

    #[test]
    fn linux_names() {
        let mut c = config();
        for good in ["tun0", "rivulet", "tun%d", "a", "abcdefghijklmno"] {
            c.name = Some(good.into());
            assert!(ok(&c, Platform::Linux), "{good}");
        }
        for bad in [
            "",
            ".",
            "..",
            "abcdefghijklmnop",
            "a b",
            "a/b",
            "a:1",
            "t%s",
            "%d%d",
            "tün",
        ] {
            c.name = Some(bad.into());
            assert!(!ok(&c, Platform::Linux), "{bad}");
        }
    }

    #[test]
    fn windows_names() {
        let mut c = config();
        for good in ["Rivulet", "Rivulet 2", "网络"] {
            c.name = Some(good.into());
            assert!(ok(&c, Platform::Windows), "{good}");
        }
        for bad in ["", " a", "a\\b", "a:b", "a\nb", &"a".repeat(128)] {
            c.name = Some(bad.into());
            assert!(!ok(&c, Platform::Windows), "{bad}");
        }
    }

    #[test]
    fn utun_names() {
        assert_eq!(utun_unit("utun0").unwrap(), 1);
        assert_eq!(utun_unit("utun12").unwrap(), 13);
        for bad in [
            "utun",
            "tun0",
            "utun-1",
            "utun01",
            "utun4294967295",
            "utunx",
        ] {
            assert!(utun_unit(bad).is_err(), "{bad}");
        }
        let mut c = config();
        c.name = Some("tun0".into());
        assert!(!ok(&c, Platform::MacOs));
        assert!(ok(&c, Platform::Linux));
    }

    #[test]
    fn mtu_limits() {
        let mut c = config();
        c.mtu = 67;
        assert!(!ok(&c, Platform::Linux));
        c.mtu = 576;
        c.addresses = vec!["10.0.0.1/24".parse().unwrap()];
        assert!(ok(&c, Platform::Linux));
        c.addresses.push("fd00::1/64".parse().unwrap());
        assert!(!ok(&c, Platform::Linux));
        c.mtu = 1280;
        assert!(ok(&c, Platform::Linux));
    }

    #[test]
    fn addresses_must_be_distinct_unicast() {
        let mut c = config();
        for bad in [
            "0.0.0.0/0",
            "224.0.0.1/32",
            "255.255.255.255/32",
            "::/0",
            "ff02::1/128",
        ] {
            c.addresses = vec![bad.parse().unwrap()];
            assert!(!ok(&c, Platform::Linux), "{bad}");
        }
        c.addresses = vec![
            "10.0.0.1/24".parse().unwrap(),
            "10.0.0.1/16".parse().unwrap(),
        ];
        assert!(!ok(&c, Platform::Linux));
    }

    #[test]
    fn queue_counts() {
        let mut c = config();
        c.queues = 0;
        assert!(!ok(&c, Platform::Linux));
        c.queues = 4;
        assert!(ok(&c, Platform::Linux));
        assert!(matches!(
            c.validate_for(Platform::MacOs),
            Err(Error::Unsupported(_))
        ));
        c.queues = MAX_QUEUES + 1;
        assert!(!ok(&c, Platform::Linux));
    }

    #[test]
    fn headroom_and_send_buffer_limits() {
        let mut c = config();
        c.headroom = MAX_HEADROOM + 1;
        assert!(!ok(&c, Platform::Linux));
        c.headroom = 0;
        c.send_buffer = Some(0);
        assert!(!ok(&c, Platform::Linux));
        c.send_buffer = Some(1 << 20);
        assert!(ok(&c, Platform::Linux));
    }
}
