//! The kernel replacement protocol is the same over Unix sockets and
//! Windows service pipes. The platform authenticates each incoming stream.
use super::*;
use crate::upgrade::{SupervisorReply, SupervisorRequest, read_line, send_line};
use imp::Stream;
use tokio::io::BufReader;

const RESTART_WAIT: Duration = Duration::from_secs(5);

/// A new kernel taking over from the running one.
pub(super) struct Upgrade {
    new: Proc,
    lines: tokio::io::Lines<BufReader<tokio::io::ReadHalf<Stream>>>,
    write: tokio::io::WriteHalf<Stream>,
    binary: PathBuf,
}

/// Watches a running kernel until it exits, hangs or the supervisor is
/// told to stop. SIGHUP is passed on (the kernel reloads its
/// configuration). Upgrades: the kernel asks on the supervisor socket for
/// a new kernel to take over; once it has, that one is watched, the old one
/// finishes its flows, and the supervisor keeps its process ID.
#[allow(clippy::too_many_arguments)]
pub(super) async fn watch(
    proc: &mut Proc,
    draining: &mut Vec<Proc>,
    kernel: &mut Kernel,
    place: Option<&Rendezvous>,
    policy: &Policy,
    signals: &mut Signals,
    reporter: &mut Reporter,
    answered: bool,
) -> Outcome {
    let mut started = Instant::now();
    let mut ready = answered;
    let mut starting_wait = FIRST_STARTING_CHECK;
    let mut upgrade: Option<Upgrade> = None;
    let socket = kernel.relaunch.paths.socket.clone();
    loop {
        let wait = if ready {
            policy.check_interval
        } else {
            starting_wait
        };
        let probe = async {
            sleep(wait).await;
            check(&socket, policy.hang_timeout).await
        };
        let event = async {
            match &mut upgrade {
                Some(Upgrade { new, lines, .. }) => tokio::select! {
                    status = new.wait() => Event::NewExited(status.ok()),
                    request = read_line::<SupervisorRequest>(lines) => Event::Request(request),
                },
                None => match place {
                    Some(place) => Event::Accepted(place.accept().await.ok()),
                    None => std::future::pending().await,
                },
            }
        };
        let finished = async {
            if draining.is_empty() {
                return std::future::pending().await;
            }
            let waits = draining.iter_mut().map(|p| Box::pin(p.wait()));
            let (_, at, _) = futures_util::future::select_all(waits).await;
            at
        };
        tokio::select! {
            status = proc.wait() => {
                if let Some(mut u) = upgrade.take() {
                    u.new.abandon().await;
                }
                return match status {
                    Ok(status) => Outcome::Exited(status),
                    Err(e) => Outcome::Hung(format!("cannot wait for the kernel: {e}")),
                };
            }
            signal = signals.next() => match signal {
                Sig::Int | Sig::Term => {
                    if let Some(mut u) = upgrade.take() {
                        u.new.abandon().await;
                    }
                    return Outcome::Stop;
                }
                Sig::Hup => proc.reload(),
            },
            () = kernel.abandoned() => {
                if let Some(mut u) = upgrade.take() {
                    u.new.abandon().await;
                }
                return Outcome::Stop;
            }
            answer = probe => {
                starting_wait = (starting_wait * 2).min(STARTING_CHECK);
                match judge(policy, answer, ready, started.elapsed()) {
                    Probe::Answered => {
                        if !ready {
                            ready = true;
                            info!("supervisor: the kernel answers");
                            reporter.set("running", Some(proc.pid));
                        }
                    }
                    Probe::Waiting => {}
                    Probe::Hung(why) => return Outcome::Hung(why),
                }
            }
            event = event => match event {
            Event::Accepted(accepted) => {
                if let Some(stream) = accepted {
                    match answer(stream, kernel, reporter).await {
                        Some(Asked::Upgrade(u)) => upgrade = Some(*u),
                        Some(Asked::Restart(binary)) => return Outcome::Restart(binary),
                        None => {}
                    }
                }
            }
            Event::NewExited(status) => {
                if let Some(mut u) = upgrade.take() {
                    let reason = status.map_or_else(
                        || "it exited".to_string(),
                        |s| exit_reason(s, &u.new.kept.lock().unwrap()),
                    );
                    warn!("supervisor: the new kernel exited during the upgrade: {reason}");
                    let _ = send_line(&mut u.write, &SupervisorReply::Exited(reason)).await;
                }
            }
            Event::Request(request) => match request {
                Some(SupervisorRequest::Committed) => {
                    let Some(u) = upgrade.take() else { continue };
                    info!("supervisor: kernel {} took over from kernel {}", u.new.pid, proc.pid);
                    draining.push(std::mem::replace(proc, u.new));
                    reporter.set("running", Some(proc.pid));
                    started = Instant::now();
                    ready = true;
                    #[cfg(unix)]
                    imp::reexec(&u.binary, proc, draining, &kernel.keeper);
                    kernel.exe = u.binary;
                }
                Some(SupervisorRequest::Abandon) | None => {
                    if let Some(mut u) = upgrade.take() {
                        info!("supervisor: the upgrade was abandoned; stopping kernel {}", u.new.pid);
                        u.new.abandon().await;
                    }
                }
                Some(
                    SupervisorRequest::Spawn { .. }
                    | SupervisorRequest::Restart { .. }
                    | SupervisorRequest::Unblock,
                ) => {}
            },
            },
            at = finished => {
                let mut done = draining.remove(at);
                if let Ok(status) = done.wait().await {
                    info!("supervisor: the old kernel {} exited ({status})", done.pid);
                }
            }
        }
    }
}

