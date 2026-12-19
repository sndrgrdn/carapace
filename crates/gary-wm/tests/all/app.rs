use std::path::Path;

use gary_wm::app::{
    ABORT_RETRY, AppAction, AppEvent, AppMachine, AppPhase, QUIT_PATIENCE, journal_path,
    launch_info, support_directory,
};
use gary_wm::cli::{Paths, check_journal_dir_writable, doctor_protection_override_note};
use gary_wm_config::{Color, Config};
use gary_wm_core::event::TerminateCause;
use gary_wm_core::theme::AppearanceSample;

#[test]
fn launch_quit_abort_and_paths() {
    let mut app = AppMachine::new();
    assert_eq!(app.check_invariants(), Ok(()));
    assert_eq!(
        app.phase(),
        AppPhase::NotLaunched {
            pending_signal: None
        }
    );
    assert_eq!(
        app.step(AppEvent::DidFinishLaunching),
        [AppAction::StartDriver]
    );
    assert_eq!(
        app.phase(),
        AppPhase::Running {
            pending_signal: None
        }
    );
    assert_eq!(
        app.step(AppEvent::ShouldTerminate),
        [
            AppAction::Deliver(TerminateCause::Quit),
            AppAction::AnswerLater,
            AppAction::ArmDeadline(1, QUIT_PATIENCE),
        ]
    );
    assert_eq!(
        app.phase(),
        AppPhase::Quitting {
            cause: TerminateCause::Quit,
            deadline: 1,
        }
    );
    assert_eq!(
        app.step(AppEvent::ShouldTerminate),
        [AppAction::Abort, AppAction::AnswerLater]
    );
    assert_eq!(app.step(AppEvent::Signal(2)), [AppAction::Abort]);
    assert_eq!(app.step(AppEvent::Deadline(1)), [AppAction::Abort]);
    assert!(app.step(AppEvent::Deadline(0)).is_empty());
    assert_eq!(
        app.step(AppEvent::DriverStopped),
        [AppAction::ReplyTerminate]
    );
    assert_eq!(app.phase(), AppPhase::Stopped);
    assert_eq!(app.check_invariants(), Ok(()));

    let paths = Paths {
        socket: "/tmp/gary-wm.sock".into(),
        config: "/home/.config/gary/wm.toml".into(),
        log: "/home/Library/Logs/gary-wm.log".into(),
    };
    let sample = AppearanceSample {
        dark: false,
        accent: Color::rgb(0.0, 0.0, 1.0),
        increase_contrast: false,
    };
    let info = launch_info(&paths, Path::new("/home"), Ok(Config::default()), sample);
    assert_eq!(info.socket_path, "/tmp/gary-wm.sock");
    assert_eq!(
        info.support_directory,
        support_directory(Path::new("/home")).to_string_lossy()
    );
    assert!(info.journal_path.ends_with("journal.json"));
    assert!(journal_path(Path::new("/home")).ends_with("journal.json"));
    assert!(info.window_server_events);
    assert_eq!(doctor_protection_override_note((27, 2, 9)), None);
    let note = doctor_protection_override_note((27, 3, 0)).unwrap();
    assert!(
        note.contains("System Settings > Privacy & Security > System & App Protection Override")
    );

    let tmp = std::env::temp_dir().join(format!("gary-wm-doctor-test-{}", std::process::id()));
    drop(std::fs::remove_dir_all(&tmp));
    std::fs::create_dir_all(&tmp).unwrap();
    assert_eq!(check_journal_dir_writable(&tmp), Ok(()));
    assert_eq!(
        check_journal_dir_writable(&tmp.join("nested/journal-dir")),
        Ok(())
    );
    let file_path = tmp.join("not-a-dir");
    std::fs::write(&file_path, b"x").unwrap();
    assert!(check_journal_dir_writable(&file_path).is_err());
    drop(std::fs::remove_dir_all(&tmp));
}

