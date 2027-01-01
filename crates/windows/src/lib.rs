//! Safe wrappers over the Win32 calls more than one crate needs.
//!
//! The crate is empty on other systems, so only Windows modules depend on it.
#![cfg(windows)]
#![allow(unsafe_code)] // FFI; every block carries a SAFETY comment.
#![deny(missing_docs)]

pub mod adapter;
pub mod console;
pub mod devices;
pub mod dns;
pub mod event;
pub mod firewall;
pub mod fs;
pub mod net;
pub mod pipe;
pub mod power;
pub mod process;
pub mod proxy;
pub mod routes;
pub mod service;
pub mod session;
pub mod socket;
pub mod sockets;
pub mod system;
pub mod user;
pub mod watch;
pub mod wfp;
