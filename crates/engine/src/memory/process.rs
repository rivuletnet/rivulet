//! Process-wide accounting on demand. Allocation capacity and page counts
//! describe the same storage in different ways; never add the two.
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub(super) use macos::read;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub(super) use linux::read;
