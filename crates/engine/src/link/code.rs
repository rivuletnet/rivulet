//! The content of the QR code a host shows: how to reach it, the key it must
//! prove to have, and a secret that pairs one device once.
use base64ct::{Base64UrlUnpadded, Encoding};
use rivulet_tls::device::DeviceId;
use std::fmt;

/// Longer texts are not one of these codes.
const LONGEST: usize = 2048;
/// More places than this are not tried.
const MOST_PLACES: usize = 12;
pub(super) const SECRET_LEN: usize = 16;

/// The one-time secret of a pairing code.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Secret(pub [u8; SECRET_LEN]);
impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret")
    }
}
impl Secret {
    pub fn random() -> Self {
        let mut bytes = [0; SECRET_LEN];
        rivulet_tls::crypto::random(&mut bytes);
        Self(bytes)
    }
    /// Compares in constant time.
    pub fn is(&self, text: &str) -> bool {
        decode::<SECRET_LEN>(text)
            .is_some_and(|given| rivulet_tls::crypto::constant_time_eq(&self.0, &given))
    }
    pub fn text(&self) -> String {
        Base64UrlUnpadded::encode_string(&self.0)
    }
}

/// Where a host listens.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) struct Places {
    pub port: u16,
    /// Addresses on its networks, and its name on the local one.
    #[serde(default)]
    pub lan: Vec<String>,
    /// Addresses in its tailnets.
    #[serde(default)]
    pub tailnet: Vec<String>,
}
impl Places {
    /// The same without anything that is not an address of another device:
    /// they come from outside, and what they name gets called.
    pub fn checked(mut self) -> Self {
        self.lan.retain(|place| valid_place(place));
        self.lan.truncate(MOST_PLACES);
        self.tailnet
            .retain(|place| place.parse().is_ok_and(super::host::reachable));
        self.tailnet.truncate(MOST_PLACES);
        self
    }
}

fn valid_place(place: &str) -> bool {
    place.parse().is_ok_and(super::host::reachable)
        || (place.len() <= 253
            && place.ends_with(".local")
            && place
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.')))
}

/// What a code says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Code {
    pub key: DeviceId,
    pub secret: Secret,
    pub places: Places,
    pub name: String,
}

pub(super) fn id_text(id: DeviceId) -> String {
    Base64UrlUnpadded::encode_string(&id.0)
}

pub(super) fn parse_id(text: &str) -> Option<DeviceId> {
    decode(text).map(DeviceId)
}

fn decode<const N: usize>(text: &str) -> Option<[u8; N]> {
    let mut bytes = [0; N];
    let len = Base64UrlUnpadded::decode(text, &mut bytes).ok()?.len();
    (len == N).then_some(bytes)
}

/// Whether a character shows nothing itself, but may turn the text around it
/// or make two names look the same.
fn unseen(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'
            | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e007f}')
}

/// A device's name for itself: one line, not endless, never empty.
pub(super) fn clean_name(name: &str) -> Option<String> {
    let name: String = name.chars().filter(|c| !unseen(*c)).take(64).collect();
    let name = name.trim();
    (!name.is_empty()).then(|| name.to_owned())
}

fn percent_encode(text: &str) -> String {
    use std::fmt::Write;
    text.bytes().fold(String::new(), |mut out, b| {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "%{b:02X}");
        }
        out
    })
}

fn percent_decode(text: &str) -> Option<String> {
    let mut out = Vec::new();
    let mut bytes = text.bytes();
    while let Some(b) = bytes.next() {
        if b == b'%' {
            let digit = |b: Option<u8>| char::from(b?).to_digit(16);
            let (high, low) = (digit(bytes.next())?, digit(bytes.next())?);
            out.push(u8::try_from(high * 16 + low).ok()?);
        } else {
            out.push(b);
        }
    }
    String::from_utf8(out).ok()
}

impl Code {
    pub fn text(&self) -> String {
        let Places { port, lan, tailnet } = &self.places;
        let mut text = format!(
            "rivulet://pair?v=1&k={}&s={}&p={port}&a={}",
            id_text(self.key),
            self.secret.text(),
            lan.join(","),
        );
        if !tailnet.is_empty() {
            text.push_str("&t=");
            text.push_str(&tailnet.join(","));
        }
        text.push_str("&n=");
        text.push_str(&percent_encode(&self.name));
        text
    }

