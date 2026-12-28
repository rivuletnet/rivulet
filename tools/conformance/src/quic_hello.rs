//! Captures public QUIC v1 Initial flights from two loopback clients.
use crate::{
    Result, capture,
    hello::{self, Hello},
    stabilize_lengths,
};
use rivulet_tls::{ChromeProfile, ClientConfig, ServerName, quic::initial_secrets};
use rivulet_transport::{
    EgressPolicy,
    quic::{Client, Peer, TransportConfig},
};
use serde_json::{Value, json};
use std::{collections::BTreeSet, fs, path::Path, sync::Arc, time::Duration};
use tokio::net::UdpSocket;

const LOOPBACK: &str = "127.0.0.1:0";
const MAX_HELLO: usize = 65536;

struct Wire<'a>(&'a [u8]);

impl<'a> Wire<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8]> {
        let (value, rest) = self.0.split_at_checked(len).ok_or("truncated QUIC field")?;
        self.0 = rest;
        Ok(value)
    }

    fn varint(&mut self) -> Result<usize> {
        let first = *self.0.first().ok_or("missing QUIC varint")?;
        let data = self.take(1 << (first >> 6))?;
        let value = data[1..]
            .iter()
            .fold(u64::from(first & 63), |x, &byte| (x << 8) | u64::from(byte));
        Ok(usize::try_from(value)?)
    }

    fn cid(&mut self) -> Result<&'a [u8]> {
        let len = usize::from(self.take(1)?[0]);
        if len > 20 {
            return Err("invalid QUIC v1 connection ID length".into());
        }
        self.take(len)
    }
}

#[derive(Default)]
struct Flight {
    received: Vec<bool>,
    crypto: Vec<u8>,
}

impl Flight {
    fn seen(&mut self, mut datagram: &[u8]) -> Result<Option<&[u8]>> {
        while !datagram.is_empty() {
            if datagram[0] & 0xf0 != 0xc0 {
                // Other packet types cannot add to the client Initial flight.
                break;
            }
            let (next, payload) = open_initial(datagram)?;
            self.frames(&payload)?;
            datagram = next;
        }
        if self
            .received
            .get(..4)
            .is_some_and(|start| start.iter().all(|&known| known))
        {
            let length = 4
                + u32::from_be_bytes([0, self.crypto[1], self.crypto[2], self.crypto[3]]) as usize;
            if length > MAX_HELLO {
                return Err("overlong QUIC ClientHello".into());
            }
            if self
                .received
                .get(..length)
                .is_some_and(|record| record.iter().all(|&known| known))
            {
                return Ok(Some(&self.crypto[..length]));
            }
        }
        Ok(None)
    }

    fn frames(&mut self, data: &[u8]) -> Result<()> {
        let mut data = Wire(data);
        while !data.0.is_empty() {
            match data.varint()? {
                0 | 1 => {} // PADDING or PING in a client first flight.
                6 => {
                    let offset = data.varint()?;
                    let len = data.varint()?;
                    let end = offset
                        .checked_add(len)
                        .filter(|&end| end <= MAX_HELLO)
                        .ok_or("overlong QUIC CRYPTO frame")?;
                    let chunk = data.take(len)?;
                    if self.crypto.len() < end {
                        self.crypto.resize(end, 0);
                        self.received.resize(end, false);
                    }
                    for ((present, saved), &byte) in self.received[offset..end]
                        .iter_mut()
                        .zip(&mut self.crypto[offset..end])
                        .zip(chunk)
                    {
                        if *present && *saved != byte {
                            return Err("overlapping QUIC CRYPTO changed bytes".into());
                        }
                        *saved = byte;
                        *present = true;
                    }
                }
                kind => return Err(format!("unexpected client Initial frame {kind:#x}").into()),
            }
        }
        Ok(())
    }
}

fn open_initial(datagram: &[u8]) -> Result<(&[u8], Vec<u8>)> {
    let mut wire = Wire(datagram);
    if wire.take(5)?[1..] != [0, 0, 0, 1] {
        return Err("expected QUIC v1 Initial".into());
    }
    let dcid = wire.cid()?;
    wire.cid()?;
    let token = wire.varint()?;
    wire.take(token)?;
    let length = wire.varint()?;
    let pn_offset = datagram.len() - wire.0.len();
    let protected = wire.take(length)?;
    let (packet, hp) = initial_secrets(dcid).0.keys();
    let sample = protected
        .get(4..20)
        .ok_or("truncated QUIC sample")?
        .try_into()?;
    let mask = hp.mask(sample);
    let mut unprotected = datagram[..pn_offset + length].to_vec();
    unprotected[0] ^= mask[0] & 15;
    let pn_len = usize::from(unprotected[0] & 3) + 1;
    let mut pn = 0;
    for (byte, mask) in unprotected[pn_offset..pn_offset + pn_len]
        .iter_mut()
        .zip(&mask[1..])
    {
        *byte ^= mask;
        pn = (pn << 8) | u64::from(*byte);
    }
    // Captures stop at the first complete ClientHello, before any truncated
    // packet number could wrap.
    let (header, payload) = unprotected.split_at_mut(pn_offset + pn_len);
    let len = packet.open(pn, header, payload)?;
    Ok((wire.0, payload[..len].to_vec()))
}

async fn capture_flight(socket: &UdpSocket) -> Result<Vec<u8>> {
    let mut flight = Flight::default();
    let mut buffer = vec![0; u16::MAX as usize + 1];
    loop {
        let len = socket.recv(&mut buffer).await?;
        if let Some(hello) = flight.seen(&buffer[..len])? {
            return Ok(hello.to_vec());
        }
    }
}

