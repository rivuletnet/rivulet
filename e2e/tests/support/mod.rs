//! Shared harness: a daemon process in temporary directories, loopback
//! servers, and minimal SOCKS5 and HTTP proxy clients.
#![allow(dead_code)]
pub mod naive;
#[cfg(target_os = "linux")]
pub mod netns;
pub mod program;
#[allow(unused_imports)]
pub use rustix::process::Signal;
use rustix::process::{Pid, kill_process};
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket},
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Output, Stdio},
    thread,
    time::{Duration, Instant},
};
use tempfile::TempDir;

/// The command under test.
pub const BIN: &str = env!("CARGO_BIN_EXE_rivulet-e2e");
/// Upper bound for anything the tests wait for.
pub const WAIT: Duration = Duration::from_secs(10);

/// Polls `condition` until it holds, panicking with `what` after [`WAIT`].
pub fn wait_until(what: &str, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + WAIT;
    while !condition() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(20));
    }
}

/// Temporary directory short enough for a Unix socket path inside it.
fn short_tempdir() -> TempDir {
    let default = std::env::temp_dir();
    // sockaddr_un holds 104 bytes on macOS; leave room for "/run/control.sock".
    let base = if default.as_os_str().len() + 40 < 100 {
        default
    } else {
        PathBuf::from("/tmp")
    };
    tempfile::Builder::new()
        .prefix("rv")
        .tempdir_in(base)
        .unwrap()
}

/// A `rivulet run` process with every directory in a private temporary directory.
pub struct Daemon {
    pub dir: TempDir,
    child: Option<Child>,
}

/// Portable configuration and the separate machine settings for a test instance.
#[derive(Clone)]
pub struct FixtureConfig {
    pub profile: Value,
    pub device: Value,
}

impl FixtureConfig {
    pub fn directory(&self) -> TempDir {
        let dir = short_tempdir();
        let state = dir.path().join("state");
        fs::create_dir_all(&state).unwrap();
        fs::write(state.join("device.jsonc"), self.device.to_string()).unwrap();
        dir
    }
    pub fn spawn(&self, extra: &[&str]) -> Daemon {
        Daemon::spawn_in(self.directory(), &self.profile.to_string(), extra)
    }
    /// Like [`FixtureConfig::spawn`], with the files the configuration names
    /// already next to it: the daemon reads them as soon as it runs.
    pub fn spawn_with_files(&self, files: &[(&str, &str)]) -> Daemon {
        let dir = self.directory();
        let config = dir.path().join("config");
        fs::create_dir_all(&config).unwrap();
        for (name, content) in files {
            fs::write(config.join(name), content).unwrap();
        }
        Daemon::spawn_in(dir, &self.profile.to_string(), &[])
    }
    pub fn start_with(&self, extra: &[&str]) -> Daemon {
        let mut daemon = self.spawn(extra);
        daemon.wait_ready();
        daemon
    }
    pub fn supervise(&self, extra: &[&str]) -> Daemon {
        Daemon::spawn_command(
            self.directory(),
            &self.profile.to_string(),
            "supervise",
            extra,
        )
    }

    /// Starts `rivulet run` with extra environment variables and waits
    /// until its control socket answers.
    pub fn start_env(&self, env: &[(&str, &str)]) -> Daemon {
        let env: Vec<(String, String)> = env
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let mut daemon = Daemon::spawn_wrapped(
            self.directory(),
            &self.profile.to_string(),
            "run",
            &[],
            |mut c| {
                c.envs(env);
                c
            },
        );
        daemon.wait_ready();
        daemon
    }
    pub fn start(&self) -> Daemon {
        self.start_with(&[])
    }
}

/// The configuration in a reply of `config.get` that is its only page.
pub fn config_view(page: &Value) -> Value {
    assert!(page["next"].is_null(), "{page}");
    serde_json::from_str(page["text"].as_str().unwrap()).unwrap()
}

