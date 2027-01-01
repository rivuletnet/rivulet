//! Opt-in Linux VM check of the common v2 subset, independent of the benchmark fixtures.
//! cargo build --locked -p rivulet-cli --bin rivulet
//! cargo test --locked -p rivulet-ruler --bin rivulet-ruler \
//!   --config 'target."cfg(all())".runner="sudo -n --preserve-env=CARGO_TARGET_DIR"' \
//!   tsubasa::interop -- --ignored --nocapture
//! For a preverified RIVULET_TSUBASA_SERVER, run only --exact tsubasa::interop::candidate_server
//! with --ignored --nocapture and require the TSUBASA_INTEROP_OK line as well as exit status 0.
use super::*;
use crate::{
    adapter::Rivulet,
    driver::{self, Via},
    resilience::netns::sh,
    server::wait_listening,
    socks,
    target::Target,
    tunnet::{NODE, Net},
    udp,
    wire::Op,
};
use std::{error::Error, net::SocketAddr};
use tokio::{net::TcpStream, time::timeout};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn client() -> Result<Rivulet> {
    let root = util::workspace_root();
    let target = std::env::var_os("CARGO_TARGET_DIR").unwrap_or_else(|| "target".into());
    let client = Rivulet::new(&root, Some(root.join(target).join("debug/rivulet")), false)?;
    eprintln!(
        "{} sha256 {}",
        client.program().version,
        client.program().sha256
    );
    Ok(client)
}

#[test]
#[ignore = "downloads pinned Tsubasa releases and needs Linux root and TUN in a disposable VM"]
fn official_servers() -> Result<()> {
    // GitHub release asset digests, also in each release's SHA256SUMS-<version>.
    let releases = [
        (VERSION, SERVER_AMD64, SERVER_ARM64),
        (
            "314.67",
            "a439c6a53f8eefae12d12689581eded398e61914ad8ba9dae3129459c531b96b",
            "e234823b2472107fb69ce969772b3f3ed025d541894e75b3ca8e6bb338da4d82",
        ),
        (
            "314.72",
            "bcc472dbf219d10934611d89e6c391d8be172ca5b1e88cf2ae5b0167898cba02",
            "e8f24b5ca67adb77c8077b4b294d94bb2d01314bb66eb0179b3b001b8f555644",
        ),
    ];
    let client = client()?;
    for (version, amd64, arm64) in releases {
        let (arch, hash) = match std::env::consts::ARCH {
            "x86_64" => ("amd64", amd64),
            "aarch64" => ("arm64", arm64),
            _ => return Err("requires Linux amd64 or arm64".into()),
        };
        let dir = tempfile::tempdir()?;
        let url = format!(
            "https://github.com/AFK-in-RL/tsubasa/releases/download/v{version}/tsubasa-{version}-linux-{arch}.tar.gz"
        );
        let path = fetch::install(dir.path(), "tsubasa-tun", &url, hash)?;
        eprintln!("verified {url} sha256 {hash}");
        matrix(&path, &client, &format!("v{version}"))?;
    }
    Ok(())
}

#[test]
#[ignore = "needs a verified RIVULET_TSUBASA_SERVER, Linux root and TUN in a disposable VM"]
fn candidate_server() -> Result<()> {
    let Some(path) = std::env::var_os("RIVULET_TSUBASA_SERVER") else {
        // The original --ignored tsubasa::interop invocation runs only pinned releases.
        eprintln!("skipping candidate: RIVULET_TSUBASA_SERVER is unset");
        return Ok(());
    };
    let path = Path::new(&path);
    if !path.is_absolute() || !path.is_file() {
        return Err("RIVULET_TSUBASA_SERVER must be an absolute path to a file".into());
    }
    let cases = matrix(path, &client()?, "candidate")?;
    println!("\nTSUBASA_INTEROP_OK cases={cases}");
    Ok(())
}

fn matrix(path: &Path, client: &Rivulet, label: &str) -> Result<usize> {
    let mut cases = 0;
    for streams in [false, true] {
        for setting in [None, Some(false), Some(true)] {
            eprintln!("{label} server streams={streams}, client streams={setting:?}");
            let work = tempfile::tempdir()?;
            if let Err(error) = check(path, client, streams, setting, work.path()) {
                for name in ["server.log", "client.log"] {
                    if let Ok(log) = fs::read_to_string(work.path().join(name)) {
                        eprintln!("{name}: {log}");
                    }
                }
                return Err(error);
            }
            cases += 1;
        }
    }
    Ok(cases)
}

fn check(
    path: &Path,
    client: &Rivulet,
    streams: bool,
    setting: Option<bool>,
    work: &Path,
) -> Result<()> {
    let net = Net::build(1)?;
    // A direct UDP socket must not reach the echo target over the veth.
    sh(
        "ip",
        &[
            "-n",
            &net.clients[0].name,
            "route",
            "add",
            "unreachable",
            &TARGET.to_string(),
        ],
    )?;
    let log = work.join("server.log");
    let protocol = if streams {
        Protocol::TsubasaStreams
    } else {
        Protocol::Tsubasa
    };
    let server_dir = tempfile::tempdir()?;
    let mut server = net
        .server
        .run(|| start(path, protocol, &[], &log, server_dir, NODE))??;
    server.upstream.client_address = Some(client_address(0)?);
    let listen = SocketAddr::from((Ipv4Addr::LOCALHOST, 1080));
    let command = client.command(
        &Route::Proxy { protocol },
        Some(&server.upstream),
        Inbound::Socks(listen),
        work,
    )?;
    let file = work.join("rivulet.json");
    let mut config: serde_json::Value = serde_json::from_slice(&fs::read(&file)?)?;
    let node = config["nodes"][0].as_object_mut().unwrap();
    if let Some(value) = setting {
        node.insert("streams".into(), value.into());
    } else {
        node.remove("streams");
    }
    fs::write(file, serde_json::to_vec(&config)?)?;

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let _guard = runtime.enter();
    let expect_streams = streams && setting != Some(false);
    let target = net.server.run(|| Target::tsubasa(1, expect_streams))??;
    let datagrams = net
        .server
        .run(|| target.udp_socket())?
        .map_err(String::from)?;
    let log = work.join("client.log");
    net.clients[0].run(|| -> Result<()> {
        let mut child = LoggedChild::spawn(command, &[], &log)?;
        wait_listening(&mut child.0, listen, "rivulet", &log)?;
        // All SOCKS driver sockets are created on this thread in the client namespace.
        let probe = async {
            if !streams && setting == Some(true) {
                let mut connection = TcpStream::connect(listen).await?;
                // Only Rivulet's Unsupported reply counts, never a timeout or generic failure.
                return match socks::connect(&mut connection, target.addr(0)).await {
                    Err(e) if e.to_string() == "SOCKS5 command 1 failed with code 7" => {
                        eprintln!("required streams rejected: {e}");
                        Ok(())
                    }
                    Err(e) => Err(e.into()),
                    Ok(()) => Err("required streams silently fell back to packets".into()),
                };
            }
            let via = Via::Socks(listen, None);
            for op in [Op::Upload, Op::BurstDownload] {
                let transfer = driver::transfer(&via, &target, op, 2, 131_073, 67, || Ok(()))
                    .await
                    .map_err(String::from)?;
                eprintln!("{op:?} verified {} bytes", transfer.bytes);
            }
            udp::round_trips(&via, datagrams, None, 0, 16, 67)
                .await
                .map_err(String::from)?;
            eprintln!("verified 16 UDP echoes");
            Ok(())
        };
        runtime.block_on(timeout(Duration::from_secs(30), probe))?
    })?
}
