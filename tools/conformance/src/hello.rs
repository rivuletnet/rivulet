//! Decode a bounded first flight. Unknown extension bodies remain byte-exact.
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

type Parsed<T> = Result<T, &'static str>;

struct Reader<'a>(&'a [u8]);
impl<'a> Reader<'a> {
    fn take(&mut self, len: usize) -> Parsed<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(len).ok_or("truncated TLS field")?;
        self.0 = rest;
        Ok(head)
    }
    fn num(&mut self, width: usize) -> Parsed<usize> {
        Ok(self
            .take(width)?
            .iter()
            .fold(0, |n, &v| (n << 8) | usize::from(v)))
    }
    fn vector(&mut self, width: usize) -> Parsed<&'a [u8]> {
        let len = self.num(width)?;
        self.take(len)
    }
    fn end(self) -> Parsed<()> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err("trailing TLS field bytes")
        }
    }
}

fn codes(data: &[u8]) -> Parsed<Vec<u16>> {
    let (pairs, trailing) = data.as_chunks::<2>();
    if !trailing.is_empty() {
        return Err("odd-length u16 vector");
    }
    Ok(pairs.iter().copied().map(u16::from_be_bytes).collect())
}
fn grease(n: u16) -> bool {
    n >> 8 == n & 255 && n & 15 == 10
}
fn label(n: u16) -> String {
    if grease(n) {
        "GREASE".into()
    } else {
        format!("{n:04x}")
    }
}
fn labels(codes: &[u16]) -> Vec<String> {
    codes.iter().copied().map(label).collect()
}

pub struct Hello {
    pub order: Vec<String>,
    pub fields: BTreeMap<String, Value>,
}
#[derive(Default)]
struct Fingerprint {
    suites: Vec<u16>,
    exts: BTreeSet<u16>,
    signatures: Vec<u16>,
    version: u16,
    alpn: Vec<u8>,
}
impl Fingerprint {
    fn ja4(&self) -> String {
        fn csv(values: impl IntoIterator<Item = u16>) -> String {
            values
                .into_iter()
                .filter(|&n| !grease(n))
                .map(label)
                .collect::<Vec<_>>()
                .join(",")
        }
        fn digest(text: &str) -> String {
            if text.is_empty() {
                "000000000000".into()
            } else {
                hex::encode(&boring::sha::sha256(text.as_bytes())[..6])
            }
        }
        let version = match self.version {
            0x304 => "13",
            0x303 => "12",
            0x302 => "11",
            0x301 => "10",
            0x300 => "s3",
            _ => "00",
        };
        let sni = if self.exts.contains(&0) { 'd' } else { 'i' };
        let mut suites: Vec<_> = self
            .suites
            .iter()
            .copied()
            .filter(|&v| !grease(v))
            .collect();
        suites.sort_unstable();
        let exts: Vec<_> = self.exts.iter().copied().filter(|&v| !grease(v)).collect();
        let alpn = match (self.alpn.first(), self.alpn.last()) {
            (Some(&a), Some(&b)) if a.is_ascii_alphanumeric() && b.is_ascii_alphanumeric() => {
                format!("{}{}", a as char, b as char)
            }
            (Some(a), Some(b)) => format!("{:x}{:x}", a >> 4, b & 15),
            _ => "00".into(),
        };
        let prefix = format!(
            "t{version}{sni}{:02}{:02}{alpn}",
            suites.len().min(99),
            exts.len().min(99)
        );
        let mut extensions = csv(exts.into_iter().filter(|n| !matches!(n, 0 | 16)));
        let signatures = csv(self.signatures.iter().copied());
        if !signatures.is_empty() {
            extensions.push('_');
            extensions.push_str(&signatures);
        }
        format!("{prefix}_{}_{}", digest(&csv(suites)), digest(&extensions))
    }
}

fn extension(kind: u16, data: &[u8], fp: &mut Fingerprint) -> Parsed<Value> {
    let mut r = Reader(data);
    let value = match kind {
        10 | 13 | 27 | 43 => {
            let list = codes(r.vector(if matches!(kind, 27 | 43) { 1 } else { 2 })?)?;
            if kind == 43 {
                fp.version = *list
                    .iter()
                    .filter(|&&v| !grease(v))
                    .max()
                    .ok_or("no TLS version")?;
            }
            if kind == 13 {
                fp.signatures.clone_from(&list);
            }
            json!(labels(&list))
        }
        0 | 16 | 51 | 0x44cd | 0xca34 => {
            let mut items = Reader(r.vector(2)?);
            let mut values = Vec::new();
            while !items.0.is_empty() {
                values.push(match kind {
                    0 => json!([items.num(1)?, hex::encode(items.vector(2)?)]),
                    51 => {
                        let group = items.num(2)? as u16;
                        let key = items.vector(2)?;
                        json!([
                            label(group),
                            if grease(group) {
                                json!(hex::encode(key))
                            } else {
                                json!(key.len())
                            }
                        ])
                    }
                    _ => {
                        let name = items.vector(1)?;
                        if kind == 16 && values.is_empty() {
                            fp.alpn = name.to_vec();
                        }
                        json!(hex::encode(name))
                    }
                });
            }
            json!(values)
        }
        5 => json!([
            r.num(1)?,
            hex::encode(r.vector(2)?),
            hex::encode(r.vector(2)?)
        ]),
        11 | 45 | 0xff01 => json!(hex::encode(r.vector(1)?)),
        0xfe0d => {
            let mode = r.num(1)?;
            let kdf = r.num(2)?;
            let aead = r.num(2)?;
            r.take(1)?; // Random ECH config ID.
            json!({"type": mode, "kdf": kdf, "aead": aead, "enc_length": r.vector(2)?.len(), "payload_length": r.vector(2)?.len()})
        }
        _ => return Ok(json!(hex::encode(data))),
    };
    r.end()?;
    Ok(value)
}

