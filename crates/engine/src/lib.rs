//! Assembles validated configuration into a running proxy core.
//!
//! The [`Engine`] owns the protocol [`Registry`], the current [`Snapshot`],
//! serialized plan/apply/rollback, persisted runtime state (selector choices
//! and mode) and configuration history, the flow table, and the dispatch of
//! every admitted flow: routing, outbound connection and relaying. It also
//! implements the `rivulet-control` [`Handler`](rivulet_control::Handler).
//!
//! The configuration in effect is made of layers: the configuration file at
//! the bottom and temporary modifications stacked on it in order
//! ([`Engine::add_overlay`]). Temporary modifications are saved in the state
//! directory and may expire; changes to the file layer are written back to
//! the file, keeping its comments ([`Engine::write_config`]).
//!
//! Relays only count bytes per flow; once a second while anything moves
//! (or someone subscribes to `traffic` events) the engine samples them
//! into per-flow speeds and a history of total and per-outbound
//! traffic (`traffic.history`, `traffic` events), whose quarter hours are
//! kept in the state directory. The engine also keeps a bounded log of
//! recent entries (`logs.read`, `log` events), and every event carries the
//! generation in effect.
//!
//! The engine never chooses directories: callers pass the state and cache
//! directories in [`EngineOptions`].
#![deny(missing_docs)]
// Only `memory` (the resident size), `power::macos` (IOKit's power
// notifications and the raw clocks) and `insight::clock` (the local time
// zone's offset) use unsafe code.
#![deny(unsafe_code)]

mod adaptation;
mod agents;
mod app_update;
pub use app_update::{
    Installer, KernelSeal, active_offline_update, offline_update, verified_installer,
};
mod apply;
mod attention;
/// The attention table and criterion at full load, for the memory test.
#[doc(hidden)]
pub fn attention_full_load() -> Box<dyn std::any::Any + Send> {
    attention::full_load()
}
mod auto_group;
mod block;
mod capture;
mod check;
mod conclusions;
mod control;
mod device;
mod diagnose;
mod dispatch;
mod dns;
mod download;
mod engine;
mod facts;
mod fake_ranges;
mod files;
mod fingerprint;
mod flows;
mod format;
pub use format::{check_state_dir, prepare_state_dir};
mod hand_back;
mod history;
mod hits;
mod icmp;
mod icons;
mod import;
mod insight;
/// The running hour's table at its limits, for the memory test: outbound
/// and target rows, and with `desktop` the desktop's target limit and
/// origin rows; `largest` gives every row the largest transfer.
#[doc(hidden)]
pub fn insight_hour_full_load(largest: bool, desktop: bool) -> Box<dyn std::any::Any + Send> {
    Box::new(insight::hours::load::full_hour(0, 0, largest, desktop))
}
/// Writes an hour of heavy use into the timeline of `state_dir`, up to
/// `now_ms`: `per_slot` flows every five minutes, each with the fields a
/// real flow through a node has, for the report's memory test.
#[doc(hidden)]
pub fn timeline_heavy_hour(state_dir: &std::path::Path, now_ms: u64, per_slot: usize) {
    timeline::heavy_hour(state_dir, now_ms, per_slot);
}
/// Saves a day of full hours in the desktop's or the phone's shape to
/// `dir` the way the writer does, one hour at a time, then merges them
/// into local days; `measured` runs each step, for the memory test to
/// take the peak.
#[doc(hidden)]
pub fn insight_hours_written(
    dir: &std::path::Path,
    desktop: bool,
    measured: &mut dyn FnMut(&mut dyn FnMut()),
) {
    insight::hours::load::written(dir, desktop, measured);
}
/// The traffic history after `hours` hours of traffic through `outbounds`
/// outbounds in each point, saved to `dir` when given, for the memory
/// test.
#[doc(hidden)]
pub fn traffic_hours_full_load(
    hours: usize,
    outbounds: usize,
    dir: Option<&std::path::Path>,
) -> Box<dyn std::any::Any + Send> {
    Box::new(telemetry::full_hours(hours, outbounds, dir))
}
mod kernel;
mod latency;
mod layers;
pub use import::{first_profile, import_config, write_import};
pub use insight::{NODE_MIN_SAMPLES, clearly_slower, local_offset_s};
mod limits;
mod link;
mod logs;
mod managed;
mod memory;
mod mtu;
mod network;
mod network_names;
mod nodes;
mod offline;
mod os;
mod overview;
mod platform;
mod power;
mod pressure;
mod preview;
mod problems;
mod process;
mod profiles;
mod quic;
pub use profiles::conversion::convert_service_profiles;
pub use profiles::{create_selected_profile, profile_names, select_profile, selected_config_file};
mod registry;
mod relay;
mod remote;
mod renames;
mod report;
#[cfg(any(target_os = "linux", test))]
mod resolved;
mod router;
mod rulesets;
mod selector;
mod sights;
mod sites;
mod snapshot;
mod sniff;
mod stamp;
mod standby;
mod state;
mod subscriptions;
mod telemetry;
mod timeline;
mod timing;
mod transfer;
mod tun;
mod tun_path;
mod udp;
mod unused;
pub mod upgrade;
mod versions;
mod watch;
pub use watch::FileWatch;

pub use check::{
    CheckReport, Finding, SystemHostsCheck, check, check_with_device, system_dns_dependencies,
};
pub use device::read as read_device_settings;
pub use engine::{Clock, Engine, EngineError, EngineOptions, FlowPolicy, UpdateHook, UpgradeHook};
pub use layers::unsafe_config_dir;
pub use layers::unsafe_dir_reason;
pub use limits::raise_open_file_limit;
#[cfg(target_os = "linux")]
pub use limits::reserve_open_files;
pub use link::offline::effective_text;
pub use memory::{COMPACT_LARGE, CompactAllocator, LARGE, LargeAllocator, MEMORY_PRESSURE};
pub use network::NetworkChange;
pub use offline::{
    forget_log, keep_download, keep_log, name_startup, offline_config, request as offline_request,
};
pub use platform::{Platform, PlatformNetwork, TunPlan, TunSource, tun_plan, tun_plan_on_network};
pub use process::FindPackage;
#[cfg(target_os = "macos")]
pub use process::pid_path;
pub use registry::{BUILTIN_INBOUNDS, BUILTIN_OUTBOUNDS, Registry, RegistryError};
pub use selector::SELECTOR_POLICY_FIELD;
pub use snapshot::Snapshot;
pub use state::{DEFAULT_MODE, Document, Revision};
