//! The user's proxy settings. They belong to a user, not to a network
//! service as on macOS: a backup's service is the user's security
//! identifier. Only a process of that user can change them, so a service
//! starts this program as the user for each change ([`serve`]).
use crate::{
    Error, Journal,
    journal::{Change, EntryId},
    system_proxy::{ProxyBackup, ProxyEndpoint, ProxyService, ProxyStatus, ProxyTarget},
};
use rivulet_windows::{proxy::ProxySettings, session, user};
use serde::{Deserialize, Serialize};
use std::{
    io::{self, Read, Write},
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};

/// The argument that makes this program do what [`serve`] says.
pub const PROXY_HELPER: &str = "user-proxy";

/// How [`ProxySettings`] are kept in the journal.
#[derive(Serialize, Deserialize)]
struct Saved {
    manual: bool,
    server: Option<String>,
    bypass: Option<String>,
    script: bool,
    script_url: Option<String>,
    detect: bool,
}

impl From<ProxySettings> for Saved {
    fn from(settings: ProxySettings) -> Self {
        Self {
            manual: settings.manual,
            server: settings.server,
            bypass: settings.bypass,
            script: settings.script,
            script_url: settings.script_url,
            detect: settings.detect,
        }
    }
}
impl From<Saved> for ProxySettings {
    fn from(saved: Saved) -> Self {
        Self {
            manual: saved.manual,
            server: saved.server,
            bypass: saved.bypass,
            script: saved.script,
            script_url: saved.script_url,
            detect: saved.detect,
        }
    }
}

fn encode(settings: &ProxySettings) -> Result<Vec<u8>, Error> {
    serde_json::to_vec(&Saved::from(settings.clone()))
        .map_err(|e| Error::sys("encode system proxy backup", io::Error::from(e)))
}

fn decode(bytes: &[u8]) -> Result<ProxySettings, Error> {
    serde_json::from_slice::<Saved>(bytes)
        .map(Into::into)
        .map_err(|e| Error::sys("decode system proxy backup", io::Error::from(e)))
}

/// Runs as the user: makes the settings on `input`, if there are any, the
/// user's, and writes the ones in effect to `output`.
pub fn serve(mut input: impl Read, mut output: impl Write) -> io::Result<()> {
    let mut request = Vec::new();
    input.read_to_end(&mut request)?;
    if !request.is_empty() {
        let settings: Saved = serde_json::from_slice(&request)?;
        ProxySettings::from(settings).write()?;
    }
    serde_json::to_writer(&mut output, &Saved::from(ProxySettings::read()?))?;
    output.flush()
}

/// The user whose settings are changed: the one this process runs as, or for
/// a service the one at the computer.
fn owner() -> Result<String, Error> {
    if session::is_system() {
        return user::active().ok_or(Error::UserAway(
            "find the user of the system proxy settings",
        ));
    }
    user::current().map_err(Error::at("find the current user"))
}

/// What a helper read last, and for whom. Whoever watches the state asks
/// often, and each answer costs a process.
static READ: Mutex<Option<(Instant, String, ProxySettings)>> = Mutex::new(None);
const FRESH: Duration = Duration::from_secs(2);

fn help(owner: &str, settings: Option<&ProxySettings>) -> io::Result<ProxySettings> {
    let mut last = READ.lock().unwrap();
    if settings.is_none()
        && let Some((at, user, settings)) = &*last
        && user == owner
        && at.elapsed() < FRESH
    {
        return Ok(settings.clone());
    }
    *last = None;
    let input = match settings {
        Some(settings) => serde_json::to_vec(&Saved::from(settings.clone()))?,
        None => Vec::new(),
    };
    let output = session::run_as(owner, &std::env::current_exe()?, &[PROXY_HELPER], &input)?;
    let settings = ProxySettings::from(serde_json::from_slice::<Saved>(&output)?);
    *last = Some((Instant::now(), owner.to_owned(), settings.clone()));
    Ok(settings)
}