/// Something about an upgrade happened.
enum Event {
    /// A kernel connected to the supervisor socket.
    Accepted(Option<Stream>),
    /// The new kernel exited.
    NewExited(Option<ExitStatus>),
    /// The old kernel said how the upgrade went.
    Request(Option<SupervisorRequest>),
}

/// What a kernel asked on the supervisor socket.
pub(super) enum Asked {
    /// Start a new kernel to take over.
    Upgrade(Box<Upgrade>),
    /// Restart on this executable, now that the kernel closed the
    /// connection.
    Restart(PathBuf),
}

/// Answers a request on the supervisor socket: a kernel's to start a new
/// one for an upgrade or to restart on a new executable, or a cleanup's to
/// let traffic through.
pub(super) async fn answer(stream: Stream, kernel: &Kernel, reporter: &Reporter) -> Option<Asked> {
    if !imp::authorized(&stream, reporter) {
        return None;
    }
    let (read, mut write) = tokio::io::split(stream);
    let mut lines = BufReader::new(read).lines();
    let (binary, takeover) = match read_line::<SupervisorRequest>(&mut lines).await? {
        SupervisorRequest::Spawn { binary, takeover } => (binary, takeover),
        SupervisorRequest::Restart { binary } => {
            if !binary.is_file() {
                let reason = format!("{} is not a file", binary.display());
                let _ = send_line(&mut write, &SupervisorReply::Failed(reason)).await;
                return None;
            }
            let _ = send_line(&mut write, &SupervisorReply::Restarting).await;
            // The kernel closes the connection once its caller has the
            // answer.
            let _ = timeout(RESTART_WAIT, lines.next_line()).await;
            return Some(Asked::Restart(binary));
        }
        SupervisorRequest::Unblock => {
            info!("supervisor: asked to let traffic through");
            kernel.keeper.lift();
            reporter.tell_blocked();
            let _ = send_line(&mut write, &SupervisorReply::Unblocked).await;
            return None;
        }
        SupervisorRequest::Committed | SupervisorRequest::Abandon => return None,
    };
    #[cfg(windows)]
    if crate::upgrade::windows::checked_binary(&binary).is_err() {
        let _ = send_line(
            &mut write,
            &SupervisorReply::Failed("untrusted service program".into()),
        )
        .await;
        return None;
    }
    let args = kernel
        .relaunch
        .run_args(Some(std::process::id()), Some(&takeover));
    match Proc::spawn(&binary, args, &kernel.keeper) {
        Ok(new) => {
            info!(
                "supervisor: upgrade: started kernel {} from {}",
                new.pid,
                binary.display()
            );
            let _ = send_line(&mut write, &SupervisorReply::Spawned(new.pid)).await;
            Some(Asked::Upgrade(Box::new(Upgrade {
                new,
                lines,
                write,
                binary,
            })))
        }
        Err(e) => {
            let _ = send_line(&mut write, &SupervisorReply::Failed(e.to_string())).await;
            None
        }
    }
}
