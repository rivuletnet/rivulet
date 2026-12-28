pub(crate) mod compare;
mod driver;
mod frame;
pub(crate) mod rivulet;
mod session;
pub(crate) mod trust;

use crate::{Result, fetch};
use frame::Frame;
use rivulet_tls::{ChromeProfile, ServerConfig};
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    fs::{self, File},
    io::{BufWriter, Write},
    net::SocketAddr,
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};
use tokio::{
    net::TcpListener,
    task::{JoinSet, LocalSet},
    time::{Instant, timeout},
};

const LOOPBACK: &str = "127.0.0.1:0";
const OUTPUT: &str = "target/agent/conformance/h2";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Case {
    Single,
    Declined,
    Both,
    Invalid,
    Legacy,
    Absent,
    Concurrent,
    Goaway,
    Bulk,
    Idle,
    Dormant,
}
impl Case {
    const ALL: [Self; 11] = [
        Self::Idle,
        Self::Dormant,
        Self::Single,
        Self::Declined,
        Self::Both,
        Self::Invalid,
        Self::Legacy,
        Self::Absent,
        Self::Concurrent,
        Self::Goaway,
        Self::Bulk,
    ];
    fn reply(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::Legacy => &[("padding", "x")],
            Self::Absent => &[],
            Self::Declined => &[("padding-type-reply", "0")],
            Self::Both => &[("padding", "x"), ("padding-type-reply", "0")],
            Self::Invalid => &[("padding-type-reply", "2")],
            _ => &[("padding-type-reply", "1")],
        }
    }
    fn padded(self) -> bool {
        !matches!(
            self,
            Self::Absent | Self::Declined | Self::Both | Self::Invalid
        )
    }
}

struct Trace {
    start: Instant,
    writer: RefCell<BufWriter<File>>,
    frames: Cell<usize>,
    connects: Cell<usize>,
    replied: Cell<bool>,
    sent_goaway: Cell<bool>,
}

impl Trace {
    fn event(&self, connection: u32, mut value: Value) -> Result<()> {
        value["us"] = json!(self.start.elapsed().as_micros() as u64);
        value["connection"] = json!(connection);
        let mut w = self.writer.borrow_mut();
        serde_json::to_writer(&mut *w, &value)?;
        writeln!(w)?;
        Ok(())
    }
    fn frame(&self, connection: u32, direction: &str, f: &Frame, detail: Value) -> Result<()> {
        self.frames.set(self.frames.get() + 1);
        if direction == "server" {
            // CONNECT replies keep the stream open. Preamble replies carry FIN.
            if f.kind == frame::HEADERS && f.flags == 4 {
                self.replied.set(true);
            }
            if f.kind == frame::GOAWAY {
                self.sent_goaway.set(true);
            }
        }
        if detail["headers"]
            .as_array()
            .is_some_and(|fields| fields.first() == Some(&json!([":method", "CONNECT"])))
        {
            self.connects.set(self.connects.get() + 1);
        }
        self.event(
            connection,
            json!({
                "direction": direction,
                "type": f.kind,
                "flags": f.flags,
                "stream": f.stream(),
                "length": f.payload.len(),
                "wire_hex": hex::encode(f.wire()?),
                "detail": detail
            }),
        )
    }
}

/// The client implementation under test.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Implementation {
    /// The pinned official naive binary.
    Official,
    /// Our outbound, in-process.
    Rivulet,
}

impl Implementation {
    fn name(self) -> &'static str {
        match self {
            Self::Official => "official",
            Self::Rivulet => "rivulet",
        }
    }
}

/// A launched client.
pub enum Client {
    /// The official process.
    Official(tokio::process::Child),
    /// Our in-process client.
    Rivulet(rivulet::Client),
}

impl Client {
    /// Fails if the official process exited early.
    pub fn check(&mut self) -> Result<()> {
        if let Self::Official(child) = self
            && let Some(status) = child.try_wait()?
        {
            return Err(format!("naive exited: {status}").into());
        }
        Ok(())
    }

    async fn stop(self) -> Result<()> {
        match self {
            Self::Official(mut child) => child.kill().await?,
            Self::Rivulet(client) => client.stop(),
        }
        Ok(())
    }
}

