//! Files sent between the devices of a network an endpoint joins, such as
//! Tailscale's Taildrop.
//!
//! The daemon may run as root, so it never opens a path a caller names: a
//! client opens the file it sends, or the file it takes a received one into,
//! with its own identity and hands the open [`File`] over (the control
//! socket passes the descriptor).
use crate::component::BoxFuture;
use futures_core::Stream;
use std::{fmt, fs::File, pin::Pin};

/// Why a file operation failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShareError {
    /// What kind of failure.
    pub kind: ShareErrorKind,
    /// What went wrong, for people.
    pub message: String,
}

/// The kind of a [`ShareError`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShareErrorKind {
    /// No such file, device or transfer.
    NotFound,
    /// The request is invalid: a bad file name, a file that cannot be read
    /// or written, a device that cannot receive files.
    Invalid,
    /// The endpoint cannot do it now: not logged in, or the network does not
    /// allow file sharing.
    Unavailable,
    /// Reading or writing failed.
    Io,
}

impl ShareError {
    /// An error of `kind`.
    pub fn new(kind: ShareErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

impl fmt::Display for ShareError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ShareError {}

/// A received file waiting to be taken.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WaitingFile {
    /// File name.
    pub name: String,
    /// Size in bytes.
    pub size: u64,
    /// When it arrived (Unix milliseconds).
    pub received_ms: u64,
}

/// Where an outgoing transfer is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendState {
    /// Bytes are moving.
    Sending,
    /// The device has the whole file.
    Done,
    /// It failed; see [`SendProgress::error`].
    Failed,
    /// Cancelled on request.
    Canceled,
}

/// The progress of one outgoing transfer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SendProgress {
    /// Transfer identifier, as `send` returned it.
    pub id: String,
    /// The receiving device's name.
    pub target: String,
    /// File name.
    pub name: String,
    /// File size in bytes.
    pub size: u64,
    /// Bytes the device has, counting what it kept from an earlier attempt.
    pub sent: u64,
    /// Where the transfer is.
    pub state: SendState,
    /// Why it failed, when `state` is `Failed`.
    pub error: Option<String>,
}

/// Something that happened to files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShareEvent {
    /// A file arrived completely.
    Received {
        /// File name, after renaming to avoid a clash.
        name: String,
        /// Size in bytes.
        size: u64,
        /// The sending device's name.
        from: String,
    },
    /// An outgoing transfer moved on: at most once a second while sending,
    /// and once when it ends.
    Sending(SendProgress),
}

/// Events of a [`FileShare`].
pub type ShareEvents = Pin<Box<dyn Stream<Item = ShareEvent> + Send>>;

/// Sending and receiving files.
pub trait FileShare: Send + Sync + 'static {
    /// Received files waiting to be taken, by name. Empty when files go
    /// straight into a directory.
    fn waiting(&self) -> Result<Vec<WaitingFile>, ShareError>;
    /// Copies the waiting file `name` into `into` (from its current offset)
    /// and removes it from the waiting files. Answers with the size.
    fn take<'a>(&'a self, name: &'a str, into: File) -> BoxFuture<'a, Result<u64, ShareError>>;
    /// Removes the waiting file `name`.
    fn delete(&self, name: &str) -> Result<(), ShareError>;
    /// Starts sending `file` (read from its start) as `name` to the device
    /// `target` names, under the transfer identifier `id` when given.
    /// Answers with the identifier at once; [`ShareEvent::Sending`] follows
    /// the transfer.
    fn send(
        &self,
        target: &str,
        name: &str,
        file: File,
        id: Option<String>,
    ) -> Result<String, ShareError>;
    /// Cancels the outgoing transfer `id`.
    fn cancel(&self, id: &str) -> Result<(), ShareError>;
    /// Events from now on.
    fn events(&self) -> ShareEvents;
}
