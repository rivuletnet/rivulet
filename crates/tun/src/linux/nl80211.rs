//! The Wi-Fi name (SSID) of a station interface, from nl80211 over generic
//! netlink, as `iw dev <name> info` and `iw dev <name> link` read it. Neither
//! request needs privileges or sends anything on the air.
//!
//! `NL80211_CMD_GET_INTERFACE` carries the SSID only when cfg80211 made the
//! connection; with mac80211 drivers (most of them) wpa_supplicant
//! authenticates and associates itself, and the SSID is then read from the
//! associated network in the scan results (`NL80211_CMD_GET_SCAN`).
use super::netlink::{
    NLM_F_DUMP, NLM_F_REQUEST, NLMSG_DONE, NLMSG_ERROR, NLMSG_HEADER, align4, attrs, message,
    push_attr,
};
use rustix::net::{
    AddressFamily, RecvFlags, SendFlags, SocketFlags, SocketType, netlink, recv, sendto,
    socket_with,
};
use std::{io, os::fd::OwnedFd, time::Duration};

const GENL_ID_CTRL: u16 = 0x10;
const CTRL_CMD_GETFAMILY: u8 = 3;
const CTRL_ATTR_FAMILY_ID: u16 = 1;
const CTRL_ATTR_FAMILY_NAME: u16 = 2;
const NL80211_CMD_GET_INTERFACE: u8 = 5;
const NL80211_CMD_GET_SCAN: u8 = 32;
const NL80211_ATTR_IFINDEX: u16 = 3;
const NL80211_ATTR_BSS: u16 = 47;
const NL80211_ATTR_SSID: u16 = 52;
const NL80211_BSS_INFORMATION_ELEMENTS: u16 = 6;
const NL80211_BSS_STATUS: u16 = 9;
const NL80211_BSS_BEACON_IES: u16 = 11;
const NL80211_BSS_STATUS_ASSOCIATED: u32 = 1;
const NL80211_BSS_STATUS_IBSS_JOINED: u32 = 2;
/// The information element that holds the SSID.
const WLAN_EID_SSID: u8 = 0;
/// Bytes of a `struct genlmsghdr`: command, version, reserved.
const GENL_HEADER: usize = 4;
/// A reply that has not come by then will not.
const TIMEOUT: Duration = Duration::from_secs(1);

/// The SSID the station interface `index` is associated with. `None` when
/// it is not associated, is not a Wi-Fi interface, or the system has no
/// nl80211 (no Wi-Fi driver loaded). Not valid UTF-8 is replaced lossily.
pub(crate) fn wifi_name(index: u32) -> io::Result<Option<String>> {
    if index == 0 {
        return Ok(None);
    }
    let mut socket = Generic::open()?;
    let Some(family) = socket.family_id(b"nl80211\0")? else {
        return Ok(None);
    };
    let mut body = genl_header(NL80211_CMD_GET_INTERFACE);
    push_attr(&mut body, NL80211_ATTR_IFINDEX, &index.to_ne_bytes());
    let Some(reply) = socket.exchange(family, &body)? else {
        return Ok(None);
    };
    if let Some(ssid) = ssid_in(&reply) {
        return Ok(Some(ssid));
    }
    let mut body = genl_header(NL80211_CMD_GET_SCAN);
    push_attr(&mut body, NL80211_ATTR_IFINDEX, &index.to_ne_bytes());
    Ok(socket
        .dump(family, &body)?
        .iter()
        .find_map(|reply| associated_ssid_in(reply)))
}

fn genl_header(command: u8) -> Vec<u8> {
    vec![command, 1, 0, 0]
}

/// The SSID attribute of an `NL80211_CMD_NEW_INTERFACE` reply's payload.
fn ssid_in(payload: &[u8]) -> Option<String> {
    let ssid = attrs(payload.get(GENL_HEADER..)?)
        .find(|&(kind, _)| kind == NL80211_ATTR_SSID)
        .map(|(_, data)| data)?;
    named(ssid)
}