async fn trial(
    implementation: Implementation,
    case: Case,
    repeat: usize,
    config: ServerConfig,
    ca: &Path,
    echo: SocketAddr,
    output: &Path,
) -> Result<()> {
    let name = format!("{case:?}-{repeat}").to_lowercase();
    let trace = Rc::new(Trace {
        start: Instant::now(),
        writer: RefCell::new(BufWriter::new(File::create(
            output.join(format!("{name}.jsonl")),
        )?)),
        frames: Default::default(),
        connects: Default::default(),
        replied: Cell::new(false),
        sent_goaway: Cell::new(false),
    });
    let listener = TcpListener::bind(LOOPBACK).await?;
    let home = tempfile::tempdir()?;
    let (mut child, socks) = match implementation {
        Implementation::Official => {
            let (child, socks) = driver::launch(home.path(), ca, listener.local_addr()?).await?;
            (Client::Official(child), socks)
        }
        Implementation::Rivulet => {
            let (client, socks) = rivulet::launch(ca, listener.local_addr()?).await?;
            (Client::Rivulet(client), socks)
        }
    };
    trace.event(
        0,
        json!({
            "case": name,
            "client": implementation.name(),
            "upstream": match implementation { Implementation::Official => fetch::official_tag(), Implementation::Rivulet => ChromeProfile::v154().upstream_tag().to_owned() },
            "echo": echo.to_string()
        }),
    )?;
    let mut connections = JoinSet::new();
    let mut total = 0;
    {
        let drive = timeout(
            Duration::from_secs(if case == Case::Dormant { 800 } else { 120 }),
            driver::exercise(&mut child, socks, echo, case, &trace),
        );
        tokio::pin!(drive);
        loop {
            tokio::select! {
                result = &mut drive => {
                    result.map_err(|_|format!("{name}: workload timed out"))??;
                    break;
                }
                Some(result) = connections.join_next() => result??,
                peer = listener.accept() => {
                    total += 1;
                    connections.spawn_local(session::capture(
                        config.clone(), peer?.0, total, trace.clone(), case, echo,
                    ));
                }
            }
        }
    }
    if case == Case::Dormant {
        // The application socket and the pooled TLS session close separately.
        // Keep the process alive through the following one-minute cleanup tick.
        timeout(Duration::from_secs(75), async {
            while let Some(result) = connections.join_next().await {
                result??;
            }
            Ok::<_, Box<dyn std::error::Error>>(())
        })
        .await
        .map_err(|_| "idle TLS session did not close")??;
    }
    trace.event(0, json!({"event":"driver_stop"}))?;
    child.stop().await?;
    while let Some(r) = connections.join_next().await {
        r??;
    }
    trace.writer.borrow_mut().flush()?;
    if !trace.replied.get() || (case == Case::Goaway && !trace.sent_goaway.get()) {
        return Err(
            format!("{name}: workload ended before the configured response was sent").into(),
        );
    }
    println!(
        "{}/{name}: {total} TLS connections, {} CONNECT requests, {} frames, {}",
        implementation.name(),
        trace.connects.get(),
        trace.frames.get(),
        if case == Case::Invalid {
            "invalid reply rejected"
        } else {
            "echo verified"
        }
    );
    Ok(())
}

async fn serve_echo(listener: TcpListener) -> Result<()> {
    loop {
        let (mut peer, _) = listener.accept().await?;
        peer.set_nodelay(true)?;
        tokio::task::spawn_local(async move {
            let (mut read, mut write) = peer.split();
            tokio::io::copy(&mut read, &mut write).await
        });
    }
}

async fn collect(implementations: &[Implementation], cases: &[Case]) -> Result<PathBuf> {
    if implementations.contains(&Implementation::Official) {
        if !cfg!(target_os = "linux") {
            return Err("run the official client inside the Linux capture VM".into());
        }
        if !fetch::official_naive().is_file() {
            return Err("missing verified fixture; run fetch first".into());
        }
    }
    fs::create_dir_all(OUTPUT)?;
    let output = tempfile::Builder::new()
        .prefix("capture-")
        .tempdir_in(OUTPUT)?
        .keep();
    println!("Recording to {}", output.display());
    let temp = tempfile::tempdir()?;
    let config = trust::server(temp.path())?;
    let echo = TcpListener::bind(LOOPBACK).await?;
    let addr = echo.local_addr()?;
    let trials = async {
        let mut idle = JoinSet::new();
        for &implementation in implementations {
            let dir = output.join(implementation.name());
            fs::create_dir_all(&dir)?;
            for &case in cases {
                for repeat in 1..=3 {
                    let (config, ca, dir) =
                        (config.clone(), temp.path().join("ca.pem"), dir.clone());
                    let capture = async move {
                        trial(implementation, case, repeat, config, &ca, addr, &dir).await
                    };
                    if matches!(case, Case::Idle | Case::Dormant) {
                        idle.spawn_local(capture);
                    } else {
                        capture.await?;
                    }
                }
            }
        }
        while let Some(r) = idle.join_next().await {
            r??;
        }
        Ok::<_, Box<dyn std::error::Error>>(())
    };
    tokio::select! {
        result = serve_echo(echo) => result?,
        result = trials => result?,
    }
    Ok(output)
}

