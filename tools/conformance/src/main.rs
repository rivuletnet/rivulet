mod anytls;
mod anytls_observe;
mod capture;
mod fetch;
mod h2;
mod hello;
mod hysteria2;
mod interop;
mod quic_hello;
mod reality;
mod ruleset;
mod shadowsocks;
mod sites;
mod snell;
mod transport;
mod trojan;
mod tuic;
mod tunnels;
mod upstream;
mod vision;
mod vless;
mod vmess;
mod websocket;

use hello::Hello;
use rivulet_tls::{ChromeProfile, ClientConfig};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    time::Duration,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Default)]
struct Samples {
    records: Vec<Value>,
    values: BTreeMap<String, BTreeSet<String>>,
    orders: BTreeSet<Vec<String>>,
}

/// ECH GREASE payload lengths BoringSSL may pick: 128, 160, 192 or 224 bytes
/// plus the 16-byte AEAD tag
/// (third_party/boringssl/src/ssl/encrypted_client_hello.cc:730-785).
const ECH_GREASE_PAYLOAD_LENGTHS: [u64; 4] = [144, 176, 208, 240];

/// Replaces the randomly chosen ECH GREASE length, and the record and
/// handshake lengths that depend on it, with values that are constant per
/// client. Comparing raw observed length sets would fail spuriously whenever
/// one side's samples happened to miss a length bucket.
fn stabilize_lengths(fields: &mut BTreeMap<String, Value>) -> Result<()> {
    let Some(payload) = fields
        .get("ext.fe0d")
        .and_then(|ech| ech.get("payload_length"))
        .and_then(Value::as_u64)
    else {
        return Ok(());
    };
    if !ECH_GREASE_PAYLOAD_LENGTHS.contains(&payload) {
        return Err(format!("unexpected ECH GREASE payload length {payload}").into());
    }
    fields.insert("ext.fe0d".into(), {
        let mut ech = fields["ext.fe0d"].clone();
        ech["payload_length"] = json!("one of 144, 176, 208, 240");
        ech
    });
    let handshake = fields
        .get("handshake_length")
        .and_then(Value::as_u64)
        .ok_or("missing handshake length")?;
    fields.insert(
        "handshake_length".into(),
        json!({ "excluding_ech_grease_payload": handshake - payload }),
    );
    if let Some(records) = fields.get_mut("records").and_then(Value::as_array_mut)
        && let [record] = records.as_mut_slice()
        && let Some(length) = record.get(1).and_then(Value::as_u64)
    {
        record[1] = json!({ "excluding_ech_grease_payload": length - payload });
    }
    Ok(())
}

impl Samples {
    fn insert(&mut self, wire: Vec<u8>) -> Result<()> {
        let Hello { mut fields, order } = hello::parse(&wire)?;
        stabilize_lengths(&mut fields)?;
        for (key, value) in &fields {
            self.values
                .entry(key.clone())
                .or_default()
                .insert(value.to_string());
        }
        self.values
            .entry("normalized flight".into())
            .or_default()
            .insert(serde_json::to_string(&fields)?);
        self.orders.insert(order.clone());
        self.records.push(
            json!({"wire_hex": hex::encode(wire), "extension_order": order, "normalized": fields}),
        );
        Ok(())
    }
}

/// One ClientHello field whose observed values differ between the clients.
#[derive(Debug)]
pub struct HelloMismatch {
    /// Field name, as in `clienthello.json`.
    pub field: String,
    /// Values the official client produced.
    pub official: Vec<String>,
    /// Values Rivulet produced.
    pub rivulet: Vec<String>,
}

/// The result of comparing `n` ClientHellos from each client.
#[derive(Debug)]
pub struct HelloOutcome {
    /// Normalized fields compared (extension order counted separately).
    pub compared: usize,
    /// Fields that differ.
    pub mismatches: Vec<HelloMismatch>,
    /// JA4 fingerprints of the official client and Rivulet.
    pub ja4: [Vec<String>; 2],
    /// Distinct extension orders seen from each client.
    pub orders: [usize; 2],
}

