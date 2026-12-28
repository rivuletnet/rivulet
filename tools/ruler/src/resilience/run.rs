//! Running the resilience trials.

use super::{
    analysis::{self, Marks},
    netns::{self, Topology, addr},
    report::{self, Results, Trial},
    scenario::{Access, Fault, Profile, Scenario},
    services::{self, DnsMode, SITE_NAME, SITE_TOKEN},
    subjects::{self, Kind, Pki, Process},
};
use crate::{
    adapter::{Program, Rivulet, SingBox},
    fetch, fingerprint,
    guard::{self, Guard},
    probe::{self, Record, mono_ns},
    util,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{BufRead as _, BufReader, Write as _},
    net::SocketAddr,
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant, SystemTime},
};

/// How long a client may take to carry its first request.
const READY_TIMEOUT: Duration = Duration::from_secs(30);
/// Baseline failures above this share void the trial.
const BASELINE_FAILURES: f64 = 0.05;

/// Options of `resilience`.
#[derive(Debug, Clone)]
pub struct Options {
    /// `quick` or `full`.
    pub profile: String,
    /// Overrides the profile's repetitions.
    pub reps: Option<u32>,
    /// Only these scenarios.
    pub scenarios: Vec<String>,
    /// Clients in order: `rivulet`, `sing-box`.
    pub clients: Vec<String>,
    /// Accesses.
    pub accesses: Vec<Access>,
    /// Add an A/A copy of the first client.
    pub aa: bool,
    /// Rivulet executable instead of the workspace build.
    pub rivulet: Option<PathBuf>,
    /// Build the workspace's rivulet first.
    pub build: bool,
    /// sing-box executable (client and node) instead of the verified fixture.
    pub sing_box: Option<PathBuf>,
    /// Output directory.
    pub out: Option<PathBuf>,
    /// Continue the run in this directory.
    pub resume: Option<PathBuf>,
    /// Capture the daemon's observations after the last probe.
    pub insight: bool,
    /// Lock and quiet-machine checks.
    pub guard: guard::Options,
}

/// Planned seconds of one repetition beyond the trial's own length
/// (namespaces, start-up, teardown), from measured runs.
const REP_OVERHEAD_S: u64 = 3;

struct Slot {
    id: String,
    client: String,
    kind: Kind,
    access: Access,
    program: PathBuf,
}

struct Shared {
    sing_box: PathBuf,
    pki: Pki,
    profile: Profile,
    out: PathBuf,
    ruler: PathBuf,
    insight: bool,
}

fn kind_of(name: &str) -> Result<Kind, String> {
    match name {
        "rivulet" => Ok(Kind::Rivulet),
        "sing-box" => Ok(Kind::SingBox),
        other => Err(format!(
            "unknown client {other:?}; known: rivulet, sing-box"
        )),
    }
}

/// A unique short id for one trial's namespaces.
fn trial_id() -> String {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    netns::id(NEXT.fetch_add(1, Ordering::SeqCst))
}

/// Finished trials of an earlier invocation: the first occurrence of each,
/// unless that one was disturbed and a later one exists.
fn read_trials(path: &Path) -> Vec<Trial> {
    let mut out: Vec<Trial> = Vec::new();
    let parsed = fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let mut value: serde_json::Value = serde_json::from_str(l).ok()?;
            // Older files wrote undefined metrics as null.
            if let Some(m) = value.get_mut("metrics").and_then(|m| m.as_object_mut()) {
                m.retain(|_, v| !v.is_null());
            }
            serde_json::from_value::<Trial>(value).ok()
        })
        .collect::<Vec<_>>();
    for t in parsed {
        match out.iter_mut().find(|o| o.key() == t.key()) {
            Some(old) if old.disturbed => *old = t,
            Some(_) => {}
            None => out.push(t),
        }
    }
    out
}