fn is_own(owner: &str) -> Result<bool, Error> {
    let current = user::current().map_err(Error::at("find the current user"))?;
    Ok(owner == current)
}

fn read(owner: &str) -> Result<ProxySettings, Error> {
    if is_own(owner)? {
        ProxySettings::read()
    } else {
        help(owner, None)
    }
    .map_err(reaching("read system proxy settings"))
}

fn write(owner: &str, settings: &ProxySettings) -> Result<(), Error> {
    if is_own(owner)? {
        settings.write()
    } else {
        help(owner, Some(settings)).map(drop)
    }
    .map_err(reaching("change system proxy settings"))
}

/// What an error of the user's helper means for `operation`.
fn reaching(operation: &'static str) -> impl FnOnce(io::Error) -> Error {
    move |e| match e.kind() {
        io::ErrorKind::NotFound => Error::UserAway(operation),
        _ => Error::sys(operation, e),
    }
}

pub(crate) fn user() -> Option<String> {
    session::is_system().then(user::active).flatten()
}

/// For a service: calls `changed` some time after another user than `served`
/// came to the computer, for the proxy to follow, until it returns `None`.
/// When it says `false`, it is called again a little later.
pub(crate) fn follow_user(
    served: Option<String>,
    changed: impl Fn(bool) -> Option<bool> + Send + 'static,
) -> bool {
    if !session::is_system() {
        return false;
    }
    let watch = thread::Builder::new().name("proxy-user".into()).spawn(|| {
        follow(served, changed, user::active, thread::sleep, || {
            session::wait_for_change().is_ok()
        });
    });
    watch.is_ok()
}

/// Looks once before it waits for the first change: the user may have come
/// since `served` was found out.
fn follow(
    mut served: Option<String>,
    changed: impl Fn(bool) -> Option<bool>,
    active: impl Fn() -> Option<String>,
    sleep: impl Fn(Duration),
    wait_for_change: impl Fn() -> bool,
) {
    /// A session takes a moment to be ready.
    const TRIES: [u64; 4] = [1, 3, 10, 30];
    loop {
        for (i, wait) in TRIES.into_iter().enumerate() {
            sleep(Duration::from_secs(wait));
            let now = active();
            if now.is_none() || now == served {
                served = now;
                break;
            }
            match changed(i + 1 == TRIES.len()) {
                None => return,
                Some(true) => {
                    served = now;
                    break;
                }
                Some(false) => {}
            }
        }
        if !wait_for_change() {
            return;
        }
    }
}

/// The settings hold on every network.
pub(crate) fn follow_service(_: &Journal, _: ProxyTarget) -> Result<bool, Error> {
    Ok(false)
}

fn install(original: &ProxySettings, target: ProxyTarget) -> ProxySettings {
    ProxySettings {
        manual: true,
        server: Some(target.address.to_string()),
        script: false,
        detect: false,
        // The hosts the user reaches directly stay direct, and a script's
        // address is kept as the settings page does.
        ..original.clone()
    }
}

/// `current` without what the backup installed. What someone changed since
/// is kept, each setting together with its switch.
fn restore(current: &ProxySettings, backup: &ProxyBackup) -> Result<ProxySettings, Error> {
    let installed = decode(&backup.installed)?;
    let original = match &backup.original {
        Some(bytes) => decode(bytes)?,
        None => ProxySettings::default(),
    };
    let mut result = current.clone();
    if (current.manual, &current.server) == (installed.manual, &installed.server) {
        result.manual = original.manual;
        result.server = original.server;
    }
    if (current.script, &current.script_url) == (installed.script, &installed.script_url) {
        result.script = original.script;
        result.script_url = original.script_url;
    }
    if current.detect == installed.detect {
        result.detect = original.detect;
    }
    Ok(result)
}

