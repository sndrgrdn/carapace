#![cfg(target_os = "macos")]

use gary_wm_macos::MainThread;
use gary_wm_macos::appkit::testing;

type Case = (&'static str, fn(MainThread) -> Result<(), &'static str>);

const CASES: &[Case] = &[
    (
        "menu_delegate_reentrant_drop",
        testing::verify_menu_delegate_reentrant_drop,
    ),
    (
        "display_link_target_reentrant_drop",
        testing::verify_display_link_target_reentrant_drop,
    ),
    (
        "appearance_kvo_reentrant_drop",
        testing::verify_appearance_kvo_reentrant_drop,
    ),
    (
        "onboarding_handler_reentrant_drop",
        testing::verify_onboarding_handler_reentrant_drop,
    ),
];

fn main() -> Result<(), &'static str> {
    let mut list = false;
    let mut exact = false;
    let mut ignored = false;
    let mut filters = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--list" => list = true,
            "--exact" => exact = true,
            "--ignored" => ignored = true,
            "--format" | "--skip" | "--test-threads" => {
                let _ = args.next();
            }
            a if a.starts_with('-') => {}
            _ => filters.push(arg),
        }
    }

    if ignored {
        return Ok(());
    }
    if list {
        for (name, _) in CASES {
            println!("{name}: test");
        }
        return Ok(());
    }

    let mtm = MainThread::new().ok_or("harness=false test must run on the main thread")?;
    for (name, run) in CASES {
        let matched = filters.is_empty()
            || filters
                .iter()
                .any(|f| if exact { name == f } else { name.contains(f) });
        if matched {
            run(mtm)?;
        }
    }
    Ok(())
}