/// Runs the suite and writes the results; returns why the run is void
/// (too many disturbed repetitions), if it is.
pub fn run(options: Options) -> Result<Option<String>, String> {
    if !rustix::process::geteuid().is_root() {
        return Err(
            "the resilience suite builds network namespaces and needs root; run it with sudo -E"
                .into(),
        );
    }
    let root = util::workspace_root();
    let profile = Profile::resolve(&options.profile, options.reps, &options.scenarios)?;
    let mut guard = Guard::acquire(
        &format!("resilience --profile {}", profile.name),
        guard::Kind::Reliability,
        options.guard.clone(),
    )?;
    let started = SystemTime::now();
    let out = match (&options.resume, &options.out) {
        (Some(dir), _) => dir.clone(),
        (None, Some(dir)) => dir.clone(),
        (None, None) => root
            .join("target/agent/ruler")
            .join(format!("resilience-{}", util::compact(started))),
    };
    for dir in ["raw", "logs", "work"] {
        fs::create_dir_all(out.join(dir)).map_err(|e| format!("create {}: {e}", out.display()))?;
    }

    let mut programs: BTreeMap<String, Program> = BTreeMap::new();
    let sing_box = SingBox::new(&root, options.sing_box.clone())?;
    if options.sing_box.is_none() {
        fetch::verify_installed(&fetch::cronet_path(&root))?;
    }
    let mut paths: BTreeMap<String, PathBuf> = BTreeMap::new();
    for name in &options.clients {
        match kind_of(name)? {
            Kind::Rivulet => {
                let r = Rivulet::new(&root, options.rivulet.clone(), options.build)?;
                paths.insert(name.clone(), r.path().to_owned());
                programs.insert(name.clone(), r.program().clone());
            }
            Kind::SingBox => {
                paths.insert(name.clone(), sing_box.path().to_owned());
                programs.insert(name.clone(), sing_box.program().clone());
            }
        }
    }
    use crate::adapter::Adapter as _;
    programs.insert("node".into(), sing_box.program().clone());
    let mut slots = Vec::new();
    let mut names: Vec<(String, String)> = options
        .clients
        .iter()
        .map(|c| (c.clone(), c.clone()))
        .collect();
    if options.aa {
        let first = options.clients.first().ok_or("no clients")?;
        names.push((format!("{first}.aa"), first.clone()));
    }
    for (client, base) in &names {
        for &access in &options.accesses {
            slots.push(Slot {
                id: format!("{client}/{}", access.name()),
                client: client.clone(),
                kind: kind_of(base)?,
                access,
                program: paths[base].clone(),
            });
        }
    }

    for slot in &slots {
        if slot.kind == Kind::Rivulet {
            for scenario in &profile.scenarios {
                let name = trial_name(scenario, scenario.reps(&profile), slot);
                util::check_control_socket(&out.join("work").join(name).join("client"))?;
            }
        }
    }

    let pki_dir = out.join("work").join("pki");
    fs::create_dir_all(&pki_dir).map_err(|e| format!("create pki dir: {e}"))?;
    let pki = subjects::pki(&pki_dir)?;
    let mut extra = BTreeMap::new();
    extra.insert(
        "profile".into(),
        format!("resilience {} reps={}", profile.name, profile.reps),
    );
    extra.insert(
        "node".into(),
        format!(
            "sing-box {} sha256 {}",
            sing_box.program().version,
            sing_box.program().sha256
        ),
    );
    if let Ok(sha) = util::sha256_file(&fetch::cronet_path(&root)) {
        extra.insert("cronet_sha256".into(), sha);
    }
    let fingerprint = fingerprint::collect(extra);
    let shared = Arc::new(Shared {
        sing_box: sing_box.path().to_owned(),
        pki,
        profile: profile.clone(),
        out: out.clone(),
        insight: options.insight,
        ruler: std::env::current_exe().map_err(|e| format!("current executable: {e}"))?,
    });

    let trials_path = out.join("trials.jsonl");
    let mut trials = read_trials(&trials_path);
    let done: BTreeSet<_> = trials
        .iter()
        .filter(|t| !t.disturbed)
        .map(Trial::key)
        .collect();
    let pending_of = |scenario: &Scenario, rep: u32| -> Vec<&Slot> {
        slots
            .iter()
            .filter(|s| !done.contains(&(scenario.id.clone(), rep, s.id.clone())))
            .collect()
    };
    let plan: Vec<(&Scenario, u32)> = profile
        .scenarios
        .iter()
        .flat_map(|s| (1..=s.reps(&profile)).map(move |rep| (s, rep)))
        .filter(|(s, rep)| !pending_of(s, *rep).is_empty())
        .collect();
    let rep_s = |s: &Scenario| (s.length_s() + REP_OVERHEAD_S) as f64;
    let planned: f64 = plan.iter().map(|(s, _)| rep_s(s)).sum();
    eprintln!(
        "{} repetitions to run, all trials of one side by side: about {}",
        plan.len(),
        util::minutes(planned)
    );
    guard.wait_quiet()?;
    let began = Instant::now();
    let total: u32 = profile.scenarios.iter().map(|s| s.reps(&profile)).sum();
    let mut left = planned;
    for (scenario, rep) in plan.iter().copied() {
        {
            let index = profile
                .scenarios
                .iter()
                .take_while(|s| s.id != scenario.id)
                .map(|s| s.reps(&profile))
                .sum::<u32>()
                + rep;
            let pending = pending_of(scenario, rep);
            eprintln!(
                "[{index}/{total}] {} rep {rep}: {} trials side by side, ~{} s ({} elapsed, about {} left)",
                scenario.id,
                pending.len(),
                rep_s(scenario),
                util::minutes(began.elapsed().as_secs_f64()),
                util::minutes(left)
            );
            left -= rep_s(scenario);
            let rep_began = Instant::now();
            let results: Vec<Trial> = thread::scope(|scope| {
                let handles: Vec<_> = pending
                    .iter()
                    .map(|slot| {
                        let shared = shared.clone();
                        scope.spawn(move || trial(&shared, scenario, rep, slot))
                    })
                    .collect();
                handles
                    .into_iter()
                    .map(|h| h.join().expect("trial thread"))
                    .collect()
            });
            let disturbed = guard.judge(
                &format!("{} rep {rep}", scenario.id),
                rep_began,
                Instant::now(),
            );
            let results: Vec<Trial> = results
                .into_iter()
                .map(|mut t| {
                    if let Some(why) = &disturbed {
                        t.disturbed = true;
                        t.ok = false;
                        t.error.get_or_insert_with(|| format!("disturbed: {why}"));
                    }
                    t
                })
                .collect();
            let mut file = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&trials_path)
                .map_err(|e| format!("open {}: {e}", trials_path.display()))?;
            for t in results {
                if let Some(e) = &t.error {
                    eprintln!("  {} voided: {e}", t.slot);
                }
                let _ = writeln!(file, "{}", serde_json::to_string(&t).expect("JSON"));
                match trials
                    .iter_mut()
                    .find(|o| o.disturbed && o.key() == t.key())
                {
                    Some(old) => *old = t,
                    None => trials.push(t),
                }
            }
            let _ = file.sync_all();
        }
    }

    let guard_record = guard.finish(plan.len(), "repetitions");
    eprintln!(
        "took {} (estimated {})",
        util::minutes(began.elapsed().as_secs_f64()),
        util::minutes(planned)
    );
    let accesses = options.accesses.clone();
    let rows = report::aggregate(&profile, &options.clients, &accesses, &trials);
    let results = Results {
        schema_version: report::SCHEMA_VERSION,
        started_at: util::rfc3339(started),
        duration_s: began.elapsed().as_secs_f64(),
        profile,
        fingerprint,
        programs,
        clients: options.clients.clone(),
        accesses,
        differences: subjects::differences(),
        trials,
        rows,
        guard: Some(guard_record),
    };
    fs::write(
        out.join("results.json"),
        serde_json::to_vec_pretty(&results).expect("JSON"),
    )
    .map_err(|e| format!("write results: {e}"))?;
    let text = report::summary(&results, &util::display_path(&out, &root));
    let _ = fs::write(out.join("summary.txt"), &text);
    print!("{text}");
    Ok(results.guard.and_then(|g| g.void))
}