impl Daemon {
    /// The directories for a process that something else starts, such as
    /// systemd.
    pub fn elsewhere(config: &FixtureConfig) -> Self {
        let daemon = Self {
            dir: config.directory(),
            child: None,
        };
        fs::create_dir_all(daemon.path("config")).unwrap();
        daemon.write_config(&config.profile);
        daemon
    }
    /// Writes `config` as the default configuration file and starts the
    /// daemon with `extra` arguments to `run`, without waiting for it.
    pub fn spawn(config: &str, extra: &[&str]) -> Self {
        Self::spawn_in(short_tempdir(), config, extra)
    }
    /// Like [`Daemon::spawn`], in an existing directory.
    pub fn spawn_in(dir: TempDir, config: &str, extra: &[&str]) -> Self {
        Self::spawn_command(dir, config, "run", extra)
    }
    /// Like [`Daemon::spawn`], with `rivulet supervise` instead of `run`.
    pub fn spawn_supervisor(config: &str, extra: &[&str]) -> Self {
        Self::spawn_command(short_tempdir(), config, "supervise", extra)
    }
    fn spawn_command(dir: TempDir, config: &str, command: &str, extra: &[&str]) -> Self {
        Self::spawn_wrapped(dir, config, command, extra, |c| c)
    }
    /// Starts `rivulet run` through `wrapper` (a command line that ends by
    /// running the rest of its arguments, such as `unshare ... sh -c
    /// '... exec "$@"' sh`), in a directory prepared by `prepare`, and waits
    /// until its control socket answers.
    pub fn start_wrapped(config: &Value, wrapper: &[String], prepare: impl FnOnce(&Path)) -> Self {
        let dir = short_tempdir();
        prepare(dir.path());
        let mut daemon = Self::spawn_wrapped(dir, &config.to_string(), "run", &[], |inner| {
            let mut outer = Command::new(&wrapper[0]);
            outer
                .args(&wrapper[1..])
                .arg(inner.get_program())
                .args(inner.get_args());
            for (key, value) in inner.get_envs() {
                match value {
                    Some(value) => outer.env(key, value),
                    None => outer.env_remove(key),
                };
            }
            outer
        });
        daemon.wait_ready();
        daemon
    }
    fn spawn_wrapped(
        dir: TempDir,
        config: &str,
        command: &str,
        extra: &[&str],
        wrap: impl FnOnce(Command) -> Command,
    ) -> Self {
        let mut daemon = Self { dir, child: None };
        let socket = daemon.socket();
        std::os::unix::net::SocketAddr::from_pathname(&socket).unwrap_or_else(|err| {
            panic!(
                "test socket {} cannot be used: {err}; use a shorter temporary directory",
                socket.display()
            )
        });
        fs::create_dir_all(daemon.path("config")).unwrap();
        fs::write(daemon.config_file(), config).unwrap();
        let log = fs::File::create(daemon.path("daemon.log")).unwrap();
        let mut inner = daemon.command();
        inner.arg(command).args(extra);
        let child = wrap(inner)
            .env("RIVULET_LOG_LEVEL", "debug")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .unwrap();
        daemon.child = Some(child);
        daemon
    }
    /// Starts `rivulet run` with `extra` again in the same directory, once
    /// the previous process exited, without waiting for it.
    pub fn respawn(&mut self, extra: &[&str]) {
        let child = self.child.as_mut().unwrap();
        assert!(child.try_wait().unwrap().is_some(), "the daemon still runs");
        let log = fs::OpenOptions::new()
            .append(true)
            .open(self.path("daemon.log"))
            .unwrap();
        let mut command = self.command();
        command.arg("run").args(extra);
        let child = command
            .env("RIVULET_LOG_LEVEL", "debug")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .unwrap();
        self.child = Some(child);
    }
    /// Starts the daemon and waits until its control socket answers.
    pub fn start(config: &Value) -> Self {
        Self::start_with(config, &[])
    }
    /// [`Daemon::start`] with extra arguments to `run`.
    pub fn start_with(config: &Value, extra: &[&str]) -> Self {
        let mut daemon = Self::spawn(&config.to_string(), extra);
        daemon.wait_ready();
        daemon
    }
    /// Waits until `rivulet status` succeeds.
    pub fn wait_ready(&mut self) {
        let deadline = Instant::now() + WAIT;
        loop {
            if let Some(status) = self.child.as_mut().unwrap().try_wait().unwrap() {
                let log = self.log();
                panic!("daemon exited with {status}:\n{log}{}", holders(&log));
            }
            if self.cli(&["status"]).status.success() {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "daemon did not become ready:\n{}",
                self.log()
            );
            thread::sleep(Duration::from_millis(20));
        }
    }
    pub fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }
    pub fn config_file(&self) -> PathBuf {
        self.path("config/config.jsonc")
    }
    pub fn socket(&self) -> PathBuf {
        self.path("run/control.sock")
    }
    /// Replaces the default configuration file.
    pub fn write_config(&self, config: &Value) {
        fs::write(self.config_file(), config.to_string()).unwrap();
    }
    /// Writes `config` to `name` in the temporary directory and returns its path.
    pub fn write_file(&self, name: &str, config: &Value) -> PathBuf {
        let path = self.path(name);
        fs::write(&path, config.to_string()).unwrap();
        path
    }
    /// The command with every directory pointing into the temporary directory.
    pub fn command(&self) -> Command {
        let mut command = Command::new(BIN);
        for (flag, dir) in [
            ("--config-dir", "config"),
            ("--state-dir", "state"),
            ("--cache-dir", "cache"),
            ("--runtime-dir", "run"),
        ] {
            command.arg(flag).arg(self.path(dir));
        }
        for var in [
            // Whoever runs the tests is not who the tests say.
            "AI_AGENT",
            "CLAUDECODE",
            "CODEX_THREAD_ID",
            "GEMINI_CLI",
            "RIVULET_SOCKET",
            "RIVULET_CONFIG_DIR",
            "RIVULET_STATE_DIR",
            "RIVULET_CACHE_DIR",
            "RIVULET_RUNTIME_DIR",
            "RIVULET_LOG_LEVEL",
        ] {
            command.env_remove(var);
        }
        command
    }
    /// Runs a client subcommand to completion.
    pub fn cli(&self, args: &[&str]) -> Output {
        self.command().args(args).output().unwrap()
    }
    /// Runs a client subcommand that must succeed and returns its standard output.
    pub fn ok(&self, args: &[&str]) -> String {
        let out = self.cli(args);
        assert!(
            out.status.success(),
            "rivulet {args:?} failed: {}\n{}",
            String::from_utf8_lossy(&out.stderr),
            String::from_utf8_lossy(&out.stdout)
        );
        String::from_utf8(out.stdout).unwrap()
    }
    /// Runs a client subcommand with `--json` and returns the result.
    pub fn json(&self, args: &[&str]) -> Value {
        let mut all = vec!["--json"];
        all.extend_from_slice(args);
        serde_json::from_str(&self.ok(&all)).unwrap()
    }
    /// Calls a control method directly over the socket and returns its
    /// result, for methods without a subcommand.
    pub fn rpc(&self, method: &str, params: Value) -> Value {
        use std::os::unix::net::UnixStream;
        let mut socket = UnixStream::connect(self.socket()).unwrap();
        socket.set_read_timeout(Some(WAIT)).unwrap();
        let request = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        writeln!(socket, "{request}").unwrap();
        let mut line = String::new();
        io::BufRead::read_line(&mut io::BufReader::new(socket), &mut line).unwrap();
        let reply: Value = serde_json::from_str(&line).unwrap();
        assert!(reply.get("error").is_none(), "{method}: {reply}");
        reply["result"].clone()
    }
    /// The configuration in effect, from a page of `config.get`: those of the
    /// tests fit in one.
    pub fn config(&self) -> Value {
        config_view(&self.rpc("config.get", json!({})))
    }
    pub fn set_device(&self, changes: Value) -> Value {
        self.rpc(
            "device.set",
            json!({"base_generation":self.generation(),"changes":changes}),
        )
    }
    /// Starts a client subcommand that keeps printing, and returns it with
    /// a channel of its output lines.
    pub fn stream(&self, args: &[&str]) -> (StreamingChild, std::sync::mpsc::Receiver<String>) {
        let mut child = self
            .command()
            .args(args)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        thread::spawn(move || {
            for line in io::BufRead::lines(io::BufReader::new(stdout)) {
                let Ok(line) = line else { return };
                if tx.send(line).is_err() {
                    return;
                }
            }
        });
        (StreamingChild(child), rx)
    }
    /// Current configuration generation.
    pub fn generation(&self) -> u64 {
        self.json(&["status"])["generation"].as_u64().unwrap()
    }
    /// The address the inbound `tag` actually listens on, as `rivulet
    /// status` reports it.
    pub fn listen_addr(&self, tag: &str) -> SocketAddr {
        let status = self.json(&["status"]);
        let listener = status["listeners"]
            .as_array()
            .unwrap()
            .iter()
            .find(|l| l["name"] == tag)
            .unwrap_or_else(|| panic!("no listener '{tag}' in {status}"));
        listener["addresses"][0].as_str().unwrap().parse().unwrap()
    }
    /// Ports of the standard inbounds of [`standard_device`], which listen on port 0.
    pub fn ports(&self) -> Ports {
        Ports {
            mixed: self.listen_addr("mixed-in").port(),
            socks: self.listen_addr("socks-in").port(),
            http: self.listen_addr("http-in").port(),
        }
    }
    /// Checks the kernel's listening sockets for this child, including sockets
    /// that might have outlived the component that reported them.
    pub fn owns_tcp_listener(&self, addr: SocketAddr) -> bool {
        let pid = self.pid().to_string();
        #[cfg(target_os = "linux")]
        {
            let out = Command::new("ss")
                .args(["-Hlntp", "sport", "=", &format!(":{}", addr.port())])
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).lines().any(|line| {
                line.split_whitespace().nth(3) == Some(addr.to_string().as_str())
                    && line.contains(&format!("pid={pid},"))
            })
        }
        #[cfg(not(target_os = "linux"))]
        {
            let out = Command::new("lsof")
                .args(["-nP", "-a", "-p", &pid, "-iTCP", "-sTCP:LISTEN", "-Fn"])
                .output()
                .unwrap();
            assert!(
                out.status.success() || (out.status.code() == Some(1) && out.stderr.is_empty()),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .any(|line| line == format!("n{addr}"))
        }
    }
    /// The process ID.
    pub fn pid(&self) -> u32 {
        self.child.as_ref().unwrap().id()
    }
    pub fn signal(&self, signal: Signal) {
        let pid = Pid::from_raw(self.child.as_ref().unwrap().id() as i32).unwrap();
        kill_process(pid, signal).unwrap();
    }
    /// Whether the process is still running.
    pub fn running(&mut self) -> bool {
        self.child.as_mut().unwrap().try_wait().unwrap().is_none()
    }
    /// Waits for the process to exit within `limit`.
    pub fn wait_exit(&mut self, limit: Duration) -> ExitStatus {
        let deadline = Instant::now() + limit;
        loop {
            if let Some(status) = self.child.as_mut().unwrap().try_wait().unwrap() {
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "daemon did not exit:\n{}",
                self.log()
            );
            thread::sleep(Duration::from_millis(20));
        }
    }
    /// Everything the daemon wrote to standard error so far.
    pub fn log(&self) -> String {
        fs::read_to_string(self.path("daemon.log")).unwrap_or_default()
    }
}

