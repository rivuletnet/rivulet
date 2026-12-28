//! `rivulet tailscale file`: Taildrop from the command line.
//!
//! The daemon may run as root, so this command opens the files: the ones
//! it sends with this user's permissions, and the ones it gets as this
//! user's own, in a directory this user can write. It passes the open
//! files with the requests (`tailscale.file.send`, `tailscale.file.take`).
use crate::{
    Context, Failure,
    args::{Conflict, FileAction},
    client::{connect, remote, transport},
    output, print,
};
use futures_util::StreamExt;
use rivulet_control::{
    Client, ClientError, Event, EventKind, Notice, Update,
    methods::{
        TailscaleFileCancel, TailscaleFileList, TailscaleFileSend, TailscaleFileTake,
        TailscaleStatusMethod,
    },
    types::{
        Subscribe, TaildropCancel, TaildropFile, TaildropQuery, TaildropSend, TaildropSendState,
        TaildropSending, TaildropTake, TailscaleQuery,
    },
};
use std::{
    fs::File,
    io::{IsTerminal as _, Write as _},
    path::{Path, PathBuf},
};

fn rpc(e: ClientError) -> Failure {
    match e {
        ClientError::Remote(e) => remote(e, None),
        e => transport(e),
    }
}

pub(crate) async fn run(
    ctx: &Context,
    client: Client,
    action: FileAction,
    json: bool,
) -> Result<(), Failure> {
    match action {
        FileAction::Cp {
            targets: true,
            endpoint,
            ..
        } => list_targets(client, endpoint, json).await,
        FileAction::Cp {
            args,
            name,
            endpoint,
            ..
        } => cp(ctx, client, args, name, endpoint, json).await,
        FileAction::Get {
            directory,
            wait,
            keep,
            conflict,
            endpoint,
        } => {
            get(
                ctx, client, &directory, wait, keep, conflict, endpoint, json,
            )
            .await
        }
    }
}

/// `cp --targets`: the peers files can go to.
async fn list_targets(mut client: Client, tag: Option<String>, json: bool) -> Result<(), Failure> {
    let list = client
        .call::<TailscaleStatusMethod>(&TailscaleQuery { tag })
        .await
        .map_err(rpc)?;
    if json {
        let targets: Vec<_> = list
            .iter()
            .flat_map(|s| s.peers.iter().filter(|p| p.taildrop_target))
            .collect();
        return print(&format!(
            "{}\n",
            serde_json::to_string(&targets).unwrap_or_default()
        ));
    }
    let mut out = String::new();
    for s in &list {
        if s.taildrop.as_ref().is_some_and(|t| !t.enabled) {
            out.push_str(&format!(
                "{}: the tailnet does not enable file sharing for this device\n",
                s.tag
            ));
            continue;
        }
        for p in s.peers.iter().filter(|p| p.taildrop_target) {
            let online = match p.online {
                Some(true) => "",
                Some(false) => "  offline",
                None => "",
            };
            out.push_str(&format!(
                "{}  {}  {}{online}\n",
                p.name,
                p.addresses.first().map(String::as_str).unwrap_or("-"),
                p.os
            ));
        }
    }
    if out.is_empty() {
        out.push_str("no device can receive files from this one\n");
    }
    print(&out)
}

/// An identifier for a transfer this command starts.
fn transfer_id(index: usize) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!("cli-{}-{nanos:x}-{index}", std::process::id())
}

/// One progress line, rewritten in place on a terminal.
fn progress_line(t: &TaildropSending) -> String {
    let percent = t
        .sent
        .saturating_mul(100)
        .checked_div(t.size)
        .unwrap_or(100);
    format!(
        "{}  {} / {}  {percent}%",
        t.name,
        output::bytes(t.sent),
        output::bytes(t.size)
    )
}