/// The probe process and what it printed so far.
struct ProbeProcess {
    child: Child,
    stdin: ChildStdin,
    lines: Arc<Mutex<Vec<String>>>,
    paused: mpsc::Receiver<()>,
}

impl ProbeProcess {
    fn start(
        shared: &Shared,
        topology: &Topology,
        access: Access,
        raw: &Path,
    ) -> Result<Self, String> {
        let p = &shared.profile.probe;
        let mut command = topology.exec_in(&topology.client, &shared.ruler.display().to_string());
        command
            .args([
                "probe", "--host", SITE_NAME, "--port", "80", "--expect", SITE_TOKEN,
            ])
            .args(["--interval-ms", &p.interval_ms.to_string()])
            .args(["--long", &p.long.to_string()])
            .args(["--long-interval-ms", &p.long_interval_ms.to_string()])
            .args(["--timeout-ms", &p.timeout_ms.to_string()]);
        if access == Access::Socks {
            command.args(["--socks", subjects::SOCKS]);
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("start probe: {e}"))?;
        let stdin = child.stdin.take().expect("piped");
        let stdout = child.stdout.take().expect("piped");
        let lines = Arc::new(Mutex::new(Vec::new()));
        let (paused_tx, paused) = mpsc::channel();
        let mut file =
            fs::File::create(raw).map_err(|e| format!("create {}: {e}", raw.display()))?;
        let sink = lines.clone();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                let _ = writeln!(file, "{line}");
                if line.contains(r#""kind":"paused""#) {
                    let _ = paused_tx.send(());
                }
                sink.lock().expect("lock").push(line);
            }
            let _ = file.sync_all();
        });
        Ok(Self {
            child,
            stdin,
            lines,
            paused,
        })
    }

    fn send(&mut self, command: &str) {
        let _ = writeln!(self.stdin, "{command}");
        let _ = self.stdin.flush();
    }

    fn pause(&mut self) -> Result<(), String> {
        self.send("pause");
        self.paused
            .recv_timeout(Duration::from_secs(15))
            .map_err(|_| "probe did not pause".to_owned())
    }

    /// Stops the probe and returns its records.
    fn finish(mut self) -> Vec<Record> {
        self.send("stop");
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            if !matches!(self.child.try_wait(), Ok(None)) {
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        // Let the reader drain the pipe.
        thread::sleep(Duration::from_millis(100));
        let text = self.lines.lock().expect("lock").join("\n");
        probe::parse(&text)
    }
}