/// An SSID as text; `None` for a hidden one, empty or all zeros.
fn named(ssid: &[u8]) -> Option<String> {
    ssid.iter()
        .any(|&b| b != 0)
        .then(|| String::from_utf8_lossy(ssid).into_owned())
}

/// The SSID of a scan result's network when the interface is associated
/// with it (or joined it, ad hoc), from its information elements.
fn associated_ssid_in(payload: &[u8]) -> Option<String> {
    let bss = attrs(payload.get(GENL_HEADER..)?)
        .find(|&(kind, _)| kind == NL80211_ATTR_BSS)
        .map(|(_, data)| data)?;
    let status = attrs(bss)
        .find(|&(kind, _)| kind == NL80211_BSS_STATUS)
        .and_then(|(_, data)| Some(u32::from_ne_bytes(data.get(..4)?.try_into().ok()?)))?;
    if status != NL80211_BSS_STATUS_ASSOCIATED && status != NL80211_BSS_STATUS_IBSS_JOINED {
        return None;
    }
    [NL80211_BSS_INFORMATION_ELEMENTS, NL80211_BSS_BEACON_IES]
        .into_iter()
        .filter_map(|wanted| attrs(bss).find(|&(kind, _)| kind == wanted))
        .find_map(|(_, elements)| element_ssid(elements))
}

/// The SSID element among information elements: one byte of identifier, one
/// of length, then the data.
fn element_ssid(mut elements: &[u8]) -> Option<String> {
    while let [id, len, rest @ ..] = elements {
        let data = rest.get(..usize::from(*len))?;
        if *id == WLAN_EID_SSID {
            return named(data);
        }
        elements = &rest[data.len()..];
    }
    None
}

/// The family identifier of a `CTRL_CMD_NEWFAMILY` reply's payload.
fn family_in(payload: &[u8]) -> Option<u16> {
    attrs(payload.get(GENL_HEADER..)?)
        .find(|&(kind, _)| kind == CTRL_ATTR_FAMILY_ID)
        .and_then(|(_, data)| Some(u16::from_ne_bytes(data.get(..2)?.try_into().ok()?)))
}

/// A `NETLINK_GENERIC` socket for one request and its reply at a time.
struct Generic {
    fd: OwnedFd,
    seq: u32,
}

impl Generic {
    fn open() -> io::Result<Self> {
        let fd = socket_with(
            AddressFamily::NETLINK,
            SocketType::RAW,
            SocketFlags::CLOEXEC,
            Some(netlink::GENERIC),
        )?;
        rustix::net::sockopt::set_socket_timeout(
            &fd,
            rustix::net::sockopt::Timeout::Recv,
            Some(TIMEOUT),
        )?;
        Ok(Self { fd, seq: 0 })
    }

    /// The identifier of the generic netlink family `name` (with its
    /// terminating NUL); `None` when the kernel has no such family.
    fn family_id(&mut self, name: &[u8]) -> io::Result<Option<u16>> {
        let mut body = genl_header(CTRL_CMD_GETFAMILY);
        push_attr(&mut body, CTRL_ATTR_FAMILY_NAME, name);
        Ok(self
            .exchange(GENL_ID_CTRL, &body)?
            .as_deref()
            .and_then(family_in))
    }

    /// Sends a request to `family` and returns its reply's payload; `None`
    /// when the kernel answered with an error such as `ENOENT` or
    /// `ENODEV`, or with nothing.
    fn exchange(&mut self, family: u16, body: &[u8]) -> io::Result<Option<Vec<u8>>> {
        Ok(self.request(family, NLM_F_REQUEST, body, true)?.pop())
    }

    /// Sends a dump request to `family` and returns every reply's payload
    /// until its end; none when the kernel answered with an error.
    fn dump(&mut self, family: u16, body: &[u8]) -> io::Result<Vec<Vec<u8>>> {
        self.request(family, NLM_F_REQUEST | NLM_F_DUMP, body, false)
    }