pub fn parse(wire: &[u8]) -> Parsed<Hello> {
    let mut records = Reader(wire);
    let mut flight = Vec::new();
    let mut framing = Vec::new();
    while !records.0.is_empty() {
        if records.num(1)? != 22 {
            return Err("expected handshake record");
        }
        let version = records.num(2)?;
        let fragment = records.vector(2)?;
        if fragment.is_empty() || fragment.len() > 16384 || flight.len() + fragment.len() > 65536 {
            return Err("invalid first flight length");
        }
        framing.push([version, fragment.len()]);
        flight.extend_from_slice(fragment);
    }
    let mut hello = parse_handshake(&flight)?;
    hello.fields.insert("records".into(), json!(framing));
    Ok(hello)
}

pub(crate) fn parse_handshake(flight: &[u8]) -> Parsed<Hello> {
    let mut msg = Reader(flight);
    if msg.num(1)? != 1 {
        return Err("expected ClientHello");
    }
    let mut body = Reader(msg.vector(3)?);
    msg.end()?;
    let version = body.num(2)? as u16;
    body.take(32)?;
    let sid = body.vector(1)?.len();
    if sid > 32 {
        return Err("overlong session ID");
    }
    let suites = codes(body.vector(2)?)?;
    let compression = body.vector(1)?;
    let mut ext = Reader(body.vector(2)?);
    body.end()?;
    let mut fields = BTreeMap::from([
        ("handshake_length".into(), json!(flight.len())),
        ("legacy_version".into(), json!(version)),
        ("session_id_length".into(), json!(sid)),
        ("compression_methods".into(), json!(compression)),
        ("cipher_suites".into(), json!(labels(&suites))),
    ]);
    let mut fp = Fingerprint {
        suites,
        version,
        ..Default::default()
    };
    let mut order = vec![];
    let mut grease_positions = vec![];
    while !ext.0.is_empty() {
        let kind = ext.num(2)? as u16;
        if !fp.exts.insert(kind) {
            return Err("duplicate extension");
        }
        let bytes = ext.vector(2)?;
        if grease(kind) {
            grease_positions.push(json!([order.len(), hex::encode(bytes)]));
        } else {
            fields.insert(format!("ext.{kind:04x}"), extension(kind, bytes, &mut fp)?);
        }
        order.push(label(kind));
    }
    fields.insert("grease_extensions".into(), json!(grease_positions));
    fields.insert("JA4".into(), json!(fp.ja4()));
    Ok(Hello { order, fields })
}

#[cfg(test)]
mod tests {
    use super::*;
    const OFFICIAL: &[u8] = include_bytes!("../tests/fixtures/official.bin");
    #[test]
    fn decodes_captured_flights() {
        for wire in [
            OFFICIAL,
            include_bytes!("../tests/fixtures/official-second.bin"),
            include_bytes!("../tests/fixtures/rivulet.bin"),
        ] {
            let hello = parse(wire).unwrap();
            assert_eq!(hello.fields["JA4"], "t13d1517h2_8daaf6152771_cb7bf5808d99");
            assert_eq!(
                hello.fields["ext.0000"],
                json!([[0, "6e616976652e74657374"]])
            );
            assert_eq!(
                hello.fields["ext.0033"],
                json!([["GREASE", "00"], ["11ec", 1216], ["001d", 32]])
            );
            assert_eq!(hello.fields["ext.ca34"].as_array().unwrap().len(), 28);
        }
    }

    #[test]
    fn rejects_truncation_and_inconsistent_lengths() {
        for n in 0..OFFICIAL.len() {
            assert!(parse(&OFFICIAL[..n]).is_err());
        }
        for index in [0, 3, 5, 6, 43] {
            let mut corrupt = OFFICIAL.to_vec();
            corrupt[index] = 0xff;
            assert!(parse(&corrupt).is_err());
        }
        assert!(extension(51, &[0, 4, 0, 29, 0, 32], &mut Fingerprint::default()).is_err());
        assert!(extension(13, &[0, 1, 8], &mut Fingerprint::default()).is_err());
    }
}