fn sleep_s(s: u64) {
    thread::sleep(Duration::from_secs(s));
}

fn trial_name(scenario: &Scenario, rep: u32, slot: &Slot) -> String {
    format!("{}-{rep}-{}", scenario.id, slot.id.replace('/', "-"))
}

/// One trial; never fails, a broken trial is returned voided.
fn trial(shared: &Shared, scenario: &Scenario, rep: u32, slot: &Slot) -> Trial {
    let name = trial_name(scenario, rep, slot);
    let raw = format!("raw/{name}.jsonl");
    let mut t = Trial {
        scenario: scenario.id.clone(),
        rep,
        slot: slot.id.clone(),
        client: slot.client.clone(),
        access: slot.access,
        ok: false,
        error: None,
        marks: Marks::default(),
        metrics: BTreeMap::new(),
        raw: raw.clone(),
        ready_s: 0.0,
        disturbed: false,
    };
    match run_trial(
        shared,
        scenario,
        slot,
        &name,
        &shared.out.join(&raw),
        &mut t,
    ) {
        Ok(records) => {
            t.metrics = analysis::trial_metrics(&records, &t.marks, scenario.after_s);
            let base = t.metrics.get("baseline_requests").copied().unwrap_or(0.0);
            let failed = t.metrics.get("baseline_failed").copied().unwrap_or(0.0);
            if base < 10.0 {
                t.error = Some(format!("baseline had only {base} requests"));
            } else if failed > base * BASELINE_FAILURES {
                t.error = Some(format!("baseline: {failed} of {base} requests failed"));
            } else {
                t.ok = t.error.is_none();
            }
        }
        Err(e) => t.error = Some(e),
    }
    t
}

