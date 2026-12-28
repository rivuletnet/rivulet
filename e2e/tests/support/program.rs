//! Pinned programs of other projects, as `rivulet-conformance fetch` installs them.
use std::{
    fs,
    net::{Ipv4Addr, TcpListener, UdpSocket},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicU32, Ordering},
};

/// The verified executable `name`.
pub fn fixture(name: &str) -> PathBuf {
    let path = Path::new(&std::env::var_os("CARGO_MANIFEST_DIR").expect("run by cargo"))
        .join("../target/conformance/fixtures")
        .join(name);
    fs::canonicalize(&path).unwrap_or_else(|e| {
        panic!(
            "{}: {e}; run `cargo run -p rivulet-conformance -- fetch clients`",
            path.display()
        )
    })
}

/// A loopback port, free for TCP and UDP, for programs that cannot report a
/// port the system picked. Each is handed out once, from below the range
/// systems take the ports of outgoing connections from: a port of that range
/// can be gone again before the program listens on it.
pub fn free_port() -> u16 {
    const FIRST: u32 = 20_000;
    const COUNT: u32 = 12_000;
    static NEXT: AtomicU32 = AtomicU32::new(0);
    // Test processes that run side by side start apart.
    let start = std::process::id().wrapping_mul(97);
    for _ in 0..COUNT {
        let step = NEXT.fetch_add(1, Ordering::Relaxed);
        let port = (FIRST + start.wrapping_add(step) % COUNT) as u16;
        let address = (Ipv4Addr::LOCALHOST, port);
        if TcpListener::bind(address).is_ok() && UdpSocket::bind(address).is_ok() {
            return port;
        }
    }
    panic!("no free port");
}

/// A running program, killed when the test ends.
pub struct Program {
    child: Child,
    log: PathBuf,
}
impl Program {
    /// Starts `command` with its output in the file `log`.
    pub fn start(command: &mut Command, log: &Path) -> Self {
        let file = fs::File::create(log).unwrap();
        let child = command
            .stdin(Stdio::null())
            .stdout(file.try_clone().unwrap())
            .stderr(file)
            .spawn()
            .unwrap();
        Self {
            child,
            log: log.to_owned(),
        }
    }
    /// What it printed so far.
    pub fn log(&self) -> String {
        fs::read_to_string(&self.log).unwrap_or_default()
    }
}
impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
