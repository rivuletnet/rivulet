//! `rivulet-ruler resilience`: how clients recover from sleep, network
//! changes, node failures, bad links and captive portals (Linux, root).
//!
//! Each trial builds its own network from namespaces ([`netns`]), starts the
//! site, the router's DNS and portal ([`services`]), the Naive node and the
//! client under test ([`subjects`]), runs the probe (`rivulet-ruler probe`)
//! in the client namespace, injects one fault ([`scenario`]) and turns the
//! probe's records into metrics ([`analysis`]). The trials of one scenario
//! and repetition run side by side, one per slot, each in its own network.
//! Finished trials are appended to `trials.jsonl`, so an interrupted run
//! continues with `--resume`.

pub mod analysis;
#[cfg(target_os = "linux")]
pub(crate) mod netns;
#[cfg(target_os = "linux")]
mod run;
pub mod scenario;
#[cfg(target_os = "linux")]
mod services;
#[cfg(target_os = "linux")]
mod subjects;

pub mod report;
pub mod soak;

#[cfg(target_os = "linux")]
pub use run::{Options, run};
