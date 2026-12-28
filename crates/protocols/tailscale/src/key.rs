//! X25519 keys in Tailscale's text forms.
//!
//! Each key has a role, and the role shows in its text form: a machine key
//! (`mkey:`) identifies the device to the control server, a node key
//! (`nodekey:`) is its WireGuard identity (DERP servers use the same type), and
//! a disco key (`discokey:`) authenticates path discovery messages. Public keys
//! travel as `<prefix><64 hex digits>`; private keys never leave the node
//! except in the state directory, as `privkey:<64 hex digits>`.
use rivulet_tls::crypto::X25519_LEN;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use std::{fmt, str::FromStr};

const PRIVATE_PREFIX: &str = "privkey:";

fn to_hex(prefix: &str, bytes: &[u8; X25519_LEN]) -> String {
    let mut out = String::with_capacity(prefix.len() + 2 * X25519_LEN);
    out.push_str(prefix);
    for byte in bytes {
        out.push(char::from_digit(u32::from(byte >> 4), 16).expect("nibble"));
        out.push(char::from_digit(u32::from(byte & 15), 16).expect("nibble"));
    }
    out
}

fn from_hex(prefix: &str, text: &str) -> Result<[u8; X25519_LEN], KeyParseError> {
    let hex = text.strip_prefix(prefix).ok_or(KeyParseError::Prefix)?;
    if hex.len() != 2 * X25519_LEN {
        return Err(KeyParseError::Length);
    }
    let mut out = [0; X25519_LEN];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).map_err(|_| KeyParseError::Hex)?;
    }
    Ok(out)
}

/// Why a key's text form was rejected.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum KeyParseError {
    /// The text does not start with the key type's prefix.
    #[error("wrong key prefix")]
    Prefix,
    /// The text does not hold 64 hex digits after the prefix.
    #[error("wrong key length")]
    Length,
    /// The text holds a character that is not a hex digit.
    #[error("invalid hex digit in key")]
    Hex,
}

pub use rivulet_wireguard::PrivateKey;

/// The `privkey:` text form of private keys, for the state directory only.
pub trait PrivateKeyText: Sized {
    /// The text form.
    fn to_text(&self) -> String;
    /// Parses the text form.
    fn from_text(text: &str) -> Result<Self, KeyParseError>;
}

impl PrivateKeyText for PrivateKey {
    fn to_text(&self) -> String {
        to_hex(PRIVATE_PREFIX, self.as_bytes())
    }
    fn from_text(text: &str) -> Result<Self, KeyParseError> {
        from_hex(PRIVATE_PREFIX, text).map(PrivateKey::from_bytes)
    }
}

macro_rules! public_key {
    ($(#[$doc:meta])* $name:ident, $prefix:literal) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(pub [u8; X25519_LEN]);

        impl $name {
            /// The text prefix of this key type.
            pub const PREFIX: &'static str = $prefix;
            /// Whether this is the all-zero key, which Tailscale uses for "none".
            pub fn is_zero(&self) -> bool {
                self.0 == [0; X25519_LEN]
            }
            /// The public key of `private`.
            pub fn of(private: &PrivateKey) -> Self {
                Self(private.public())
            }
            /// The first few hex digits, for logs.
            pub fn short(&self) -> String {
                to_hex("", &self.0)[..8].to_owned()
            }
        }
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&to_hex($prefix, &self.0))
            }
        }
        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}[{}]", stringify!($name), self.short())
            }
        }
        impl FromStr for $name {
            type Err = KeyParseError;
            fn from_str(text: &str) -> Result<Self, KeyParseError> {
                from_hex($prefix, text).map(Self)
            }
        }
        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                s.serialize_str(&self.to_string())
            }
        }
        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                let text = Option::<std::borrow::Cow<'de, str>>::deserialize(d)?;
                // Go servers write the zero key in full; accept an empty
                // string and, as Go's decoder does, `null` for it too.
                match text {
                    None => Ok(Self::default()),
                    Some(text) if text.is_empty() => Ok(Self::default()),
                    Some(text) => text.parse().map_err(de::Error::custom),
                }
            }
        }
    };
}

public_key!(
    /// A machine's public key: its identity towards the control server.
    MachinePublic,
    "mkey:"
);
public_key!(
    /// A node's public key: its WireGuard identity. DERP servers identify
    /// themselves with the same kind of key.
    NodePublic,
    "nodekey:"
);
public_key!(
    /// A public key for path discovery messages.
    DiscoPublic,
    "discokey:"
);

impl rivulet_wireguard::PeerKey for NodePublic {
    fn from_bytes(bytes: [u8; X25519_LEN]) -> Self {
        Self(bytes)
    }
    fn as_bytes(&self) -> &[u8; X25519_LEN] {
        &self.0
    }
    fn short(&self) -> String {
        NodePublic::short(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_forms_round_trip() {
        let private = PrivateKey::generate();
        assert_eq!(PrivateKey::from_text(&private.to_text()).unwrap(), private);
        assert_eq!(format!("{private:?}"), "PrivateKey(..)");
        let public = NodePublic::of(&private);
        let text = public.to_string();
        assert!(text.starts_with("nodekey:") && text.len() == 8 + 64);
        assert_eq!(text.parse::<NodePublic>().unwrap(), public);
        assert_eq!(
            text.parse::<MachinePublic>(),
            Err(KeyParseError::Prefix),
            "a node key is not a machine key"
        );
        assert_eq!(
            "mkey:00".parse::<MachinePublic>(),
            Err(KeyParseError::Length)
        );
        let json = serde_json::to_string(&public).unwrap();
        assert_eq!(serde_json::from_str::<NodePublic>(&json).unwrap(), public);
        assert!(
            serde_json::from_str::<DiscoPublic>("\"\"")
                .unwrap()
                .is_zero()
        );
        assert!(
            serde_json::from_str::<NodePublic>("null")
                .unwrap()
                .is_zero()
        );
    }
}
