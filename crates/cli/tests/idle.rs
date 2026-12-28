//! A kernel with nothing to do uses next to no processor time.
#![cfg(windows)]
use rivulet_windows::process::Process;
use std::{
    process::{Child, Command, Stdio},
    time::Duration,
};

struct Kernel(Child);
impl Drop for Kernel {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn a_kernel_without_traffic_is_idle() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.jsonc");
    std::fs::write(
        &config,
        r#"{"outbounds": [{"type": "direct", "tag": "direct"}], "route": {"final": "direct"}}"#,
    )
    .unwrap();
    let mut kernel = Kernel(
        Command::new(env!("CARGO_BIN_EXE_rivulet"))
            .env("RIVULET_CONFIG_DIR", dir.path())
            .env("RIVULET_STATE_DIR", dir.path().join("state"))
            .env("RIVULET_CACHE_DIR", dir.path().join("cache"))
            .env("RIVULET_RUNTIME_DIR", dir.path().join("run"))
            .args(["run", "--config"])
            .arg(&config)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    std::thread::sleep(Duration::from_secs(3));
    let process = Process::open(kernel.0.id()).unwrap();
    let before = process.busy().unwrap();
    std::thread::sleep(Duration::from_secs(2));
    let used = process.busy().unwrap() - before;
    assert!(kernel.0.try_wait().unwrap().is_none(), "the kernel exited");
    assert!(used < Duration::from_millis(400), "{used:?} in 2 s");
}
