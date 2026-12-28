//! Shape the test VM's IPv4 loopback by matching the fixed endpoint's ports.
//! PF's preloaded wildcard anchor calls our rules. Neither the main ruleset
//! nor other dummynet pipes are rewritten.

use super::Conditions;
use std::{
    fs::{self, File},
    os::unix::process::CommandExt as _,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Mutex, MutexGuard},
};

const PF: &str = "/sbin/pfctl";
const DN: &str = "/usr/sbin/dnctl";
const STATE: &str = "rivulet-ruler-link-";
const RUN_DIR: &str = "/var/run";
const ANCHOR: &str = "com.apple/rivulet-ruler-link";
const PIPES: [u16; 4] = [49000, 49001, 49002, 49003];
static MUTATION: Mutex<()> = Mutex::new(());

pub fn mutation_lock() -> MutexGuard<'static, ()> {
    MUTATION.lock().expect("link setup or cleanup panicked")
}

pub fn require_guest() -> Result<(), String> {
    let sysctl = |key| crate::util::output("/usr/sbin/sysctl", &["-n", key]);
    let is_vm = sysctl("kern.hv_vmm_present").as_deref() == Some("1");
    let is_guest = matches!(
        sysctl("kern.hostname").as_deref(),
        Some("lima-sandbox-mac" | "lima-sandbox-mac.local")
    );
    if is_vm && is_guest {
        Ok(())
    } else {
        Err("the macOS simulated link only runs inside the sandbox-mac VM".into())
    }
}

fn run(program: &str, args: &[&str]) -> Result<String, String> {
    let out = Command::new(program)
        .args(args)
        .env("LC_ALL", "C")
        .process_group(0)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("{program}: {error}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(format!(
            "{program} {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

fn anchor_command(file: &str) -> [&str; 4] {
    ["-a", ANCHOR, "-f", file]
}

fn delete_pipe(id: u16) -> [String; 3] {
    ["pipe".into(), "delete".into(), id.to_string()]
}

fn configs(c: Conditions) -> Vec<Vec<String>> {
    let short = c.rtt_ms - c.jitter_ms;
    let mut configs = Vec::new();
    for (id, delay) in [(PIPES[0], short / 2), (PIPES[1], short.div_ceil(2))] {
        configs.push(vec![
            "pipe".into(),
            id.to_string(),
            "config".into(),
            "delay".into(),
            format!("{delay}ms"),
            "plr".into(),
            format!("{:.4}", f64::from(c.loss_bp) / 10_000.0),
            "bw".into(),
            format!("{}Mbit/s", c.rate_mbps),
        ]);
    }
    if c.jitter_ms != 0 {
        for id in [PIPES[2], PIPES[3]] {
            configs.push(vec![
                "pipe".into(),
                id.to_string(),
                "config".into(),
                "delay".into(),
                format!("{}ms", c.jitter_ms),
            ]);
        }
    }
    configs
}

fn rules(c: Conditions, ports: &[u16], udp: bool) -> String {
    let proto = if udp { "udp" } else { "tcp" };
    let mut rules = String::new();
    for port in ports {
        for (pipe, extra, base) in [
            (
                PIPES[0],
                PIPES[2],
                format!("from 127.0.0.1 to 127.0.0.1 port {port}"),
            ),
            (
                PIPES[1],
                PIPES[3],
                format!("from 127.0.0.1 port {port} to 127.0.0.1"),
            ),
        ] {
            let filter = format!("out quick on lo0 inet proto {proto} {base}");
            rules.push_str(&format!("dummynet {filter} pipe {pipe}\n"));
            if c.jitter_ms != 0 {
                // PF continues after the matching rule on reinjection.
                // Half the packets get an extra delay after the common pipe.
                rules.push_str(&format!("no dummynet {filter} probability 50%\n"));
                rules.push_str(&format!("dummynet {filter} pipe {extra}\n"));
            }
        }
    }
    rules
}

fn token(output: &str) -> Option<u64> {
    output.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        (key.trim() == "Token")
            .then(|| value.trim().parse().ok())
            .flatten()
    })
}

fn state_dirs() -> Result<impl Iterator<Item = (u32, PathBuf)>, String> {
    let entries = fs::read_dir(RUN_DIR).map_err(|error| format!("read {RUN_DIR}: {error}"))?;
    Ok(entries.flatten().filter_map(|entry| {
        let name = entry.file_name();
        let owner = name.to_str()?.strip_prefix(STATE)?.parse().ok()?;
        Some((owner, entry.path()))
    }))
}

pub struct Link {
    path: PathBuf,
}

impl Link {
    pub fn start(c: Conditions, ports: Vec<u16>, udp: bool) -> Result<Self, String> {
        let lock = mutation_lock();
        if crate::guard::stopping() {
            return Err("ruler is stopping".into());
        }
        if !run(PF, &["-s", "dummynet"])?
            .lines()
            .any(|line| line == "dummynet-anchor \"com.apple/*\" all")
        {
            return Err("the test VM needs the default PF dummynet anchor".into());
        }
        // dnctl may omit pipes from a nonempty listing. Require a clean
        // dummynet instance before reserving the ruler's pipe numbers.
        if state_dirs()?.next().is_some()
            || !run(DN, &["pipe", "show"])?.trim().is_empty()
            || !run(PF, &["-a", ANCHOR, "-s", "dummynet"])?
                .trim()
                .is_empty()
        {
            return Err(
                "dummynet is already in use in the test VM (try sudo rivulet-ruler cleanup)".into(),
            );
        }
        let owner = std::process::id();
        let path = Path::new(RUN_DIR).join(format!("{STATE}{owner}"));
        fs::create_dir(&path).map_err(|error| format!("create {}: {error}", path.display()))?;
        // Create the ownership mark before configuring any rules or pipes.
        let link = Self { path };
        let result = link.install(c, &ports, udp);
        drop(lock);
        result.map(|()| link)
    }