fn owns(owner: &str, current: &ProxySettings, changes: &[(EntryId, Vec<ProxyBackup>)]) -> bool {
    changes
        .iter()
        .rev()
        .flat_map(|(_, backups)| backups)
        .find(|backup| backup.service == owner)
        .and_then(|backup| decode(&backup.installed).ok())
        .is_some_and(|installed| in_effect(current, &installed))
}

fn in_effect(current: &ProxySettings, installed: &ProxySettings) -> bool {
    current.manual && current.server == installed.server && !current.script && !current.detect
}

pub(crate) const SUPPORTED: bool = true;

pub(crate) fn status(journal: Option<&Journal>) -> Result<Option<ProxyStatus>, Error> {
    let owner = owner()?;
    let current = read(&owner)?;
    let changes = journal.map(Journal::proxy_changes).unwrap_or_default();
    let endpoint = |scheme| match current.server_for(scheme) {
        Some((host, port)) => ProxyEndpoint {
            enabled: current.manual,
            host: Some(host),
            port,
        },
        None => ProxyEndpoint::default(),
    };
    Ok(Some(ProxyStatus {
        http: endpoint("http"),
        https: endpoint("https"),
        socks: endpoint("socks"),
        pac_enabled: current.script,
        auto_discovery: current.detect,
        owned: owns(&owner, &current, &changes),
        services: vec![ProxyService {
            name: user::name(&owner),
            id: owner,
        }],
    }))
}

pub(super) fn revert(backups: &[ProxyBackup]) -> Result<(), Error> {
    for backup in backups.iter().rev() {
        let current = read(&backup.service)?;
        let restored = restore(&current, backup)?;
        if restored != current {
            write(&backup.service, &restored)?;
        }
    }
    Ok(())
}

pub(crate) fn switch(
    journal: &Journal,
    target: Option<ProxyTarget>,
    only_if_owned: bool,
    save: impl FnOnce() -> io::Result<()>,
) -> Result<(), Error> {
    let save = || {
        save().map_err(Error::at(if only_if_owned {
            "save the configuration"
        } else {
            "save capture state"
        }))
    };
    let old = journal.proxy_changes();
    if old.is_empty() && (target.is_none() || only_if_owned) {
        return save();
    }
    let owner = match owner() {
        Ok(owner) => Some(owner),
        // Nobody to set it for, and to undo what can be.
        Err(Error::UserAway(_)) if target.is_none() => None,
        Err(e) => return Err(e),
    };
    let before = owner.as_deref().map(read).transpose()?;
    if only_if_owned
        && !owner
            .as_deref()
            .zip(before.as_ref())
            .is_some_and(|(owner, before)| owns(owner, before, &old))
    {
        return save();
    }
    let mut after = before.clone();
    // Of users who are not logged in: undone when they are again.
    let mut away = Vec::new();
    for (id, backups) in old.iter().rev() {
        for backup in backups {
            if let Some(after) = after
                .as_mut()
                .filter(|_| Some(&backup.service) == owner.as_ref())
            {
                *after = restore(after, backup)?;
                continue;
            }
            match revert(std::slice::from_ref(backup)) {
                Err(Error::UserAway(_)) => away.push(*id),
                result => result?,
            }
        }
    }
    let (Some(owner), Some(before), Some(mut after)) = (owner, before, after) else {
        save()?;
        forget(journal, old, &away);
        return Ok(());
    };
    let mut recorded = None;
    if let Some(target) = target {
        let installed = install(&after, target);
        recorded = Some(journal.record(Change::SystemProxy {
            services: vec![ProxyBackup {
                service: owner.clone(),
                original: Some(encode(&after)?),
                installed: encode(&installed)?,
            }],
        })?);
        after = installed;
    }
    let change = || {
        if before != after {
            write(&owner, &after)?;
        }
        // A policy may override what a user sets.
        if target.is_some() && !in_effect(&read(&owner)?, &after) {
            return Err(Error::sys(
                "verify effective system proxy settings",
                io::Error::other("Windows did not activate the requested proxy"),
            ));
        }
        save()
    };
    if let Err(error) = change() {
        if before != after
            && let Err(rollback) = write(&owner, &before)
        {
            // The record stays, to undo what is left.
            return Err(Error::sys(
                "roll back system proxy settings",
                io::Error::other(format!("{error}; rollback failed: {rollback}")),
            ));
        }
        if let Some(id) = recorded {
            let _ = journal.forget(id);
        }
        return Err(error);
    }
    forget(journal, old, &away);
    Ok(())
}