/// Who has the interface a daemon could not start for: seen once on macOS,
/// gone when anyone looked.
fn holders(log: &str) -> String {
    if !cfg!(target_os = "macos") || !log.contains("already exists through") {
        return String::new();
    }
    let run = |program: &str, args: &[&str]| {
        let output = Command::new(program).args(args).output().unwrap();
        String::from_utf8_lossy(&output.stdout).into_owned()
    };
    let processes = run("ps", &["axo", "pid,ppid,stat,etime,command"]);
    let processes: Vec<&str> = processes
        .lines()
        .filter(|line| line.contains("rivulet"))
        .collect();
    format!(
        "\n{}\n{}\n{}",
        processes.join("\n"),
        run("ifconfig", &["-a"]),
        run("netstat", &["-rn", "-f", "inet"])
    )
}

/// How long [`Daemon`]'s drop waits after SIGTERM before SIGKILL.
const STOP_WAIT: Duration = Duration::from_secs(3);

impl Drop for Daemon {
    /// Stops the process as a service manager would: SIGTERM, so that
    /// `rivulet supervise` stops its kernel and `rivulet run` reverts what
    /// it changed, and SIGKILL only if it is still running after
    /// [`STOP_WAIT`].
    fn drop(&mut self) {
        let Some(child) = &mut self.child else {
            return;
        };
        if let Ok(None) = child.try_wait() {
            if let Some(pid) = Pid::from_raw(child.id() as i32) {
                let _ = kill_process(pid, Signal::TERM);
            }
            let deadline = Instant::now() + STOP_WAIT;
            while matches!(child.try_wait(), Ok(None)) && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(10));
            }
            let _ = child.kill();
        }
        let _ = child.wait();
    }
}

