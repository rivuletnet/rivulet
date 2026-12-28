//! TCP and fragmented UDP through a running Rivulet daemon and Hysteria server.
mod support;

#[path = "../../tools/conformance/src/hysteria2/fixture.rs"]
mod fixture;
#[path = "../../tools/conformance/src/interop/server.rs"]
mod server;
#[path = "../../tools/conformance/src/h2/trust.rs"]
mod trust;

use serde_json::json;
use std::path::Path;
use support::{FixtureConfig, echo_server, pattern, roundtrip, socks5, socks5_udp, udp_echo};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[tokio::test]
#[ignore = "requires the pinned Hysteria server from rivulet-conformance hysteria2"]
async fn hysteria2_tcp_and_fragmented_udp() -> Result<()> {
    let root = Path::new(&std::env::var_os("CARGO_MANIFEST_DIR").expect("run by cargo")).join("..");
    let binary = root.join("target/conformance/fixtures/hysteria");
    let dir = tempfile::tempdir()?;
    trust::server(dir.path())?;
    let address = server::free_udp_address().await?;
    let _server = server::spawn(
        &binary,
        dir.path(),
        "server",
        "server up and running",
        fixture::official_config(address, dir.path()),
    )
    .await?;

    let daemon = FixtureConfig {
        device: json!({"proxy":{"name":"mixed","port":0}}),
        profile: json!({
            "nodes": [{
                "type": "hysteria2", "name":"hy2","server":address.to_string(),
                "password": fixture::PASSWORD,
                "tls": {"server_name": "naive.test", "certificate_path": dir.path().join("ca.pem")}
            }],
            "final":"hy2"
        }),
    }
    .start();
    let proxy = daemon.listen_addr("mixed");
    let mut tcp = socks5(proxy, echo_server()).map_err(|code| format!("SOCKS CONNECT: {code}"))?;
    // The official server may close both directions as soon as it sees FIN.
    roundtrip(&mut tcp, &pattern(1 << 18));

    let echo = udp_echo();
    let payload = pattern(4000);
    let reply = socks5_udp(proxy, "127.0.0.1", echo.port(), &payload)
        .map_err(|e| format!("SOCKS UDP through Hysteria2: {e}; {}", daemon.log()))?;
    assert_eq!(reply, payload);
    Ok(())
}
