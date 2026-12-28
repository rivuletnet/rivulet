//! Local, typed JSON-RPC control interface for the Rivulet daemon.
// Only `users`, for getpwnam_r, and the local socket's registration use
// unsafe code.
#![deny(unsafe_code)]
#![deny(missing_docs)]

mod access;
mod auth;
mod client;
mod error;
mod events;
mod frame;
pub mod http;
mod local;
mod manage;
pub mod methods;
mod password;
mod paths;
mod plain;
mod plan;
mod problems;
mod schema;
mod server;
pub mod types;
mod users;
mod watch;

pub use access::{LocalUsers, Requester, hide_queries_in, operation_level};
pub use auth::{Auth, LoginError, LoginLimits, NewSession, SessionInfo};
pub use client::{Client, ClientError};
pub use error::{ConfigDiagnostic, ErrorCode, GenerationConflict, InvalidConfig, RpcError};
pub use events::{
    ClosingCause, ComponentError, ConfigChange, DeviceAway, DeviceThere, Event, EventHub,
    EventKind, EventSource, EventSubscription, FlowEnd, FlowEndReason, FlowRejection, Lifecycle,
    ModeChange, Notice, OverlayInvalidation, RejectCause, RejectMethod, ReloadFailure,
    RuleSetErrorKind, RuleSetFailure, RuleSetFallback, Update,
};
pub use frame::{DEFAULT_MESSAGE_LIMIT, DEFAULT_REPLY_LIMIT};
#[cfg(windows)]
pub use local::system_pipe_instance;
pub use manage::{FromDevice, Manageable, changes_rules, manage, manageable};
pub use password::{hash_password, hash_password_with, verify_password};
pub use plain::{plain, plain_text};
pub use plan::deserialize as deserialize_plan;
pub use problems::{
    CachedResource, ConfigProblem, ControlProblem, ProfileFallbackCause, ResourceProblem,
    RouteInterface, RoutesChange, RoutesChangeKind, RoutingProblem, StateProblem, StateProblemKind,
    StateStore, SystemProblem,
};
pub use rivulet_core::reason::{Reason, ReasonCode};
pub use schema::{protocol_schema, schema_words};
/// [`schema_words`] of [`protocol_schema`], as checked in.
pub const SCHEMA_WORDS: &str = include_str!("../schema/words.txt");
pub use server::{Handler, Origin, Server, ServerOptions, not_from_a_device, view, viewable};
/// The named pipe of the daemon that runs for the whole system, on Windows.
pub const SYSTEM_PIPE: &str = r"\\.\pipe\rivulet";
pub use users::{UserId, console_user, current_user, resolve_user, user_by_id};
pub use watch::{asks_a_device, only_this_device, tell, watchable};

/// Default socket path relative to the caller's runtime directory.
pub const DEFAULT_SOCKET_PATH: &str = "rivulet/control.sock";