/// A streaming CLI process is always reaped, including when its test fails.
pub struct StreamingChild(Child);

impl StreamingChild {
    pub fn interrupt(&self) {
        let pid = Pid::from_raw(self.0.id() as i32).unwrap();
        kill_process(pid, Signal::INT).unwrap();
    }

    pub fn wait(&mut self) -> io::Result<ExitStatus> {
        let deadline = Instant::now() + WAIT;
        loop {
            if let Some(status) = self.0.try_wait()? {
                return Ok(status);
            }
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "CLI stream did not exit",
                ));
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for StreamingChild {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
        }
        let _ = self.0.wait();
    }
}

/// Ports the three standard inbounds were given; see [`Daemon::ports`].
#[derive(Clone, Copy, Debug)]
pub struct Ports {
    pub mixed: u16,
    pub socks: u16,
    pub http: u16,
}
impl Ports {
    pub fn mixed(&self) -> SocketAddr {
        (Ipv4Addr::LOCALHOST, self.mixed).into()
    }
    pub fn socks(&self) -> SocketAddr {
        (Ipv4Addr::LOCALHOST, self.socks).into()
    }
    pub fn http(&self) -> SocketAddr {
        (Ipv4Addr::LOCALHOST, self.http).into()
    }
}

/// Portable test policy with two named exits and a selector.
/// The `timing` of the newest closed flow through `outbound` that got an
/// answer, once there is one; its stages must fit in the time until that
/// answer.
pub fn answered_timing(daemon: &Daemon, outbound: &str) -> Value {
    let deadline = Instant::now() + WAIT;
    loop {
        let list = daemon.json(&["flows", "closed", "--via", outbound]);
        let answered = list["flows"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|f| f.get("timing"))
            .find(|t| t.get("first_download_ms").is_some());
        if let Some(timing) = answered {
            let stages: f64 = ["resolve_ms", "connect_ms", "tls_ms", "site_ms"]
                .iter()
                .filter_map(|k| timing[k].as_f64())
                .sum();
            let total = timing["first_download_ms"].as_f64().unwrap();
            assert!(stages <= total, "{timing}");
            assert!(timing["handoff_ms"].as_f64().unwrap() <= total, "{timing}");
            return timing.clone();
        }
        assert!(
            Instant::now() < deadline,
            "no answered flow through {outbound} closed: {list}"
        );
        thread::sleep(Duration::from_millis(20));
    }
}

