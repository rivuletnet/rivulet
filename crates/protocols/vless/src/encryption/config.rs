//! Xray's dot-separated VLESS Encryption client option. Reject options we
//! cannot honor at validation time, before a UUID could go out in clear.
use base64ct::{Base64UrlUnpadded, Encoding};
use rivulet_tls::crypto::{self, MLKEM768_PUBLIC_LEN, X25519_LEN};
use std::{sync::Arc, time::Duration};
use zeroize::Zeroizing;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Appearance {
    Native,
    XorPub,
    Random,
}

pub(super) enum PublicKey {
    X25519([u8; X25519_LEN]),
    MlKem(Vec<u8>),
}

impl PublicKey {
    fn parse(encoded: &str) -> Result<Self, &'static str> {
        const INVALID: &str = "expected an unpadded base64url X25519 or ML-KEM-768 public key";
        if !matches!(encoded.len(), 43 | 1579) {
            return Err(INVALID);
        }
        let key = Base64UrlUnpadded::decode_vec(encoded).map_err(|_| INVALID)?;
        match key.len() {
            X25519_LEN => {
                let key = key.try_into().map_err(|_| INVALID)?;
                // Check the peer key for small order with a disposable scalar.
                let _check = Zeroizing::new(crypto::x25519(&[0; 32], &key).map_err(|_| INVALID)?);
                Ok(Self::X25519(key))
            }
            MLKEM768_PUBLIC_LEN => {
                let (_, check) = crypto::mlkem768_encapsulate(&key).map_err(|_| INVALID)?;
                let _check = Zeroizing::new(check);
                Ok(Self::MlKem(key))
            }
            _ => Err(INVALID),
        }
    }

    pub(super) fn as_bytes(&self) -> &[u8] {
        match self {
            Self::X25519(bytes) => bytes,
            Self::MlKem(bytes) => bytes,
        }
    }
}

struct Range {
    chance: u32,
    min: u32,
    max: u32,
}

impl Range {
    fn parse(text: &str) -> Result<Self, &'static str> {
        const INVALID: &str = "invalid VLESS padding, expected probability-min-max";
        let mut parts = text.split('-');
        let mut read = || {
            let number = parts.next().ok_or(INVALID)?;
            if !number.bytes().all(|b| b.is_ascii_digit()) {
                return Err(INVALID);
            }
            number.parse::<u32>().map_err(|_| INVALID)
        };
        let chance = read()?;
        let min = read()?;
        let max = read()?;
        if chance > 100 || min > max || max > 65553 || parts.next().is_some() {
            return Err(INVALID);
        }
        Ok(Self { chance, min, max })
    }

    fn sample(&self) -> usize {
        if crypto::random_u64() % 100 >= u64::from(self.chance) {
            return 0;
        }
        self.min as usize + (crypto::random_u64() % u64::from(1 + self.max - self.min)) as usize
    }
}

/// Immutable per-node configuration. Resumption state lives with the
/// constructed outbound and is never shared via the validated settings.
pub(crate) struct Config {
    pub(super) appearance: Appearance,
    pub(super) resume: bool,
    pub(super) keys: Vec<PublicKey>,
    padding: Vec<Range>,
}

impl Config {
    pub(crate) fn parse(text: &str) -> Result<Option<Arc<Self>>, &'static str> {
        if text == "none" {
            return Ok(None);
        }
        let mut fields = text.split('.');
        if fields.next() != Some("mlkem768x25519plus") {
            return Err("expected none or a mlkem768x25519plus client configuration");
        }
        let appearance = match fields.next() {
            Some("native") => Appearance::Native,
            Some("xorpub") => Appearance::XorPub,
            Some("random") => Appearance::Random,
            _ => return Err("expected native, xorpub or random"),
        };
        let resume = match fields.next() {
            Some("1rtt") => false,
            Some("0rtt") => true,
            _ => return Err("expected 1rtt or 0rtt"),
        };
        let mut keys = Vec::new();
        let mut padding = Vec::new();
        let mut max_length = 0;
        for field in fields {
            if keys.is_empty() && field.len() < 43 {
                let range = Range::parse(field)?;
                if padding.is_empty() && (range.chance != 100 || range.min < 35) {
                    return Err("the first padding block requires 100% and at least 35 bytes");
                }
                if padding.len() % 2 == 0 {
                    max_length += range.max;
                }
                if max_length > 65553 || padding.len() >= 127 {
                    return Err("excessive VLESS padding");
                }
                padding.push(range);
            } else {
                if keys.len() >= 16 {
                    return Err("at most 16 VLESS relay keys are supported");
                }
                keys.push(PublicKey::parse(field)?);
            }
        }
        if keys.is_empty() {
            return Err("missing VLESS server public key");
        }
        if padding.is_empty() {
            for range in ["100-111-1111", "75-0-111", "50-0-3333"] {
                padding.push(Range::parse(range)?);
            }
        }
        if padding.len() % 2 == 0 {
            return Err("a VLESS padding delay must be followed by a padding block");
        }
        Ok(Some(Arc::new(Self {
            appearance,
            resume,
            keys,
            padding,
        })))
    }

    pub(super) fn schedule(&self) -> Vec<(usize, Duration)> {
        self.padding
            .chunks(2)
            .map(|pair| {
                let delay = pair.get(1).map_or(0, Range::sample);
                (pair[0].sample(), Duration::from_millis(delay as u64))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_key_and_padding_before_connecting() {
        let key = Base64UrlUnpadded::encode_string(&crypto::x25519_public(&[1; 32]));
        let prefix = "mlkem768x25519plus.native.1rtt";
        let valid = format!("{prefix}.100-35-35.{key}");
        assert!(Config::parse(&valid).unwrap().is_some());
        for bad in [
            format!("{prefix}.100-34-35.{key}"),
            format!("{prefix}.100-35-100.0-0-0.100-35-65553.{key}"),
            format!("{prefix}.100-35-100.0-0-0.{key}"),
            format!("{prefix}.{}", Base64UrlUnpadded::encode_string(&[0; 32])),
            format!("{prefix}.{key}.invalid"),
            format!(
                "{prefix}.{}",
                Base64UrlUnpadded::encode_string(&[255; MLKEM768_PUBLIC_LEN])
            ),
        ] {
            assert!(Config::parse(&bad).is_err());
        }
    }
}