fn values(samples: &Samples, key: &str) -> Vec<String> {
    samples
        .values
        .get(key)
        .map(|v| v.iter().cloned().collect())
        .unwrap_or_default()
}

/// Captures `n` first flights from the selected official client and from
/// Rivulet and compares them field by field.
pub async fn compare_hellos(n: usize) -> Result<HelloOutcome> {
    compare_hellos_for(n, HelloClient::Raw).await
}

#[derive(Clone, Copy)]
enum HelloClient {
    Raw,
    Vless,
    Reality,
}

impl HelloClient {
    fn name(self) -> &'static str {
        match self {
            Self::Raw => "clienthello",
            Self::Vless => "clienthello-vless",
            Self::Reality => "clienthello-reality",
        }
    }
}

async fn compare_hellos_for(n: usize, mode: HelloClient) -> Result<HelloOutcome> {
    let profile = ChromeProfile::v154();
    let client = ClientConfig::builder(profile).build()?;
    let mut official = Samples::default();
    let mut rivulet = Samples::default();
    for _ in 0..n {
        official.insert(capture::naive().await?)?;
        let wire = tokio::time::timeout(Duration::from_secs(10), async {
            match mode {
                HelloClient::Raw => capture::rivulet(&client).await,
                HelloClient::Vless => {
                    vless::client_hello(json!({
                        "tls": {"enabled": true, "server_name": transport::SERVER_NAME}
                    }))
                    .await
                }
                HelloClient::Reality => reality::client_hello().await,
            }
        })
        .await??;
        rivulet.insert(wire)?;
    }
    let mut mismatches = vec![];
    let shuffled = official.orders.len() > 1;
    if (rivulet.orders.len() > 1) != shuffled || (!shuffled && official.orders != rivulet.orders) {
        let orders = |s: &Samples| s.orders.iter().map(|o| o.join(",")).collect();
        mismatches.push(HelloMismatch {
            field: "extension order".into(),
            official: orders(&official),
            rivulet: orders(&rivulet),
        });
    }
    let keys: BTreeSet<_> = official
        .values
        .keys()
        .chain(rivulet.values.keys())
        .collect();
    for key in &keys {
        if official.values.get(*key) != rivulet.values.get(*key) {
            mismatches.push(HelloMismatch {
                field: (*key).clone(),
                official: values(&official, key),
                rivulet: values(&rivulet, key),
            });
        }
    }
    let path = "target/agent/conformance";
    fs::create_dir_all(path)?;
    let names: Vec<_> = mismatches.iter().map(|m| m.field.as_str()).collect();
    let report = json!({"tag":profile.upstream_tag(),"official_tag":fetch::official_tag(),
        "samples_per_client":n,"mismatches":names,
        "official":official.records,"rivulet":rivulet.records});
    let mut output = tempfile::NamedTempFile::new_in(path)?;
    serde_json::to_writer_pretty(&mut output, &report)?;
    output.persist(format!("{path}/{}.json", mode.name()))?;
    Ok(HelloOutcome {
        compared: keys.len(),
        mismatches,
        ja4: [values(&official, "JA4"), values(&rivulet, "JA4")],
        orders: [official.orders.len(), rivulet.orders.len()],
    })
}