async fn cp(
    ctx: &Context,
    mut client: Client,
    mut args: Vec<String>,
    name: Option<String>,
    tag: Option<String>,
    json: bool,
) -> Result<(), Failure> {
    let usage = || Failure::new("usage: rivulet tailscale file cp <file>... <device>:");
    let target = match args.pop() {
        Some(last) if last.ends_with(':') && last.len() > 1 => {
            last.trim_end_matches(':').to_owned()
        }
        _ => return Err(usage()),
    };
    if args.is_empty() {
        return Err(usage());
    }
    if name.is_some() && args.len() > 1 {
        return Err(Failure::new("--name names one file; give one file"));
    }
    // Open everything first, with this user's permissions.
    let mut files = Vec::new();
    for arg in &args {
        let path = Path::new(arg);
        let file = File::open(path).map_err(|e| Failure::new(format!("cannot open {arg}: {e}")))?;
        let meta = file
            .metadata()
            .map_err(|e| Failure::new(format!("cannot read {arg}: {e}")))?;
        if !meta.is_file() {
            return Err(Failure::new(format!("{arg} is not a regular file")));
        }
        let saved = match &name {
            Some(n) => n.clone(),
            None => path
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::to_owned)
                .ok_or_else(|| Failure::new(format!("{arg}: the file name is not UTF-8")))?,
        };
        if !rivulet_proto_tailscale::taildrop_valid_name(&saved) {
            return Err(Failure::new(format!(
                "'{saved}' is not a valid name for the device (no slashes, \\ : * \" < > |, or spaces at the ends); use --name"
            )));
        }
        files.push((file, saved));
    }
    // Follow the transfers on a second connection, subscribed before any
    // starts.
    let events = connect(ctx)
        .await?
        .subscribe(Subscribe {
            kinds: vec![EventKind::TaildropSending],
            device: None,
        })
        .await
        .map_err(rpc)?;
    let mut events = std::pin::pin!(events);
    let mut interrupt = std::pin::pin!(tokio::signal::ctrl_c());
    let terminal = std::io::stderr().is_terminal() && !json;
    for (index, (file, saved)) in files.iter().enumerate() {
        let id = transfer_id(index);
        let params = TaildropSend {
            tag: tag.clone(),
            target: target.clone(),
            name: saved.clone(),
            id: Some(id.clone()),
            ..TaildropSend::default()
        };
        client
            .call_with_file::<TailscaleFileSend>(&params, Some(file))
            .await
            .map_err(rpc)?;
        let done = loop {
            tokio::select! {
                _ = &mut interrupt => {
                    let cancel = TaildropCancel { tag: tag.clone(), id: id.clone() };
                    let _ = client.call::<TailscaleFileCancel>(&cancel).await;
                    if terminal {
                        let _ = writeln!(std::io::stderr());
                    }
                    return Err(Failure::new("canceled"));
                }
                item = events.next() => match item {
                    None => return Err(Failure::new("the daemon closed the event stream")),
                    Some(Err(e)) => return Err(transport(e)),
                    Some(Ok(Update::Event(Notice { event: Event::TaildropSending(t), .. }))) if t.id == id => {
                        if t.state != TaildropSendState::Sending {
                            break t;
                        }
                        if terminal {
                            let _ = write!(std::io::stderr(), "\r\x1b[K{}", progress_line(&t));
                        }
                    }
                    Some(Ok(_)) => {}
                },
            }
        };
        if terminal {
            let _ = write!(std::io::stderr(), "\r\x1b[K");
        }
        if json && done.state == TaildropSendState::Done {
            print(&format!(
                "{}\n",
                serde_json::to_string(&done).unwrap_or_default()
            ))?;
        }
        match done.state {
            TaildropSendState::Done => {
                if !json {
                    print(&format!(
                        "sent {} ({}) to {}\n",
                        done.name,
                        output::bytes(done.size),
                        done.target
                    ))?;
                }
            }
            TaildropSendState::Canceled => {
                return Err(Failure::new(format!("{}: canceled", done.name)));
            }
            _ => {
                return Err(Failure::new(format!(
                    "{}: {}",
                    done.name,
                    done.error.as_deref().unwrap_or("sending failed")
                )));
            }
        }
    }
    Ok(())
}

/// A file created next to `dir/name` for the copy, removed if it is left.
struct Temporary {
    path: PathBuf,
    keep: bool,
}

