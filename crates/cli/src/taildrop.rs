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

/// Never let a remote name choose a Windows device or an alias of another file.
#[cfg(any(windows, test))]
fn windows_filename(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    !name.contains('?')
        && !name.ends_with('.')
        && !matches!(
            stem.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        )
        && !matches!(
            stem.strip_prefix("LPT")
                .or_else(|| stem.strip_prefix("COM")),
            Some("1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³")
        )
}

/// Once the daemon has taken a file it may be the only copy. Never unlink it
/// on a failed move, even on a volume that does not support hard links.
fn place(tmp: &Path, dir: &Path, name: &str, conflict: Conflict) -> std::io::Result<PathBuf> {
    let mut wanted = name.to_owned();
    for _ in 0..1000 {
        let path = dir.join(&wanted);
        if conflict == Conflict::Overwrite {
            std::fs::rename(tmp, &path)?;
            return Ok(path);
        }
        #[cfg(windows)]
        let placed = rivulet_windows::fs::rename_new(tmp, &path);
        #[cfg(not(windows))]
        let placed = std::fs::hard_link(tmp, &path);
        match placed {
            Ok(()) => {
                #[cfg(not(windows))]
                let _ = std::fs::remove_file(tmp);
                return Ok(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                // Even with --conflict=skip the name can be taken after the
                // check below. Keep both files in that case.
                wanted = rivulet_proto_tailscale::taildrop_next_name(&wanted);
            }
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "no free name",
    ))
}

fn finish_take(
    result: Result<rivulet_control::types::TaildropTaken, ClientError>,
    tmp: &Path,
    dir: &Path,
    name: &str,
    conflict: Conflict,
) -> Result<PathBuf, Failure> {
    match result {
        Ok(_) => place(tmp, dir, name, conflict).map_err(|e| {
            Failure::new(format!(
                "cannot save {name}: {e}. File kept at {}",
                tmp.display()
            ))
        }),
        Err(e @ ClientError::Remote(_)) => {
            // A rejected take leaves the original in the inbox.
            let _ = std::fs::remove_file(tmp);
            Err(rpc(e))
        }
        Err(e) => Err(Failure::new(format!(
            "could not confirm receipt of {name}: {e}. Check the inbox and the possibly incomplete file at {}",
            tmp.display()
        ))),
    }
}

/// Takes one waiting file into `dir`; answers where it went.
async fn take(
    client: &mut Client,
    dir: &Path,
    file: &TaildropFile,
    conflict: Conflict,
) -> Result<Option<PathBuf>, Failure> {
    if !rivulet_proto_tailscale::taildrop_valid_name(&file.name) {
        return Err(Failure::new("invalid file name in the inbox"));
    }
    #[cfg(windows)]
    if !windows_filename(&file.name) {
        return Err(Failure::new(format!(
            "{} is not a Windows file name. Left in the inbox.",
            file.name
        )));
    }
    if conflict == Conflict::Skip && dir.join(&file.name).symlink_metadata().is_ok() {
        return Ok(None);
    }
    // A short independent name also works when the incoming name is 255 bytes.
    // Disarm automatic cleanup before sending: cancellation or a lost reply
    // does not mean the daemon still has its copy.
    let (out, tmp) = tempfile::Builder::new()
        .prefix(".rivulet-")
        .tempfile_in(dir)
        .and_then(|f| f.keep().map_err(|e| e.error))
        .map_err(|e| Failure::new(format!("cannot create a file in {}: {e}", dir.display())))?;
    let params = TaildropTake {
        tag: Some(file.tag.clone()),
        name: file.name.clone(),
        ..TaildropTake::default()
    };
    let result = client
        .call_with_file::<TailscaleFileTake>(&params, Some(&out))
        .await;
    drop(out);
    finish_take(result, &tmp, dir, &file.name, conflict).map(Some)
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

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_control::types::TaildropTaken;

    #[test]
    fn windows_devices_are_not_file_names() {
        for name in [
            "con",
            "nUl.txt",
            "COM2.dat",
            "LPT³.dat",
            "aux .bin",
            "CONOUT$",
            "photo.",
            "file?.zip",
        ] {
            assert!(!windows_filename(name), "{name}");
        }
        for name in ["config", "com10.log", ".env", "photo.jpg", "文档.txt"] {
            assert!(windows_filename(name), "{name}");
        }
    }

    #[test]
    fn collision_after_listing_keeps_both_files() {
        let dir = tempfile::tempdir().unwrap();
        let tmp = dir.path().join("tmp");
        let original = dir.path().join("photo.jpg");
        std::fs::write(&tmp, b"new").unwrap();
        std::fs::write(&original, b"old").unwrap();
        let saved = finish_take(
            Ok(TaildropTaken { size: 3 }),
            &tmp,
            dir.path(),
            "photo.jpg",
            Conflict::Skip,
        )
        .unwrap();
        assert_eq!(saved, dir.path().join("photo (1).jpg"));
        assert_eq!(std::fs::read(saved).unwrap(), b"new");
        assert_eq!(std::fs::read(original).unwrap(), b"old");
        assert!(!tmp.exists());
    }

    #[test]
    fn rejected_take_removes_staging_file() {
        let dir = tempfile::tempdir().unwrap();
        let tmp = dir.path().join("tmp");
        std::fs::write(&tmp, b"partial").unwrap();
        let rejected = rivulet_control::RpcError::new(rivulet_control::ErrorCode::NotFound, "gone");
        finish_take(
            Err(ClientError::Remote(rejected)),
            &tmp,
            dir.path(),
            "photo.jpg",
            Conflict::Rename,
        )
        .unwrap_err();
        assert!(dir.path().read_dir().unwrap().next().is_none());
    }

    #[test]
    fn failed_move_and_lost_reply_keep_the_copy() {
        let dir = tempfile::tempdir().unwrap();
        let tmp = dir.path().join("tmp");
        std::fs::write(&tmp, b"file").unwrap();
        for result in [
            Ok(TaildropTaken { size: 4 }),
            Err(ClientError::Protocol("lost reply".into())),
        ] {
            let error = finish_take(
                result,
                &tmp,
                &dir.path().join("gone"),
                "photo.jpg",
                Conflict::Overwrite,
            )
            .unwrap_err();
            assert!(error.message().unwrap().contains(&*tmp.to_string_lossy()));
            assert_eq!(std::fs::read(&tmp).unwrap(), b"file");
        }
    }
}