async fn compare(n: usize, mode: HelloClient) -> Result<()> {
    let outcome = compare_hellos_for(n, mode).await?;
    println!("{}", mode.name());
    println!("Field                 Official naive    Rivulet");
    println!("Connections           {n:<18}{n}");
    println!(
        "Extension orders      {:<18}{}",
        outcome.orders[0], outcome.orders[1]
    );
    for (name, ja4) in ["Official JA4", "Rivulet JA4"].iter().zip(&outcome.ja4) {
        println!("{name:<22}{}", ja4.join(", "));
    }
    println!(
        "Compared {} normalized fields and extension order; {} mismatches.",
        outcome.compared,
        outcome.mismatches.len()
    );
    if !outcome.mismatches.is_empty() {
        let names: Vec<_> = outcome
            .mismatches
            .iter()
            .map(|m| m.field.as_str())
            .collect();
        return Err(format!("fields differ: {}", names.join(", ")).into());
    }
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    match args.as_slice() {
        [cmd, rest @ ..] if cmd == "ruleset" => ruleset::run(rest),
        [cmd, cases @ ..] if cmd == "h2" => h2::run(cases).await,
        [cmd, kind] if cmd == "fetch" && kind == "tailscale" => fetch::tailscale(false),
        [cmd, kind] if cmd == "fetch" && kind == "tunnels" => fetch::tunnels(),
        [cmd, kind] if cmd == "fetch" && kind == "clients" => fetch::clients(),
        [cmd, kind] if cmd == "fetch" && kind == "v2ray" => fetch::v2ray(),
        [cmd] if cmd == "fetch" => fetch::fetch(),
        [cmd, rest @ ..] if cmd == "upstream" => upstream::run(rest).await,
        [cmd] if cmd == "sites" => sites::run(),
        [cmd, servers @ ..] if cmd == "interop" => interop::run(servers).await,
        [cmd, cases @ ..] if cmd == "snell" => snell::run(cases).await,
        [cmd, servers @ ..] if cmd == "anytls" => anytls::run(servers).await,
        [cmd, cases @ ..] if cmd == "transport" => transport::run(cases).await,
        [cmd, rest @ ..] if cmd == "websocket" => websocket::run(rest).await,
        [cmd, servers @ ..] if cmd == "shadowsocks" => shadowsocks::run(servers).await,
        [cmd] if cmd == "trojan" => trojan::run().await,
        [cmd, cases @ ..] if cmd == "tunnels" => tunnels::run(cases).await,
        [cmd] if cmd == "tuic" => tuic::run().await,
        [cmd] if cmd == "vmess" => vmess::run().await,
        [cmd, kind] if cmd == "vmess" && kind == "long" => vmess::long().await,
        [cmd, servers @ ..] if cmd == "vless" => vless::run(servers).await,
        [cmd, cases @ ..] if cmd == "hysteria2" => hysteria2::run(cases).await,
        [cmd, cases @ ..] if cmd == "vision" => vision::run(cases).await,
        [cmd, cases @ ..] if cmd == "reality" => reality::run(cases).await,
        [cmd] if cmd == "clienthello" => compare(32, HelloClient::Raw).await,
        [cmd, flag] if cmd == "clienthello" && flag == "--vless" => compare(32, HelloClient::Vless).await,
        [cmd, flag] if cmd == "clienthello" && flag == "--reality" => compare(32, HelloClient::Reality).await,
        [cmd, flag] if cmd == "clienthello" && flag == "--quic" => quic_hello::run(32).await,
        [cmd, flag, n] if cmd == "clienthello" && flag == "--samples" => {
            let n = n.parse()?;
            if n < 20 {
                return Err("at least 20 samples required".into());
            }
            compare(n, HelloClient::Raw).await
        }
        _ => Err("usage: rivulet-conformance fetch [tailscale|tunnels|clients|v2ray] | clienthello [--samples N | --vless | --reality | --quic] | ruleset [FILE HOST ...] | h2 [--client official|rivulet|both] [CASE ...] | h2 compare OFFICIAL_DIR RIVULET_DIR | interop [caddy|sing-box|sing-box-h3 ...] | snell [v5|v6-default|v6-unshaped|v6-unsafe-raw ...] | anytls [sing-box|official ...] | anytls observe [sing-box|official] [basic|read-first|stall|slow|idle|idle-late ...] | shadowsocks [ssserver|sing-box ...] | reality [CASE ...] | trojan | tuic | tunnels [CASE ...] | vmess [long] | vless [xray|sing-box ...] | hysteria2 [CASE ...] | vision [CASE ...] | transport [SCENARIO ...] | websocket [--chrome PATH] | upstream check | upstream compare [--base TAG] [--quick] [--samples N] [--allow-unverified] [TAG] | upstream report DIR | upstream update [TAG] | sites".into()),
    }
}