impl Drop for Temporary {
    fn drop(&mut self) {
        if !self.keep {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// Creates a new hidden file in `dir` for a copy.
fn temporary(dir: &Path, name: &str) -> Result<(File, Temporary), Failure> {
    for attempt in 0..100u32 {
        let path = dir.join(format!(".{name}.rivulet-{}-{attempt}", std::process::id()));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => return Ok((file, Temporary { path, keep: false })),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(Failure::new(format!(
                    "cannot create a file in {}: {e}",
                    dir.display()
                )));
            }
        }
    }
    Err(Failure::new(format!(
        "cannot create a file in {}",
        dir.display()
    )))
}

/// Moves `tmp` into place as `name` (or the next free name, for
/// `rename`), never replacing a file unless `overwrite`. Answers with the
/// final path, or `None` when `skip` found the name taken.
fn place(
    tmp: &mut Temporary,
    dir: &Path,
    name: &str,
    conflict: Conflict,
) -> Result<Option<PathBuf>, Failure> {
    let mut wanted = name.to_owned();
    for _ in 0..1000 {
        let path = dir.join(&wanted);
        if conflict == Conflict::Overwrite {
            std::fs::rename(&tmp.path, &path)
                .map_err(|e| Failure::new(format!("cannot write {}: {e}", path.display())))?;
            tmp.keep = true;
            return Ok(Some(path));
        }
        // A hard link never replaces anything.
        match std::fs::hard_link(&tmp.path, &path) {
            Ok(()) => return Ok(Some(path)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                if conflict == Conflict::Skip {
                    return Ok(None);
                }
                wanted = rivulet_proto_tailscale::taildrop_next_name(&wanted);
            }
            Err(e) => {
                return Err(Failure::new(format!(
                    "cannot write {}: {e}",
                    path.display()
                )));
            }
        }
    }
    Err(Failure::new(format!("no free name for {name}")))
}

/// Takes one waiting file into `dir`; answers where it went.
async fn take(
    client: &mut Client,
    dir: &Path,
    file: &TaildropFile,
    conflict: Conflict,
) -> Result<Option<PathBuf>, Failure> {
    if conflict == Conflict::Skip && dir.join(&file.name).symlink_metadata().is_ok() {
        return Ok(None);
    }
    let (out, mut tmp) = temporary(dir, &file.name)?;
    let params = TaildropTake {
        tag: Some(file.tag.clone()),
        name: file.name.clone(),
        ..TaildropTake::default()
    };
    client
        .call_with_file::<TailscaleFileTake>(&params, Some(&out))
        .await
        .map_err(rpc)?;
    let placed = place(&mut tmp, dir, &file.name, conflict)?;
    if placed.is_none() {
        // The name got taken meanwhile: keep the copy rather than lose it.
        let fallback = place(&mut tmp, dir, &file.name, Conflict::Rename)?;
        return Ok(fallback);
    }
    Ok(placed)
}

#[allow(clippy::too_many_arguments)]
async fn get(
    ctx: &Context,
    mut client: Client,
    dir: &Path,
    wait: bool,
    keep: bool,
    conflict: Conflict,
    tag: Option<String>,
    json: bool,
) -> Result<(), Failure> {
    if !dir.is_dir() {
        return Err(Failure::new(format!(
            "{} is not a directory",
            dir.display()
        )));
    }
    // Subscribed before the first listing, so no arrival is missed.
    let mut arrivals = if wait || keep {
        let stream = connect(ctx)
            .await?
            .subscribe(Subscribe {
                kinds: vec![EventKind::TaildropReceived],
                device: None,
            })
            .await
            .map_err(rpc)?;
        Some(Box::pin(stream))
    } else {
        None
    };
    let mut interrupt = std::pin::pin!(tokio::signal::ctrl_c());
    let mut skipped = Vec::new();
    let mut moved = 0usize;
    let skipped_error = |files: &[TaildropFile]| {
        if json {
            Failure::new("destination already exists")
                .with_data(serde_json::json!({"skipped":files}))
        } else {
            Failure::silent()
        }
    };
    loop {
        let waiting = client
            .call::<TailscaleFileList>(&TaildropQuery { tag: tag.clone() })
            .await
            .map_err(rpc)?;
        let fresh: Vec<TaildropFile> = waiting
            .into_iter()
            .filter(|f| !skipped.contains(f))
            .collect();
        for file in &fresh {
            match take(&mut client, dir, file, conflict).await? {
                Some(path) => {
                    moved += 1;
                    if json {
                        print(&format!(
                            "{}\n",
                            serde_json::json!({"name": file.tag, "filename": file.name, "size": file.size, "path": path})
                        ))?;
                    } else {
                        print(&format!(
                            "{}  {}\n",
                            path.display(),
                            output::bytes(file.size)
                        ))?;
                    }
                }
                None if json => skipped.push(file.clone()),
                None => {
                    let _ = writeln!(
                        std::io::stderr(),
                        "rivulet: skipped {}: {} exists (left in the inbox; see --conflict)",
                        file.name,
                        dir.join(&file.name).display()
                    );
                    skipped.push(file.clone());
                }
            }
        }
        let Some(stream) = arrivals.as_mut() else {
            break;
        };
        if wait && !keep && moved > 0 {
            break;
        }
        // Wait for the next arrival.
        loop {
            tokio::select! {
                _ = &mut interrupt => return if skipped.is_empty() { Ok(()) } else { Err(skipped_error(&skipped)) },
                item = stream.next() => match item {
                    None => return Err(Failure::new("the daemon closed the event stream")),
                    Some(Err(e)) => return Err(transport(e)),
                    Some(Ok(Update::Event(Notice { event: Event::TaildropReceived(r), .. })))
                        if tag.as_ref().is_none_or(|t| *t == r.tag) => break,
                    Some(Ok(_)) => {}
                },
            }
        }
    }
    if skipped.is_empty() {
        Ok(())
    } else {
        Err(skipped_error(&skipped))
    }
}
