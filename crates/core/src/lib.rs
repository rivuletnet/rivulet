//! Runtime-independent interfaces shared by Rivulet components.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod addr;
pub mod buf;
/// Cooperative cancellation shared by component instances and their flows.
pub mod cancel {
    pub use tokio_util::sync::CancellationToken;
}
pub mod compat;
pub mod component;
pub mod datagram;
pub mod error;
pub mod fd;
pub mod flow;
pub mod fs;
pub mod generation;
pub mod ios_shape;
pub mod offer;
pub mod packet;
pub mod path;
pub mod reason;
pub mod session;
pub mod share;
pub mod stream;
pub mod tag;