fn run_trial(
    shared: &Shared,
    scenario: &Scenario,
    slot: &Slot,
    name: &str,
    raw: &Path,
    t: &mut Trial,
) -> Result<Vec<Record>, String> {
    let topology = Topology::build(&trial_id())?;
    let mode = Arc::new(DnsMode::default());
    let portal_ttl = match scenario.fault {
        Fault::Captive { portal_ttl_s, .. } => portal_ttl_s,
        _ => 10,
    };
    let _site = services::site(&topology.site)?;
    let _router = services::router(
        &topology.isp,
        mode.clone(),
        shared.profile.dns_ttl_s,
        portal_ttl,
    )?;
    let work = shared.out.join("work").join(name);
    let _ = fs::remove_dir_all(&work);
    for dir in ["node", "client"] {
        fs::create_dir_all(work.join(dir)).map_err(|e| format!("create work dir: {e}"))?;
    }
    let node_log = shared.out.join("logs").join(format!("{name}.node.log"));
    let client_log = shared.out.join("logs").join(format!("{name}.client.log"));
    let node_addr: SocketAddr = format!("{}:443", addr::NODE).parse().expect("address");
    let start_node = || -> Result<Process, String> {
        let mut node = subjects::start_node(
            &topology,
            &shared.sing_box,
            &shared.pki,
            &work.join("node"),
            &node_log,
        )?;
        subjects::wait_for(&mut node, Duration::from_secs(15), || {
            if subjects::listening(&topology.isp, node_addr) {
                Ok(())
            } else {
                Err("node not listening".into())
            }
        })
        .map_err(|e| format!("node: {e}"))?;
        Ok(node)
    };
    let mut node = start_node()?;
    let mut client = subjects::start_client(
        &topology,
        slot.kind,
        slot.access,
        &slot.program,
        &shared.pki.ca_pem,
        &work.join("client"),
        &client_log,
    )?;
    let ready = subjects::wait_for(&mut client, READY_TIMEOUT, || {
        subjects::check_path(&topology, slot.access)
    })
    .map_err(|e| format!("client: {e} (log: {})", client_log.display()))?;
    t.ready_s = ready.as_secs_f64();
    // Rivulet's events (network changes, rebuilt components, flows) go
    // next to its log, for explaining a result afterwards.
    let _events = (slot.kind == Kind::Rivulet)
        .then(|| {
            let mut command = std::process::Command::new(&slot.program);
            crate::guard::mark(&mut command);
            subjects::rivulet_dirs(&mut command, &work.join("client"));
            let file =
                fs::File::create(shared.out.join("logs").join(format!("{name}.events"))).ok()?;
            command
                .arg("events")
                .stdin(Stdio::null())
                .stdout(Stdio::from(file))
                .stderr(Stdio::null())
                .spawn()
                .ok()
                .map(subjects::Process::from)
        })
        .flatten();

    let mut probe = ProbeProcess::start(shared, &topology, slot.access, raw)?;
    t.marks.probe_ns = mono_ns();
    sleep_s(scenario.warm_s);
    // A process the client started that the trial must stop too: a
    // Rivulet that took over in an upgrade.
    let mut successor: Option<u32> = None;
    let mut replace = |client: &mut Process| -> Result<(), String> {
        match slot.kind {
            Kind::Rivulet => {
                let drain = match scenario.fault {
                    Fault::Upgrade { drain_s } => drain_s,
                    _ => 600,
                };
                let mut command =
                    topology.exec_in(&topology.client, &slot.program.display().to_string());
                subjects::rivulet_dirs(&mut command, &work.join("client"));
                let out = command
                    .args(["--json", "upgrade", "--drain-timeout", &drain.to_string()])
                    .stdin(Stdio::null())
                    .output()
                    .map_err(|e| format!("rivulet upgrade: {e}"))?;
                let reply: serde_json::Value =
                    serde_json::from_slice(&out.stdout).map_err(|e| {
                        format!(
                            "rivulet upgrade: {e}: {}",
                            String::from_utf8_lossy(&out.stderr)
                        )
                    })?;
                // A kernel from before `--json` printed only the result.
                let result = reply.get("result").unwrap_or(&reply);
                let pid = result["new_pid"]
                    .as_u64()
                    .ok_or_else(|| format!("rivulet upgrade failed: {reply}"))?;
                successor = Some(pid as u32);
                Ok(())
            }
            Kind::SingBox => {
                client.stop(Duration::from_secs(5));
                *client = subjects::start_client(
                    &topology,
                    slot.kind,
                    slot.access,
                    &slot.program,
                    &shared.pki.ca_pem,
                    &work.join("client"),
                    &client_log,
                )?;
                subjects::wait_for(client, READY_TIMEOUT, || {
                    subjects::check_path(&topology, slot.access)
                })
                .map(drop)
                .map_err(|e| format!("client after the restart: {e}"))
            }
        }
    };
    let fault = inject(
        scenario,
        &topology,
        &mode,
        &mut client,
        &mut node,
        &mut probe,
        &start_node,
        &mut replace,
        t,
    );
    drop(replace);
    let stop_successor = |pid: Option<u32>| {
        if let Some(pid) = pid.and_then(|p| rustix::process::Pid::from_raw(p as i32)) {
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while rustix::process::test_kill_process(pid).is_ok()
                && std::time::Instant::now() < deadline
            {
                std::thread::sleep(Duration::from_millis(20));
            }
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
        }
    };
    if let Err(e) = fault {
        let _ = probe.finish();
        stop_successor(successor);
        return Err(format!("fault: {e}"));
    }
    sleep_s(scenario.after_s);
    t.marks.end_ns = mono_ns();
    let records = probe.finish();
    // After an upgrade the old process only finishes its connections; it
    // may be gone.
    if successor.is_none() && !client.alive() {
        return Err(format!(
            "the client exited during the trial (log: {})",
            client_log.display()
        ));
    }
    if shared.insight && slot.kind == Kind::Rivulet {
        let path = shared.out.join("raw").join(format!("{name}.insight.json"));
        let snapshot = insight_snapshot(slot, &work.join("client"), &records);
        if let Err(e) = fs::write(&path, snapshot.to_string()) {
            eprintln!("save {}: {e}", path.display());
        }
    }
    client.stop(Duration::from_secs(5));
    stop_successor(successor);
    node.stop(Duration::from_secs(5));
    Ok(records)
}

