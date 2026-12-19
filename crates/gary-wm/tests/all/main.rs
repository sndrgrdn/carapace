#![cfg(test)]

mod support;

#[cfg(target_os = "macos")]
mod app;
mod cli;
#[cfg(target_os = "macos")]
mod doctor;
#[cfg(target_os = "macos")]
mod driver;
mod socket;
#[cfg(target_os = "macos")]
mod sources;
#[cfg(target_os = "macos")]
#[allow(clippy::unwrap_used)]
mod taps;
mod ui;
#[cfg(target_os = "macos")]
mod wave_c_shell;
