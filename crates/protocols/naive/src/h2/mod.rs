//! A client HTTP/2 implementation shaped after Chromium's, so that frames,
//! settings, priorities, flow control and HPACK blocks match the official
//! Naive client on the wire.
pub(crate) mod conn;
pub(crate) mod frame;
pub(crate) mod hpack;
pub(crate) mod priority;