/// Query only the trial's isolated control socket, after timing has stopped.
/// A short trial has no historical baseline. Record probe outcomes alongside
/// the daemon's replies, without treating a request as one completed flow.
fn insight_snapshot(slot: &Slot, work: &Path, records: &[Record]) -> serde_json::Value {
    use serde_json::json;
    let read = |args: &[&str]| {
        let mut command = std::process::Command::new(&slot.program);
        crate::guard::mark(&mut command);
        subjects::rivulet_dirs(&mut command, work);
        match command.arg("--json").args(args).output() {
            Ok(out) => serde_json::from_slice(&out.stdout).unwrap_or_else(
                |_| json!({"error": format!("invalid control reply ({})", out.status)}),
            ),
            Err(e) => json!({"error": e.to_string()}),
        }
    };
    let mut requests = 0u64;
    let mut failed = 0u64;
    let mut failures = BTreeMap::<_, BTreeMap<_, u64>>::new();
    for record in records {
        if let Record::Request {
            ok, long, error, ..
        } = record
        {
            requests += 1;
            if !ok {
                failed += 1;
                let kind = if long.is_some() { "long" } else { "fresh" };
                let stage = error
                    .as_deref()
                    .and_then(|e| e.split_once(':'))
                    .map_or("unknown", |(s, _)| s);
                *failures.entry(kind).or_default().entry(stage).or_default() += 1;
            }
        }
    }
    json!({
        "probe": {"requests": requests, "failed": failed, "failures_by_stage": failures},
        "services": read(&["insight", "sites"]),
        "outbounds": read(&["insight", "outbounds"]),
        "conclusions": read(&["networks", "conclusions"]),
    })
}