    fn request(
        &mut self,
        family: u16,
        flags: u16,
        body: &[u8],
        one: bool,
    ) -> io::Result<Vec<Vec<u8>>> {
        self.seq = self.seq.wrapping_add(1);
        let seq = self.seq;
        sendto(
            &self.fd,
            &message(family, flags, seq, body),
            SendFlags::empty(),
            &netlink::SocketAddrNetlink::new(0, 0),
        )?;
        let mut buf = vec![0u8; 32 * 1024];
        let mut replies = Vec::new();
        loop {
            let (n, _) = recv(&self.fd, &mut buf[..], RecvFlags::empty())?;
            for part in parts_in(&buf[..n], seq, family) {
                match part {
                    Part::Reply(payload) => replies.push(payload),
                    Part::End => return Ok(replies),
                    Part::Failed => return Ok(Vec::new()),
                }
                if one {
                    return Ok(replies);
                }
            }
        }
    }
}

#[derive(Debug, PartialEq)]
enum Part {
    Reply(Vec<u8>),
    /// The end of a dump.
    End,
    /// An error, such as `ENODEV` for an interface that is not Wi-Fi, or a
    /// message that does not parse.
    Failed,
}

/// The messages in `buf` that answer request `seq`, in order.
fn parts_in(mut buf: &[u8], seq: u32, family: u16) -> Vec<Part> {
    let mut parts = Vec::new();
    while buf.len() >= NLMSG_HEADER {
        let len = u32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
        if len < NLMSG_HEADER || len > buf.len() {
            parts.push(Part::Failed);
            break;
        }
        let kind = u16::from_ne_bytes([buf[4], buf[5]]);
        let msg_seq = u32::from_ne_bytes([buf[8], buf[9], buf[10], buf[11]]);
        if msg_seq == seq {
            match kind {
                // An error of 0 acknowledges; nothing here asks for one.
                NLMSG_ERROR => {
                    parts.push(Part::Failed);
                    break;
                }
                NLMSG_DONE => {
                    parts.push(Part::End);
                    break;
                }
                k if k == family => parts.push(Part::Reply(buf[NLMSG_HEADER..len].to_vec())),
                _ => {}
            }
        }
        buf = &buf[align4(len).min(buf.len())..];
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(kind: u16, seq: u32, command: u8, attributes: &[(u16, &[u8])]) -> Vec<u8> {
        let mut body = genl_header(command);
        for (k, data) in attributes {
            push_attr(&mut body, *k, data);
        }
        message(kind, 0, seq, &body)
    }

    #[test]
    fn interface_replies() {
        let family = 0x1c;
        let index = 3u32.to_ne_bytes();
        let msg = reply(
            family,
            7,
            7, // NL80211_CMD_NEW_INTERFACE
            &[
                (NL80211_ATTR_IFINDEX, &index),
                (NL80211_ATTR_SSID, "家里 5G".as_bytes()),
            ],
        );
        let [Part::Reply(payload)] = &parts_in(&msg, 7, family)[..] else {
            panic!("one reply");
        };
        assert_eq!(ssid_in(payload).as_deref(), Some("家里 5G"));
        assert_eq!(parts_in(&msg, 8, family), [], "another request's");
        // Associated by wpa_supplicant through mac80211: no SSID attribute.
        let msg = reply(family, 7, 7, &[(NL80211_ATTR_IFINDEX, &index)]);
        let [Part::Reply(payload)] = &parts_in(&msg, 7, family)[..] else {
            panic!("one reply");
        };
        assert_eq!(ssid_in(payload), None);
        // Not a wireless interface: an error.
        let mut error = message(NLMSG_ERROR, 0, 7, &(-libc::ENODEV).to_ne_bytes());
        error.extend_from_slice(&[0; 16]);
        assert_eq!(parts_in(&error, 7, family), [Part::Failed]);
    }

    fn bss(status: Option<u32>, ies: &[u8], beacon: &[u8]) -> Vec<u8> {
        let mut bss = Vec::new();
        if let Some(status) = status {
            push_attr(&mut bss, NL80211_BSS_STATUS, &status.to_ne_bytes());
        }
        push_attr(&mut bss, NL80211_BSS_INFORMATION_ELEMENTS, ies);
        push_attr(&mut bss, NL80211_BSS_BEACON_IES, beacon);
        bss
    }

    #[test]
    fn scan_results() {
        let family = 0x1c;
        let ssid = |name: &[u8]| [&[WLAN_EID_SSID, name.len() as u8][..], name].concat();
        // Supported rates, then the SSID.
        let ies = [&[1u8, 2, 0x82, 0x84][..], &ssid("家里 5G".as_bytes())].concat();
        let near = bss(None, &ssid(b"next-door"), &[]);
        let ours = bss(Some(NL80211_BSS_STATUS_ASSOCIATED), &ies, &[]);
        let mut dump = Vec::new();
        for nested in [&near, &ours] {
            let mut body = genl_header(34); // NL80211_CMD_NEW_SCAN_RESULTS
            push_attr(&mut body, NL80211_ATTR_BSS | 0x8000, nested);
            dump.extend(message(family, 0x2, 9, &body)); // NLM_F_MULTI
        }
        dump.extend(message(NLMSG_DONE, 0x2, 9, &0i32.to_ne_bytes()));
        let parts = parts_in(&dump, 9, family);
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[2], Part::End);
        let found: Vec<_> = parts
            .iter()
            .filter_map(|part| match part {
                Part::Reply(payload) => associated_ssid_in(payload),
                _ => None,
            })
            .collect();
        assert_eq!(found, ["家里 5G"]);
        // A blank SSID (a hidden network's beacon) in one list, the name in the other.
        let hidden = bss(
            Some(NL80211_BSS_STATUS_ASSOCIATED),
            &ssid(&[0; 4]),
            &ssid(b"attic"),
        );
        let mut body = genl_header(34);
        push_attr(&mut body, NL80211_ATTR_BSS, &hidden);
        assert_eq!(associated_ssid_in(&body).as_deref(), Some("attic"));
        // A truncated element.
        assert_eq!(element_ssid(&[WLAN_EID_SSID, 9, b'a']), None);
    }

    #[test]
    fn family_replies() {
        let msg = reply(
            GENL_ID_CTRL,
            1,
            1, // CTRL_CMD_NEWFAMILY
            &[
                (CTRL_ATTR_FAMILY_NAME, b"nl80211\0"),
                (CTRL_ATTR_FAMILY_ID, &0x1cu16.to_ne_bytes()),
            ],
        );
        let [Part::Reply(payload)] = &parts_in(&msg, 1, GENL_ID_CTRL)[..] else {
            panic!("one reply");
        };
        assert_eq!(family_in(payload), Some(0x1c));
    }

    /// A station associated through `mac80211_hwsim`, read as an ordinary user.
    /// Set up as root, then run unprivileged with the interface and SSID:
    ///
    /// ```sh
    /// modprobe mac80211_hwsim radios=2
    /// printf 'interface=wlan0\nssid=家里 5G\nchannel=1\nhw_mode=g\nutf8_ssid=1\n' > ap.conf
    /// hostapd -B ap.conf
    /// printf 'network={\n ssid="家里 5G"\n key_mgmt=NONE\n}\n' > sta.conf
    /// wpa_supplicant -B -i wlan1 -c sta.conf
    /// RIVULET_WIFI_INTERFACE=wlan1 RIVULET_WIFI_SSID='家里 5G' \
    ///     cargo test -p rivulet-tun -- --ignored associated_station
    /// ```
    #[test]
    #[ignore = "needs an associated Wi-Fi station"]
    fn associated_station() {
        let interface = std::env::var("RIVULET_WIFI_INTERFACE").unwrap();
        let ssid = std::env::var("RIVULET_WIFI_SSID").unwrap();
        let index: u32 = std::fs::read_to_string(format!("/sys/class/net/{interface}/ifindex"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert_eq!(
            super::super::system::link_kind(&interface),
            crate::LinkKind::Wifi
        );
        assert_eq!(wifi_name(index).unwrap(), Some(ssid));
    }

    /// Reads every interface's SSID; on a host without Wi-Fi, none.
    #[test]
    fn reads_without_privileges() {
        for index in 1..8 {
            let _ = wifi_name(index).unwrap();
        }
        assert_eq!(wifi_name(0).unwrap(), None);
    }
}