fn forget(journal: &Journal, old: Vec<(EntryId, Vec<ProxyBackup>)>, away: &[EntryId]) {
    for (id, _) in old {
        if !away.contains(&id) {
            // A leftover entry is safe to retry: restoration checks ownership.
            let _ = journal.forget(id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    /// What `follow` did when `users` were at the computer one after the
    /// other, of whom the first was `served`, and `works` said which calls
    /// succeed: whom it served, and whether that call was the last try.
    fn followed(
        served: Option<&str>,
        users: &[Option<&str>],
        works: impl Fn(usize) -> bool,
    ) -> Vec<(String, bool)> {
        let at = Cell::new(0);
        let calls = RefCell::new(Vec::new());
        let active = || users[at.get()].map(str::to_owned);
        follow(
            served.map(str::to_owned),
            |last| {
                calls.borrow_mut().push((active().unwrap(), last));
                Some(works(calls.borrow().len() - 1))
            },
            active,
            |_| {},
            || {
                at.set(at.get() + 1);
                at.get() < users.len()
            },
        );
        calls.into_inner()
    }

    #[test]
    fn the_proxy_follows_who_is_at_the_computer() {
        let (a, b) = (Some("a"), Some("b"));
        let call = |user: &str, last| (user.to_owned(), last);
        // Started before anyone logged in, as after the computer starts.
        assert_eq!(followed(None, &[None, a, a], |_| true), [call("a", false)]);
        // Logged in between the start's attempt and this.
        assert_eq!(followed(None, &[a, a], |_| true), [call("a", false)]);
        assert_eq!(followed(a, &[a, a, None, a], |_| true), [call("a", false)]);
        assert_eq!(
            followed(a, &[a, b, a], |_| true),
            [call("b", false), call("a", false)]
        );
        // The last try says so, and the next change starts over.
        assert_eq!(
            followed(None, &[a, a], |i| i == 4),
            [
                call("a", false),
                call("a", false),
                call("a", false),
                call("a", true),
                call("a", false)
            ]
        );
    }

    #[test]
    fn restores_what_was_there_and_keeps_an_external_edit() {
        let original = ProxySettings {
            manual: false,
            server: Some("before.test:3128".into()),
            bypass: Some("*.corp;<local>".into()),
            script: true,
            script_url: Some("http://pac.test/a.pac".into()),
            detect: true,
        };
        let target = ProxyTarget {
            address: "[::1]:7890".parse().unwrap(),
            socks: true,
        };
        let installed = install(&original, target);
        assert!(in_effect(&installed, &installed));
        assert_eq!(installed.server.as_deref(), Some("[::1]:7890"));
        assert_eq!(installed.bypass, original.bypass);
        let backup = ProxyBackup {
            service: "S-1-5-18".into(),
            original: Some(encode(&original).unwrap()),
            installed: encode(&installed).unwrap(),
        };
        assert_eq!(restore(&installed, &backup).unwrap(), original);

        let edited = ProxySettings {
            server: Some("user.test:80".into()),
            bypass: None,
            ..installed.clone()
        };
        assert!(!in_effect(&edited, &installed));
        let restored = restore(&edited, &backup).unwrap();
        assert_eq!(
            restored,
            ProxySettings {
                manual: true,
                server: Some("user.test:80".into()),
                bypass: None,
                ..original
            }
        );
        // Restoring again changes nothing the user set.
        assert_eq!(restore(&restored, &backup).unwrap().server, restored.server);
    }
}