#[allow(clippy::too_many_arguments)]
fn inject(
    scenario: &Scenario,
    topology: &Topology,
    mode: &DnsMode,
    client: &mut Process,
    node: &mut Process,
    probe: &mut ProbeProcess,
    start_node: &dyn Fn() -> Result<Process, String>,
    replace_client: &mut dyn FnMut(&mut Process) -> Result<(), String>,
    t: &mut Trial,
) -> Result<(), String> {
    use rustix::process::Signal;
    let now = mono_ns;
    match scenario.fault {
        Fault::Sleep {
            frozen_s,
            nat_reset,
        } => {
            probe.pause()?;
            t.marks.fault_ns = now();
            client.signal(Signal::STOP);
            topology.quiet_access()?;
            if nat_reset {
                topology.flush_conntrack()?;
            }
            sleep_s(frozen_s);
            if nat_reset {
                topology.flush_conntrack()?;
            }
            topology.clear_rules()?;
            client.signal(Signal::CONT);
            t.marks.restore_ns = now();
            probe.send("resume");
        }
        Fault::SwitchInterface => {
            t.marks.fault_ns = now();
            topology.drop_wan0()?;
            t.marks.restore_ns = t.marks.fault_ns;
        }
        Fault::ChangeAddress => {
            t.marks.fault_ns = now();
            topology.readdress_wan0()?;
            t.marks.restore_ns = t.marks.fault_ns;
        }
        Fault::ChangeDns => {
            t.marks.fault_ns = now();
            topology.silence_dns_a()?;
            topology.set_resolv(addr::DNS_B)?;
            t.marks.restore_ns = t.marks.fault_ns;
        }
        Fault::NodeRestart { down_s } => {
            t.marks.fault_ns = now();
            node.stop(Duration::from_secs(5));
            sleep_s(down_s);
            *node = start_node()?;
            t.marks.restore_ns = now();
        }
        Fault::NodeBlackhole { duration_s } => {
            t.marks.fault_ns = now();
            topology.blackhole_node()?;
            sleep_s(duration_s);
            topology.clear_rules()?;
            t.marks.restore_ns = now();
        }
        Fault::LossJitter {
            duration_s,
            delay_ms,
            jitter_ms,
            loss_pct,
        } => {
            t.marks.fault_ns = now();
            topology.netem(delay_ms, jitter_ms, loss_pct)?;
            sleep_s(duration_s);
            topology.clear_netem()?;
            t.marks.restore_ns = now();
        }
        Fault::Upgrade { .. } => {
            t.marks.fault_ns = now();
            replace_client(client)?;
            t.marks.restore_ns = now();
        }
        Fault::Captive { duration_s, .. } => {
            t.marks.fault_ns = now();
            topology.flush_conntrack()?;
            mode.captive.store(true, Ordering::SeqCst);
            topology.captive()?;
            sleep_s(duration_s);
            topology.clear_rules()?;
            mode.captive.store(false, Ordering::SeqCst);
            t.marks.restore_ns = now();
        }
    }
    Ok(())
}