pub fn standard_profile(rules: Value) -> Value {
    json!({
        "nodes": [{"name":"a","type":"direct"},{"name":"b","type":"direct"},{"name":"block","type":"block"}],
        "groups": [{"name":"proxy","members":["a","b"]}],
        "rules": rules,
        "final": "a",
    })
}

/// Standard listeners on private, system-selected loopback ports.
pub fn standard_device() -> Value {
    json!({"inbounds":[
        {"name":"mixed-in","type":"mixed","listen":"127.0.0.1","listen_port":0},
        {"name":"socks-in","type":"socks","listen":"127.0.0.1","listen_port":0},
        {"name":"http-in","type":"http","listen":"127.0.0.1","listen_port":0}
    ]})
}

pub fn listening(profile: &Value) -> FixtureConfig {
    FixtureConfig {
        profile: profile.clone(),
        device: standard_device(),
    }
}

pub fn start_listening(profile: &Value) -> Daemon {
    listening(profile).start()
}

/// The client port of an established loopback connection is reserved, but
/// new connections to it get ECONNREFUSED on both Linux and macOS.
pub fn refusing_endpoint() -> ([TcpStream; 2], SocketAddr) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (peer, client_addr) = listener.accept().unwrap();
    ([client, peer], client_addr)
}

/// A loopback TCP echo server.
pub fn echo_server() -> SocketAddr {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = listener.local_addr().unwrap();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            thread::spawn(move || {
                let mut write = stream.try_clone().unwrap();
                let mut read = stream;
                let _ = io::copy(&mut read, &mut write);
                let _ = write.shutdown(std::net::Shutdown::Write);
            });
        }
    });
    addr
}

/// A loopback TCP server that answers only after the client half-closes:
/// it reads to the end of the stream, then sends `got <n>: ` and the bytes
/// back, and closes. The strictest check that a half-close ends only one
/// direction ([`half_close`]).
pub fn eof_reply_server() -> SocketAddr {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = listener.local_addr().unwrap();
    thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            thread::spawn(move || {
                let mut got = Vec::new();
                if stream.read_to_end(&mut got).is_err() {
                    return;
                }
                let _ = write!(stream, "got {}: ", got.len());
                let _ = stream.write_all(&got);
            });
        }
    });
    addr
}

