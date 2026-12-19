#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::process::ExitCode;

use gary_wm::cli::{Bundle, Environment};
use gary_wm_macos::appkit::bundle;

fn main() -> ExitCode {
    let info = bundle::main_bundle();
    let env = Environment {
        home: bundle::home_directory(),
        temp_dir: bundle::temp_directory(),
        current_dir: std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/")),
        bundle: Bundle {
            identifier: info.identifier,
            short_version: info.short_version,
            build: info.build,
        },
    };
    let args = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    gary_wm::cli::main(args, env)
}
