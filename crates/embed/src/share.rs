//! Handing a configuration to someone: sealed under a passphrase, or
//! straight to a device nearby. In the app's own process, whether the engine
//! runs or not.
use crate::on_own_stack;
use rivulet_share::nearby;
use std::{
    collections::HashMap,
    fmt,
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex, PoisonError},
};

/// A configuration sealed by [`share_seal`].
#[derive(uniffi::Record)]
pub struct SealedShare {
    /// What opens it, to be told apart from it: `k7mp-3xqd-9rwt`.
    pub passphrase: String,
    /// What is sent, as a message or a file: `rivulet-share:….`.
    pub text: String,
}

impl fmt::Debug for SealedShare {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SealedShare")
    }
}

/// What [`share_open`] found.
#[derive(uniffi::Record)]
pub struct OpenedShare {
    /// The configuration's name where it came from; can be empty.
    pub name: String,
    /// The configuration, not checked.
    pub text: String,
}

impl fmt::Debug for OpenedShare {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("OpenedShare")
    }
}

/// Why a sealed configuration was not opened.
#[derive(Debug, thiserror::Error, uniffi::Error)]
#[uniffi(flat_error)]
pub enum ShareError {
    /// There is none in the text.
    #[error("absent")]
    Absent,
    /// Some of it is missing.
    #[error("incomplete")]
    Incomplete,
    /// It takes a newer version to read.
    #[error("newer")]
    Newer,
    /// The passphrase is another one.
    #[error("passphrase")]
    Passphrase,
}

/// Seals a configuration under a new passphrase. Takes a moment.
#[uniffi::export]
pub fn share_seal(name: String, text: String) -> SealedShare {
    let sealed = on_own_stack(|| rivulet_share::seal(&name, &text));
    SealedShare {
        passphrase: sealed.passphrase,
        text: sealed.text,
    }
}

/// Opens a sealed configuration, which can be anywhere in `text`: a text
/// with `rivulet-share:` in it has one. Case, spaces and hyphens of the
/// passphrase do not matter. Takes a moment.
#[uniffi::export]
pub fn share_open(text: String, passphrase: String) -> Result<OpenedShare, ShareError> {
    use rivulet_share::Unopened;
    on_own_stack(|| rivulet_share::open(&text, &passphrase))
        .map(|opened| OpenedShare {
            name: opened.name,
            text: opened.text,
        })
        .map_err(|error| match error {
            Unopened::Absent => ShareError::Absent,
            Unopened::Incomplete => ShareError::Incomplete,
            Unopened::Newer => ShareError::Newer,
            Unopened::Passphrase => ShareError::Passphrase,
        })
}

/// Learns what happens nearby. Called on a thread of [`Nearby`]'s own, one
/// at a time.
#[uniffi::export(with_foreign)]
pub trait NearbyListener: Send + Sync {
    /// One event, as `rivulet share nearby` prints it.
    fn happened(&self, event_json: String);
}

/// Finds devices where the app has to (Android: `NsdManager`), and reports
/// to [`Nearby::saw`], [`Nearby::lost`] and [`Nearby::trouble`]. Called on a
/// thread of [`Nearby`]'s own; must not wait.
#[uniffi::export(with_foreign)]
pub trait NearbyFinder: Send + Sync {
    /// Announces `_rivulet-share._tcp` on `port` with these TXT entries,
    /// under any name, until [`NearbyFinder::hide`].
    fn show(&self, port: u16, txt: HashMap<String, String>);
    /// Ends that.
    fn hide(&self);
    /// Looks for `_rivulet-share._tcp` until [`NearbyFinder::rest`].
    fn look(&self);
    /// Ends that.
    fn rest(&self);
    /// Has a socket use the network under the VPN (`VpnService.protect`).
    fn protect(&self, socket: i32);
}

struct Finder(Arc<dyn NearbyFinder>);

impl nearby::Finder for Finder {
    fn show(&self, port: u16, txt: HashMap<String, String>) {
        self.0.show(port, txt);
    }
    fn hide(&self) {
        self.0.hide();
    }
    fn look(&self) {
        self.0.look();
    }
    fn rest(&self) {
        self.0.rest();
    }
    fn protect(&self, socket: i64) {
        self.0.protect(i32::try_from(socket).unwrap_or(-1));
    }
}

/// Shows this device to others nearby and looks for them, while its app is
/// on the screen. One `rivulet share nearby`, in the app.
#[derive(Debug, uniffi::Object)]
pub struct Nearby(Mutex<Option<nearby::Nearby>>);

impl Nearby {
    fn with(&self, f: impl FnOnce(&nearby::Nearby)) {
        if let Some(nearby) = &*self.0.lock().unwrap_or_else(PoisonError::into_inner) {
            f(nearby);
        }
    }
}

#[uniffi::export]
impl Nearby {
    /// Starts as the device `name`, doing nothing yet. `finder` is for
    /// Android; iOS finds devices without the app.
    #[uniffi::constructor]
    pub fn new(
        name: String,
        listener: Arc<dyn NearbyListener>,
        finder: Option<Arc<dyn NearbyFinder>>,
    ) -> Arc<Self> {
        let tell: nearby::Listener = Arc::new(move |event| {
            let json = serde_json::to_string(&event).expect("serializable event");
            listener.happened(json);
        });
        let finder = finder.map(|finder| Arc::new(Finder(finder)) as Arc<dyn nearby::Finder>);
        // Without a thread to be had, nothing is ever seen.
        let nearby = nearby::Nearby::start(&name, tell, finder).ok();
        Arc::new(Self(Mutex::new(nearby)))
    }

    /// One command, as `rivulet share nearby` reads it. Returns whether it
    /// is one.
    pub fn command(&self, command_json: String) -> bool {
        let Ok(command) = serde_json::from_str(&command_json) else {
            return false;
        };
        self.with(|nearby| nearby.command(command));
        true
    }

    /// The finder sees an announcement, or sees it differently now:
    /// `instance` tells it from others.
    pub fn saw(
        &self,
        instance: String,
        addresses: Vec<String>,
        port: u16,
        txt: HashMap<String, String>,
    ) {
        // A link-local address is no use without its interface, which these
        // do not have.
        let addresses = addresses
            .iter()
            .filter_map(|address| address.parse::<IpAddr>().ok())
            .filter(|ip| !matches!(ip, IpAddr::V6(ip) if ip.is_unicast_link_local()))
            .map(|ip| SocketAddr::new(ip, port))
            .collect();
        self.with(|nearby| {
            nearby.saw(nearby::Sight {
                instance,
                addresses,
                txt,
            });
        });
    }

    /// The finder does not see it any more.
    pub fn lost(&self, instance: String) {
        self.with(|nearby| nearby.lost(instance));
    }

    /// Finding devices or being found does not work: `denied` when the
    /// system does not let the app, `failed` otherwise, and `null` when it
    /// works again.
    pub fn trouble(&self, trouble: Option<String>) {
        let trouble = trouble.map(|why| match why.as_str() {
            "denied" => nearby::Trouble::Denied,
            _ => nearby::Trouble::Failed,
        });
        self.with(|nearby| nearby.trouble(trouble));
    }

    /// Leaves the network; nothing happens afterwards.
    pub fn end(&self) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).take();
    }
}