    /// Reads a scanned text; `None` when it is not such a code.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        if text.len() > LONGEST {
            return None;
        }
        let query = text.strip_prefix("rivulet://pair?")?;
        let field = |key: &str| {
            query
                .split('&')
                .filter_map(|part| part.split_once('='))
                .find(|(k, _)| *k == key)
                .map(|(_, value)| value)
        };
        let list = |key: &str| {
            field(key)
                .into_iter()
                .flat_map(|value| value.split(','))
                .filter(|place| !place.is_empty())
                .map(str::to_owned)
                .collect()
        };
        if field("v")? != "1" {
            return None;
        }
        let code = Self {
            key: parse_id(field("k")?)?,
            secret: Secret(decode(field("s")?)?),
            places: Places {
                port: field("p")?.parse().ok().filter(|port| *port != 0)?,
                lan: list("a"),
                tailnet: list("t"),
            }
            .checked(),
            name: clean_name(&percent_decode(field("n").unwrap_or_default())?)
                .unwrap_or_else(|| "Rivulet".into()),
        };
        (!code.places.lan.is_empty() || !code.places.tailnet.is_empty()).then_some(code)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code() -> Code {
        Code {
            key: DeviceId([7; 32]),
            secret: Secret([9; 16]),
            places: Places {
                port: 27843,
                lan: vec!["192.168.1.5".into(), "fd00::1".into(), "mac.local".into()],
                tailnet: vec!["100.100.1.2".into()],
            },
            name: "书房 & Mac".into(),
        }
    }

    #[test]
    fn a_code_reads_back_as_written() {
        let text = code().text();
        assert!(text.is_ascii() && text.len() < 300, "{text}");
        assert_eq!(Code::parse(&format!(" {text}\n")).unwrap(), code());
    }

    #[test]
    fn what_is_not_a_code_is_refused() {
        let good = code().text();
        for bad in [
            "https://example.org/".to_owned(),
            good.replace("v=1", "v=2"),
            good.replace("p=27843", "p=0"),
            good.replace("k=Bw", "k="),
            good.replace("&s=CQ", "&s="),
            good.replace("%26", "%2"),
            good.replace("%26", "%FF"),
            good.replace("a=192.168.1.5,fd00::1,mac.local", "a=evil.example.org")
                .replace("t=100.100.1.2", "t=example.org"),
            format!("{good}{}", "a".repeat(LONGEST)),
        ] {
            assert!(Code::parse(&bad).is_none(), "{bad}");
        }
    }

    /// Whoever pairs chooses its name: it can neither turn what is written
    /// around it nor hide that it is another's.
    #[test]
    fn a_name_is_what_it_looks_like() {
        for (name, clean) in [
            ("  Pixel 9\r\n", Some("Pixel 9")),
            ("Mac\u{202e}cba\u{2066}", Some("Maccba")),
            ("M\u{200b}a\u{feff}c\u{ad}", Some("Mac")),
            ("a\u{1b}[31mb\u{2028}c", Some("a[31mbc")),
            ("客厅的 Mac", Some("客厅的 Mac")),
            ("\u{200e}\u{0}", None),
        ] {
            assert_eq!(clean_name(name).as_deref(), clean, "{name:?}");
        }
        assert_eq!(clean_name(&"x".repeat(9000)).unwrap().len(), 64);
    }

    /// Nor can it send this device to itself or to everybody at once.
    #[test]
    fn only_places_of_other_devices_are_called() {
        let lan = [
            "192.168.1.5",
            "mac.local",
            "127.0.0.1",
            "::1",
            "0.0.0.0",
            "169.254.1.1",
            "224.0.0.251",
            "255.255.255.255",
            "ff02::fb",
            "::ffff:127.0.0.1",
            "example.org",
            "a b.local",
        ];
        let places = Places {
            port: 1,
            lan: lan.map(str::to_owned).to_vec(),
            tailnet: vec!["100.64.0.7".into(), "127.0.0.1".into(), "mac.local".into()],
        };
        let checked = places.checked();
        assert_eq!(checked.lan, ["192.168.1.5", "mac.local"]);
        assert_eq!(checked.tailnet, ["100.64.0.7"]);
        let many = Places {
            lan: vec!["10.0.0.1".into(); 500],
            ..Places::default()
        };
        assert_eq!(many.checked().lan.len(), MOST_PLACES);
    }

    #[test]
    fn the_secret_is_not_in_debug_output() {
        let text = format!("{:?}", code());
        assert!(!text.contains(&code().secret.text()) && !text.contains("9, 9"));
    }
}