#[test]
fn app_machine_exhaustive_quitting_signals_and_invariants() {
    // Signal arriving before DidFinishLaunching carries through to Quitting.
    let mut app = AppMachine::new();
    assert_eq!(app.step(AppEvent::Signal(15)), [AppAction::Terminate]);
    assert_eq!(
        app.phase(),
        AppPhase::NotLaunched {
            pending_signal: Some(15)
        }
    );
    assert_eq!(
        app.step(AppEvent::DidFinishLaunching),
        [AppAction::StartDriver]
    );
    assert_eq!(
        app.phase(),
        AppPhase::Running {
            pending_signal: Some(15)
        }
    );
    assert_eq!(
        app.step(AppEvent::ShouldTerminate),
        [
            AppAction::Deliver(TerminateCause::Signal(15)),
            AppAction::AnswerLater,
            AppAction::ArmDeadline(1, QUIT_PATIENCE),
        ]
    );
    assert_eq!(
        app.phase(),
        AppPhase::Quitting {
            cause: TerminateCause::Signal(15),
            deadline: 1,
        }
    );

    // AbortRefused advances deadline token; stale deadline is ignored, current deadline aborts.
    assert_eq!(
        app.step(AppEvent::AbortRefused),
        [AppAction::ArmDeadline(2, ABORT_RETRY)]
    );
    assert_eq!(
        app.phase(),
        AppPhase::Quitting {
            cause: TerminateCause::Signal(15),
            deadline: 2,
        }
    );
    assert!(app.step(AppEvent::Deadline(1)).is_empty());
    assert_eq!(app.step(AppEvent::Deadline(2)), [AppAction::Abort]);
    assert!(app.step(AppEvent::DidFinishLaunching).is_empty());
    assert!(app.step(AppEvent::StartFailed).is_empty());
    assert_eq!(app.check_invariants(), Ok(()));

    // DriverStopped transitions Quitting -> Stopped and replies to AppKit.
    assert_eq!(
        app.step(AppEvent::DriverStopped),
        [AppAction::ReplyTerminate]
    );
    assert_eq!(app.phase(), AppPhase::Stopped);
    assert_eq!(app.step(AppEvent::ShouldTerminate), [AppAction::AnswerNow]);
    for ignored in [
        AppEvent::DidFinishLaunching,
        AppEvent::StartFailed,
        AppEvent::Signal(2),
        AppEvent::DriverStopped,
        AppEvent::Deadline(2),
        AppEvent::AbortRefused,
    ] {
        assert!(app.step(ignored).is_empty());
        assert_eq!(app.phase(), AppPhase::Stopped);
        assert_eq!(app.check_invariants(), Ok(()));
    }

    // NotLaunched + ShouldTerminate answers immediately and enters Stopped.
    let mut early = AppMachine::new();
    for ignored in [
        AppEvent::StartFailed,
        AppEvent::DriverStopped,
        AppEvent::Deadline(1),
        AppEvent::AbortRefused,
    ] {
        assert!(early.step(ignored).is_empty());
        assert_eq!(early.check_invariants(), Ok(()));
    }
    assert_eq!(
        early.step(AppEvent::ShouldTerminate),
        [AppAction::AnswerNow]
    );
    assert_eq!(early.phase(), AppPhase::Stopped);

    // Running + StartFailed transitions to Stopped and terminates.
    let mut failed = AppMachine::new();
    assert_eq!(
        failed.step(AppEvent::DidFinishLaunching),
        [AppAction::StartDriver]
    );
    assert!(failed.step(AppEvent::DidFinishLaunching).is_empty());
    assert!(failed.step(AppEvent::Deadline(1)).is_empty());
    assert!(failed.step(AppEvent::AbortRefused).is_empty());
    assert_eq!(failed.step(AppEvent::StartFailed), [AppAction::Terminate]);
    assert_eq!(failed.phase(), AppPhase::Stopped);
    assert_eq!(failed.check_invariants(), Ok(()));
}