/// Sends `request` over `stream`, half-closes it and reads the answer of
/// an [`eof_reply_server`] to the end.
pub fn half_close(mut stream: TcpStream, request: &[u8]) {
    stream.write_all(request).unwrap();
    stream.shutdown(std::net::Shutdown::Write).unwrap();
    let mut answer = Vec::new();
    stream
        .read_to_end(&mut answer)
        .expect("the answer after the half-close");
    let mut expected = format!("got {}: ", request.len()).into_bytes();
    expected.extend_from_slice(request);
    assert!(
        answer == expected,
        "after the half-close: {:?}",
        String::from_utf8_lossy(&answer)
    );
}

/// A loopback UDP DNS server answering every A query with `ip` (TTL 300)
/// and every other query with no records.
pub fn dns_server(ip: Ipv4Addr) -> SocketAddr {
    serve_dns(UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap(), ip)
}

/// Starts the DNS fixture on a socket already bound by the caller.
pub fn serve_dns(socket: UdpSocket, ip: Ipv4Addr) -> SocketAddr {
    serve_dns_records(socket, move |_| Some(ip))
}

/// Answers with NXDOMAIN when the fixture has no record for the name.
pub fn serve_dns_records(
    socket: UdpSocket,
    lookup: impl Fn(&str) -> Option<Ipv4Addr> + Send + 'static,
) -> SocketAddr {
    let addr = socket.local_addr().unwrap();
    thread::spawn(move || {
        let mut buf = [0u8; 1500];
        loop {
            let Ok((n, peer)) = socket.recv_from(&mut buf) else {
                return;
            };
            // The question: labels up to the root, then type and class.
            let mut labels = Vec::new();
            let mut i = 12;
            while i < n && buf[i] != 0 {
                let next = i + 1 + buf[i] as usize;
                if next > n {
                    break;
                }
                labels.push(String::from_utf8_lossy(&buf[i + 1..next]));
                i = next;
            }
            let end = i + 5;
            if n < 12 || end > n {
                continue;
            }
            let ip = lookup(&labels.join("."));
            let a = ip.is_some() && u16::from_be_bytes([buf[i + 1], buf[i + 2]]) == 1;
            // Header and question only: response, RD and RA, NOERROR.
            let mut out = buf[..end].to_vec();
            out[2] = 0x81;
            out[3] = if ip.is_some() { 0x80 } else { 0x83 };
            out[6..12].copy_from_slice(&[0, a as u8, 0, 0, 0, 0]);
            if a {
                out.extend_from_slice(&[0xc0, 0x0c, 0, 1, 0, 1, 0, 0, 0x01, 0x2c, 0, 4]);
                out.extend_from_slice(&ip.unwrap().octets());
            }
            let _ = socket.send_to(&out, peer);
        }
    });
    addr
}

/// Asks the DNS server at `server` for the A records of `name` and waits
/// for the answer, which is not parsed.
pub fn dns_ask(server: SocketAddr, name: &str) {
    dns_ask_type(server, name, 1);
}

/// Returns the DNS response to a question of the given wire record type.
pub fn dns_ask_type(server: SocketAddr, name: &str, record_type: u16) -> Vec<u8> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap();
    socket.set_read_timeout(Some(WAIT)).unwrap();
    // ID 7, recursion desired, one question.
    let mut query = vec![0, 7, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    for label in name.split('.') {
        query.push(label.len() as u8);
        query.extend_from_slice(label.as_bytes());
    }
    query.push(0);
    query.extend_from_slice(&record_type.to_be_bytes());
    query.extend_from_slice(&[0, 1]);
    socket.send_to(&query, server).unwrap();
    let mut buf = [0u8; 1500];
    let n = socket.recv(&mut buf).unwrap();
    assert!(n >= 12 && buf[..2] == [0, 7], "no answer from {server}");
    buf[..n].to_vec()
}

/// A loopback HTTP/1.1 server answering every request with `200` and `body`.
pub fn http_server(body: &'static str) -> SocketAddr {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = listener.local_addr().unwrap();
    thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            thread::spawn(move || {
                if read_head(&mut stream).is_err() {
                    return;
                }
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            });
        }
    });
    addr
}