    pub fn finish(self) -> Result<(), String> {
        let _lock = mutation_lock();
        remove(&self.path)
    }

    fn install(&self, c: Conditions, ports: &[u16], udp: bool) -> Result<(), String> {
        for args in configs(c) {
            let args: Vec<_> = args.iter().map(String::as_str).collect();
            run(DN, &args)?;
        }
        let rule_file = self.path.join("rules");
        let file = rule_file.to_str().expect("ASCII path");
        fs::write(&rule_file, rules(c, ports, udp))
            .map_err(|error| format!("write PF rules: {error}"))?;
        run(PF, &anchor_command(file))?;
        // Let pfctl write its enable reference directly to the recovery
        // file, including when the ruler dies before it can read it back.
        let reference = self.path.join("reference");
        let file = File::create(&reference)
            .map_err(|error| format!("create PF reference file: {error}"))?;
        let stderr = file
            .try_clone()
            .map_err(|error| format!("clone PF reference file: {error}"))?;
        let status = Command::new(PF)
            .arg("-E")
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(file)
            .stderr(stderr)
            .status()
            .map_err(|error| format!("enable PF: {error}"))?;
        let output = fs::read_to_string(&reference)
            .map_err(|error| format!("read PF reference: {error}"))?;
        if !status.success() || token(&output).is_none() {
            return Err(format!("enable PF: {}", output.trim()));
        }
        Ok(())
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        let _lock = mutation_lock();
        if let Err(error) = remove(&self.path) {
            eprintln!("cleanup simulated link: {error}");
        }
    }
}

fn remove(path: &Path) -> Result<(), String> {
    if !path.exists() {
        return Ok(());
    }
    run(PF, &anchor_command("/dev/null"))?;
    // Delete by number: dnctl can omit other pipes once a pipe has active
    // queues. An absent pipe is expected after a partial setup or cleanup.
    for pipe in PIPES {
        if let Err(error) = run(DN, &delete_pipe(pipe).each_ref().map(String::as_str))
            && !error.ends_with("setsockopt(IP_DUMMYNET_DEL): Invalid argument")
        {
            return Err(error);
        }
    }
    let reference = path.join("reference");
    if let Some(token) = fs::read_to_string(&reference).ok().and_then(|s| token(&s)) {
        run(PF, &["-X", &token.to_string()])?;
        fs::remove_file(reference).map_err(|error| format!("remove PF reference file: {error}"))?;
    }
    fs::remove_dir_all(path).map_err(|error| format!("remove {}: {error}", path.display()))
}

pub fn cleanup(owned: &dyn Fn(u32) -> bool, removed: &mut crate::guard::cleanup::Removed) {
    let _lock = mutation_lock();
    let entries = match state_dirs() {
        Ok(entries) => entries,
        Err(error) => {
            removed.problems.push(error);
            return;
        }
    };
    for (_, path) in entries.filter(|(owner, _)| owned(*owner)) {
        let result = require_guest().and_then(|()| {
            if !rustix::process::geteuid().is_root() {
                return Err(
                    "simulated link leftovers need root: sudo rivulet-ruler cleanup".into(),
                );
            }
            remove(&path)
        });
        match result {
            Ok(()) => removed.directories.push(path),
            Err(error) => removed.problems.push(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_shape_only_the_fixed_udp_endpoint() {
        let c = "mobile".parse().unwrap();
        assert_eq!(
            rules(c, &[9010], true),
            concat!(
                "dummynet out quick on lo0 inet proto udp from 127.0.0.1 to 127.0.0.1 port 9010 pipe 49000\n",
                "no dummynet out quick on lo0 inet proto udp from 127.0.0.1 to 127.0.0.1 port 9010 probability 50%\n",
                "dummynet out quick on lo0 inet proto udp from 127.0.0.1 to 127.0.0.1 port 9010 pipe 49002\n",
                "dummynet out quick on lo0 inet proto udp from 127.0.0.1 port 9010 to 127.0.0.1 pipe 49001\n",
                "no dummynet out quick on lo0 inet proto udp from 127.0.0.1 port 9010 to 127.0.0.1 probability 50%\n",
                "dummynet out quick on lo0 inet proto udp from 127.0.0.1 port 9010 to 127.0.0.1 pipe 49003\n",
            )
        );
        let config = configs(c);
        assert_eq!(
            config[0],
            [
                "pipe", "49000", "config", "delay", "15ms", "plr", "0.0100", "bw", "50Mbit/s"
            ]
        );
        assert_eq!(config[2], ["pipe", "49002", "config", "delay", "30ms"]);
    }

    #[test]
    fn cleanup_targets_only_owned_anchor_pipes_and_reference() {
        assert_eq!(
            anchor_command("/dev/null"),
            ["-a", "com.apple/rivulet-ruler-link", "-f", "/dev/null"]
        );
        assert_eq!(delete_pipe(49001), ["pipe", "delete", "49001"]);
        assert_eq!(token("pf enabled\nToken : 123\n"), Some(123));
    }
}
