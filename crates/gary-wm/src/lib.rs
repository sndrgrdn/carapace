#![forbid(unsafe_code)]

#[cfg(target_os = "macos")]
pub mod app;
pub mod cli;
#[cfg(target_os = "macos")]
pub mod platform;
pub mod socket;
#[cfg(target_os = "macos")]
pub mod swipe_compositor;
#[cfg(target_os = "macos")]
pub mod swipe_tap;
#[cfg(target_os = "macos")]
pub mod taps;