/// Reads up to and including the blank line ending an HTTP head.
fn read_head(stream: &mut TcpStream) -> io::Result<String> {
    let mut head = Vec::new();
    let mut byte = [0];
    while !head.ends_with(b"\r\n\r\n") {
        if stream.read(&mut byte)? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        head.push(byte[0]);
    }
    Ok(String::from_utf8_lossy(&head).into_owned())
}

fn connect(proxy: SocketAddr) -> TcpStream {
    let stream = TcpStream::connect(proxy).unwrap();
    stream.set_read_timeout(Some(WAIT)).unwrap();
    stream.set_nodelay(true).unwrap();
    stream
}

/// SOCKS5 CONNECT to an IPv4 target without authentication. Returns the
/// tunnel, or the reply code when the proxy refuses.
pub fn socks5(proxy: SocketAddr, target: SocketAddr) -> Result<TcpStream, u8> {
    socks5_with_timeout(proxy, target, WAIT)
}

/// SOCKS5 CONNECT with a deadline suitable for a slower upstream handshake.
pub fn socks5_with_timeout(
    proxy: SocketAddr,
    target: SocketAddr,
    wait: Duration,
) -> Result<TcpStream, u8> {
    let SocketAddr::V4(target) = target else {
        panic!("IPv4 only")
    };
    let mut address = vec![1];
    address.extend_from_slice(&target.ip().octets());
    socks5_connect(proxy, &address, target.port(), wait)
}

/// SOCKS5 CONNECT with a domain name to be resolved by the proxy.
pub fn socks5_domain(proxy: SocketAddr, name: &str, port: u16) -> Result<TcpStream, u8> {
    let mut address = vec![3, u8::try_from(name.len()).unwrap()];
    address.extend_from_slice(name.as_bytes());
    socks5_connect(proxy, &address, port, WAIT)
}

fn socks5_connect(
    proxy: SocketAddr,
    address: &[u8],
    port: u16,
    wait: Duration,
) -> Result<TcpStream, u8> {
    let mut s = connect(proxy);
    s.set_read_timeout(Some(wait)).unwrap();
    s.write_all(&[5, 1, 0]).unwrap();
    let mut choice = [0; 2];
    s.read_exact(&mut choice).unwrap();
    assert_eq!(choice, [5, 0], "no-authentication method refused");
    let mut request = vec![5, 1, 0];
    request.extend_from_slice(address);
    request.extend_from_slice(&port.to_be_bytes());
    s.write_all(&request).unwrap();
    let mut reply = [0; 4];
    s.read_exact(&mut reply).unwrap();
    assert_eq!(reply[0], 5);
    let len = match reply[3] {
        1 => 4,
        4 => 16,
        3 => {
            let mut n = [0];
            s.read_exact(&mut n).unwrap();
            n[0] as usize
        }
        other => panic!("bad address type {other}"),
    };
    let mut rest = vec![0; len + 2];
    s.read_exact(&mut rest).unwrap();
    if reply[1] == 0 { Ok(s) } else { Err(reply[1]) }
}

/// HTTP CONNECT through an HTTP proxy. Returns the tunnel or the status code.
pub fn http_connect(proxy: SocketAddr, target: SocketAddr) -> Result<TcpStream, u16> {
    http_connect_to(proxy, &target.to_string())
}

/// HTTP CONNECT to `authority` (`host:port`, the host may be a name).
pub fn http_connect_to(proxy: SocketAddr, authority: &str) -> Result<TcpStream, u16> {
    let mut s = connect(proxy);
    write!(
        s,
        "CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n\r\n"
    )
    .unwrap();
    let head = read_head(&mut s).unwrap();
    let status: u16 = head.split(' ').nth(1).unwrap().parse().unwrap();
    if status == 200 { Ok(s) } else { Err(status) }
}