fn without_grease(value: &Value, item_id: impl Fn(&Value) -> &Value) -> Value {
    json!(
        value
            .as_array()
            .unwrap()
            .iter()
            .filter(|item| *item_id(item) != "GREASE")
            .cloned()
            .collect::<Vec<_>>()
    )
}

fn verify_common(tcp: &Hello, quic: &Hello) -> Result<()> {
    let tcp = &tcp.fields;
    let quic = &quic.fields;
    for key in [
        "legacy_version",
        "compression_methods",
        "ext.0000",
        "ext.001b",
        "ext.002d",
        "ext.ca34",
        "ext.fe0d",
    ] {
        if tcp.get(key) != quic.get(key) || !quic.contains_key(key) {
            return Err(format!("shared Chrome field differs: {key}").into());
        }
    }
    for (key, projected) in [
        ("ext.000a", without_grease(&tcp["ext.000a"], |x| x)),
        ("ext.0033", without_grease(&tcp["ext.0033"], |x| &x[0])),
        (
            "cipher_suites",
            json!(
                tcp["cipher_suites"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|x| matches!(x.as_str(), Some("1301" | "1302" | "1303")))
                    .cloned()
                    .collect::<Vec<_>>()
            ),
        ),
    ] {
        if quic[key] != projected {
            return Err(format!("shared Chrome list differs: {key}").into());
        }
    }
    for (key, expected) in [
        ("session_id_length", json!(0)),
        ("grease_extensions", json!([])),
        ("ext.0010", json!(["6833"])),
        ("ext.002b", json!(["0304"])),
        ("ext.44cd", json!(["6833"])),
        (
            "ext.000d",
            json!([
                "0403", "0804", "0401", "0503", "0805", "0501", "0806", "0601", "0201"
            ]),
        ),
    ] {
        if quic.get(key) != Some(&expected) {
            return Err(format!("unexpected QUIC profile field {key}: {:?}", quic.get(key)).into());
        }
    }
    Ok(())
}

pub(crate) async fn run(samples: usize) -> Result<()> {
    let tcp = ClientConfig::builder(ChromeProfile::v154()).build()?;
    let tls = rivulet_tls::quic::ClientConfig::builder(ChromeProfile::v154()).build()?;
    let client = Client::new(
        Arc::new(EgressPolicy::default()),
        tls,
        TransportConfig::default(),
    );
    let mut records = Vec::new();
    let mut orders = [BTreeSet::new(), BTreeSet::new()];
    let mut differences = BTreeSet::new();
    for _ in 0..samples {
        let mut tcp = hello::parse(&capture::rivulet(&tcp).await?)?;
        stabilize_lengths(&mut tcp.fields)?;

        let udp = UdpSocket::bind(LOOPBACK).await?;
        let id = Peer {
            address: udp.local_addr()?,
            name: ServerName::Dns("naive.test".into()),
        };
        let (connecting, _) = client.start(&id)?;
        let rivulet = tokio::time::timeout(Duration::from_secs(10), capture_flight(&udp)).await??;
        drop(connecting);

        let udp = UdpSocket::bind(LOOPBACK).await?;
        let naive =
            capture::naive_first_flight("quic", udp.local_addr()?.port(), capture_flight(&udp))
                .await?;
        let mut official = hello::parse_handshake(&naive)?;
        let mut emitted = hello::parse_handshake(&rivulet)?;
        orders[0].insert(official.order.clone());
        orders[1].insert(emitted.order.clone());
        stabilize_lengths(&mut official.fields)?;
        stabilize_lengths(&mut emitted.fields)?;
        let keys: BTreeSet<_> = emitted
            .fields
            .keys()
            .chain(official.fields.keys())
            .collect();
        for field in keys {
            // The driver uses Quinn transport defaults, not Chromium's
            // parameter ordering and flow, version and connection options.
            if !matches!(field.as_str(), "handshake_length" | "ext.0039")
                && emitted.fields.get(field) != official.fields.get(field)
            {
                differences.insert(format!(
                    "{field}: naive {:?}, rivulet {:?}",
                    official.fields.get(field),
                    emitted.fields.get(field)
                ));
            }
        }
        if emitted
            .fields
            .get("ext.0039")
            .and_then(Value::as_str)
            .is_none_or(str::is_empty)
        {
            return Err("Rivulet omitted QUIC transport parameters".into());
        }
        if let Err(error) = verify_common(&tcp, &emitted) {
            differences.insert(error.to_string());
        }
        records.push(json!({
            "tcp": tcp.fields,
            "naive_quic": {"client_hello": hex::encode(naive), "fields": official.fields, "order": official.order},
            "rivulet_quic": {"client_hello": hex::encode(rivulet), "fields": emitted.fields, "order": emitted.order},
        }));
    }
    let dir = Path::new("target/agent/conformance");
    fs::create_dir_all(dir)?;
    fs::write(
        dir.join("clienthello-quic.json"),
        serde_json::to_vec_pretty(&records)?,
    )?;
    if orders.iter().any(|orders| orders.len() < 2) {
        differences.insert("extensions were not shuffled".into());
    }
    println!(
        "{samples} QUIC ClientHellos per side against official naive, with TCP shared fields checked."
    );
    println!(
        "Distinct extension orders: official {}, Rivulet {}.",
        orders[0].len(),
        orders[1].len()
    );
    println!("Transport parameters are Quinn defaults; packet layout is not compared.");
    if !differences.is_empty() {
        return Err(differences
            .into_iter()
            .collect::<Vec<_>>()
            .join("\n")
            .into());
    }
    println!("No normalized ClientHello mismatches.");
    Ok(())
}