fn parse_cases(names: &[String]) -> Result<Vec<Case>> {
    let cases = if names.is_empty() {
        Case::ALL.to_vec()
    } else {
        names
            .iter()
            .map(|name| {
                Case::ALL
                    .into_iter()
                    .find(|case| name.eq_ignore_ascii_case(&format!("{case:?}")))
                    .ok_or_else(|| {
                        format!(
                            "unknown capture scenario {name}; choose from {:?}",
                            Case::ALL
                        )
                    })
            })
            .collect::<std::result::Result<Vec<_>, _>>()?
    };
    let mut unique = Vec::new();
    for case in cases {
        if !unique.contains(&case) {
            unique.push(case);
        }
    }
    Ok(unique)
}

fn unknown_client(name: &str) -> Box<dyn std::error::Error> {
    format!("unknown client {name}; choose official, rivulet or both").into()
}

/// One group of scenarios recorded with both clients.
pub struct GroupOutcome {
    /// Scenario names.
    pub cases: Vec<String>,
    /// The comparison, or why recording failed.
    pub result: std::result::Result<compare::Outcome, String>,
}

/// Records every scenario (without the idle ones when `quick`) with the
/// selected official client and ours, and compares them. Each scenario is
/// recorded separately, so that one the official client cannot complete
/// is reported instead of ending the run; the two idle scenarios share a
/// recording because each takes many minutes.
pub async fn against_official(quick: bool) -> Vec<GroupOutcome> {
    let mut groups: Vec<Vec<Case>> = vec![];
    if !quick {
        groups.push(vec![Case::Idle, Case::Dormant]);
    }
    groups.extend(
        Case::ALL
            .into_iter()
            .filter(|case| !matches!(case, Case::Idle | Case::Dormant))
            .map(|case| vec![case]),
    );
    let mut outcomes = vec![];
    for cases in groups {
        let result = LocalSet::new()
            .run_until(collect(
                &[Implementation::Official, Implementation::Rivulet],
                &cases,
            ))
            .await
            .and_then(|output| compare::diff(&output.join("official"), &output.join("rivulet")))
            .map_err(|e| e.to_string());
        outcomes.push(GroupOutcome {
            cases: cases
                .iter()
                .map(|c| format!("{c:?}").to_lowercase())
                .collect(),
            result,
        });
    }
    outcomes
}

/// `h2 [--client official|rivulet|both] [CASES]` records scenarios; with
/// `both` the recordings are compared. `h2 compare OFFICIAL RIVULET`
/// compares two recording directories. A mismatch exits nonzero.
pub async fn run(args: &[String]) -> Result<()> {
    if let [cmd, official, ours] = args
        && cmd == "compare"
    {
        return compare::run(Path::new(official), Path::new(ours));
    }
    let (implementations, names) = match args {
        [flag, client, rest @ ..] if flag == "--client" => {
            let implementations = match client.as_str() {
                "official" => vec![Implementation::Official],
                "rivulet" => vec![Implementation::Rivulet],
                "both" => vec![Implementation::Official, Implementation::Rivulet],
                other => return Err(unknown_client(other)),
            };
            (implementations, rest)
        }
        rest => (vec![Implementation::Official], rest),
    };
    let cases = parse_cases(names)?;
    let output = LocalSet::new()
        .run_until(collect(&implementations, &cases))
        .await?;
    if implementations.len() == 2 {
        compare::run(&output.join("official"), &output.join("rivulet"))?;
    }
    Ok(())
}