/// Plain-HTTP GET through an HTTP proxy (absolute-form request).
/// Returns the status code and body.
pub fn http_get(proxy: SocketAddr, target: SocketAddr, path: &str) -> (u16, String) {
    let mut s = connect(proxy);
    write!(
        s,
        "GET http://{target}{path} HTTP/1.1\r\nHost: {target}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut response = String::new();
    s.read_to_string(&mut response).unwrap();
    let status = response.split(' ').nth(1).unwrap().parse().unwrap();
    let body = response
        .split_once("\r\n\r\n")
        .map(|(_, b)| b.to_string())
        .unwrap_or_default();
    (status, body)
}

/// GET over an established tunnel to [`http_server`]. Returns the body.
pub fn get_over(mut tunnel: TcpStream, target: SocketAddr) -> String {
    write!(
        tunnel,
        "GET / HTTP/1.1\r\nHost: {target}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut response = String::new();
    tunnel.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    response.split_once("\r\n\r\n").unwrap().1.to_string()
}

/// Sends `message` and expects the echo server to return it.
pub fn roundtrip(stream: &mut TcpStream, message: &[u8]) {
    stream.write_all(message).unwrap();
    let mut back = vec![0; message.len()];
    stream.read_exact(&mut back).unwrap();
    assert_eq!(back, message);
}

/// Whether the peer closed `stream` (end of stream or reset) within [`WAIT`].
pub fn closed(stream: &mut TcpStream) -> bool {
    let mut buf = [0; 64];
    match stream.read(&mut buf) {
        Ok(0) => true,
        Ok(_) => false,
        Err(e) => !matches!(
            e.kind(),
            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
        ),
    }
}

/// Deterministic test payload.
pub fn pattern(len: usize) -> Vec<u8> {
    let mut x: u32 = 0x9e37_79b9;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as u8
        })
        .collect()
}

/// Pushes `payload` through an echo tunnel while reading it back concurrently.
pub fn echo_bulk(stream: TcpStream, payload: &[u8]) {
    let mut writer = stream.try_clone().unwrap();
    let data = payload.to_vec();
    let sender = thread::spawn(move || {
        writer.write_all(&data).unwrap();
        writer.shutdown(std::net::Shutdown::Write).unwrap();
    });
    let mut reader = stream;
    let mut back = Vec::with_capacity(payload.len());
    reader.read_to_end(&mut back).unwrap();
    sender.join().unwrap();
    assert_eq!(back.len(), payload.len());
    assert!(back == payload, "payload corrupted in transit");
}

/// The examples directory of the repository.
pub fn examples() -> PathBuf {
    Path::new(&std::env::var_os("CARGO_MANIFEST_DIR").expect("run by cargo")).join("../examples")
}

/// A UDP echo server on loopback.
pub fn udp_echo() -> SocketAddr {
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = socket.local_addr().unwrap();
    thread::spawn(move || {
        let mut buf = [0u8; 65_535];
        while let Ok((n, peer)) = socket.recv_from(&mut buf) {
            let _ = socket.send_to(&buf[..n], peer);
        }
    });
    addr
}

/// Sends `payload` to `host:port` (a name or an IPv4 address) through SOCKS5 UDP ASSOCIATE
/// on `proxy` and returns the answer's payload.
pub fn socks5_udp(
    proxy: SocketAddr,
    host: &str,
    port: u16,
    payload: &[u8],
) -> Result<Vec<u8>, String> {
    let mut control = TcpStream::connect(proxy).map_err(|e| e.to_string())?;
    control
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    control.write_all(&[5, 1, 0]).unwrap();
    let mut choice = [0; 2];
    control.read_exact(&mut choice).unwrap();
    control.write_all(&[5, 3, 0, 1, 0, 0, 0, 0, 0, 0]).unwrap();
    let mut reply = [0; 10];
    control.read_exact(&mut reply).unwrap();
    if reply[1] != 0 || reply[3] != 1 {
        return Err(format!("UDP ASSOCIATE refused: {reply:?}"));
    }
    let relay = SocketAddr::from((
        Ipv4Addr::new(reply[4], reply[5], reply[6], reply[7]),
        u16::from_be_bytes([reply[8], reply[9]]),
    ));
    let relay = if relay.ip().is_unspecified() {
        SocketAddr::new(proxy.ip(), relay.port())
    } else {
        relay
    };
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut datagram = match host.parse::<Ipv4Addr>() {
        Ok(ip) => [&[0, 0, 0, 1][..], &ip.octets()].concat(),
        Err(_) => [&[0, 0, 0, 3, host.len() as u8][..], host.as_bytes()].concat(),
    };
    datagram.extend_from_slice(&port.to_be_bytes());
    datagram.extend_from_slice(payload);
    socket.send_to(&datagram, relay).unwrap();
    let mut buf = [0u8; 65_535];
    let n = socket.recv(&mut buf).map_err(|e| e.to_string())?;
    let start = match buf[3] {
        1 => 10,
        4 => 22,
        3 => 7 + buf[4] as usize,
        other => return Err(format!("bad address type {other}")),
    };
    drop(control);
    Ok(buf[start..n].to_vec())
}
