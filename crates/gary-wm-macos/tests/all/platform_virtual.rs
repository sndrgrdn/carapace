#![cfg(all(test, target_os = "macos"))]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::Duration;

use gary_wm_macos::appkit::power::PowerEvent;
use gary_wm_macos::fs_watch::{FsWatcher, Wait};
use gary_wm_macos::process::{
    RecoveryWatchdog, WATCHDOG_CLEAN_SIGNAL, WatchdogAction, boot_session_uuid, own_pid,
    parse_watchdog_signal,
};
use gary_wm_macos::spi::ax_private::{
    ENHANCED_UI_CONFIRMED_OFF_TTL, ENHANCED_UI_RESTORE_DELAY, EnhancedUiAction,
    EnhancedUiPidStatus, EnhancedUiState,
};
use gary_wm_macos::spi::covers::{
    COVER_WINDOW_LEVEL, CoverColor, CoverKey, CoverSet, CoverSpec, DISABLE_SHADOW_TAG,
    FLOATING_TAG, IGNORE_FOR_EXPOSE_TAG, IGNORES_CYCLE_TAG, IGNORES_MOUSE_TAG,
    ON_ALL_WORKSPACES_TAG, PREVENTS_ACTIVATION_TAG, cover_window_tags,
};
use gary_wm_macos::spi::focus::{
    FOCUS_CIRCUIT_BREAKER_THRESHOLD, FOCUS_EVENT_MOUSE_DOWN, FOCUS_EVENT_MOUSE_UP,
    FOCUS_EVENT_PAYLOAD_LEN, FOCUS_EVENT_RECORD_LEN, FOCUS_EVENT_SAFE_COORD, FocusCircuitBreaker,
    FocusSpiError, FocusStrategy, build_focus_event_record, focus_window_private,
    is_slps_focus_supported,
};
use gary_wm_macos::spi::{WindowRow, filter_space_window_ids, pick_focused_window};
use gary_wm_types::{Pid, Rect, WindowId};

fn wid(raw: u32) -> WindowId {
    assert!(raw > 0);
    WindowId::new(raw).unwrap_or(WindowId::MIN)
}

fn pid(raw: i32) -> Pid {
    assert!(raw > 0);
    Pid::new(raw).unwrap_or(Pid::ONE)
}

fn read_u32_le(buf: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        buf[offset],
        buf[offset + 1],
        buf[offset + 2],
        buf[offset + 3],
    ])
}

fn read_f64_le(buf: &[u8], offset: usize) -> f64 {
    f64::from_le_bytes([
        buf[offset],
        buf[offset + 1],
        buf[offset + 2],
        buf[offset + 3],
        buf[offset + 4],
        buf[offset + 5],
        buf[offset + 6],
        buf[offset + 7],
    ])
}

#[test]
fn focus_event_record_exact_bytes_for_mouse_down_and_up() {
    let target = wid(0x1234_5678);
    for event_type in [FOCUS_EVENT_MOUSE_DOWN, FOCUS_EVENT_MOUSE_UP] {
        let rec = build_focus_event_record(target, event_type);
        assert_eq!(rec.len(), FOCUS_EVENT_RECORD_LEN);
        assert_eq!(rec.len(), 0x100);
        assert_eq!(read_u32_le(&rec, 0x04), FOCUS_EVENT_PAYLOAD_LEN);
        assert_eq!(read_u32_le(&rec, 0x04), 0xF8);
        assert_eq!(rec[0x08], event_type);
        for offset in [0x10, 0x18, 0x20, 0x28] {
            let coord = read_f64_le(&rec, offset);
            assert_eq!(coord.to_bits(), FOCUS_EVENT_SAFE_COORD.to_bits());
            assert_eq!(coord, 300_000.0);
        }
        assert_eq!(rec[0x3A], 0x10);
        assert_eq!(read_u32_le(&rec, 0x3C), target.get());
        assert!(rec[0x00..0x04].iter().all(|&b| b == 0));
        assert!(rec[0x09..0x10].iter().all(|&b| b == 0));
        assert!(rec[0x30..0x3A].iter().all(|&b| b == 0));
        assert_eq!(rec[0x3B], 0);
        assert!(rec[0x40..0x100].iter().all(|&b| b == 0));
    }
}

#[test]
fn slps_focus_supported_macos_14_through_27_boundaries() {
    assert!(!is_slps_focus_supported((13, 0, 0)));
    assert!(!is_slps_focus_supported((13, 6, 9)));
    for major in 14..=27 {
        assert!(is_slps_focus_supported((major, 0, 0)));
        assert!(is_slps_focus_supported((major, 9, 9)));
    }
    assert!(!is_slps_focus_supported((28, 0, 0)));
}

#[test]
fn focus_circuit_breaker_trips_after_three_consecutive_failures_and_resets_on_success() {
    let mut breaker = FocusCircuitBreaker::new();
    assert_eq!(breaker.strategy(), FocusStrategy::PrivateSpi);
    assert!(!breaker.is_open());
    assert_eq!(breaker.consecutive_failures(), 0);

    assert_eq!(breaker.record_failure(), FocusStrategy::PrivateSpi);
    assert_eq!(breaker.consecutive_failures(), 1);
    assert_eq!(breaker.record_failure(), FocusStrategy::PrivateSpi);
    assert_eq!(breaker.consecutive_failures(), 2);
    assert!(!breaker.is_open());

    assert_eq!(breaker.record_success(), FocusStrategy::PrivateSpi);
    assert_eq!(breaker.consecutive_failures(), 0);
    assert!(!breaker.is_open());

    assert_eq!(breaker.record_failure(), FocusStrategy::PrivateSpi);
    assert_eq!(breaker.record_failure(), FocusStrategy::PrivateSpi);
    assert_eq!(breaker.record_failure(), FocusStrategy::PublicFallback);
    assert!(breaker.is_open());
    assert_eq!(
        breaker.consecutive_failures(),
        FOCUS_CIRCUIT_BREAKER_THRESHOLD
    );
    assert_eq!(breaker.strategy(), FocusStrategy::PublicFallback);

    assert_eq!(breaker.record_success(), FocusStrategy::PublicFallback);
    assert_eq!(breaker.record_failure(), FocusStrategy::PublicFallback);
    assert!(breaker.is_open());
    assert_eq!(breaker.check_invariants(), Ok(()));
}

#[test]
fn focus_window_private_bypasses_spi_when_breaker_is_open() {
    let mut breaker = FocusCircuitBreaker::new();
    for _ in 0..FOCUS_CIRCUIT_BREAKER_THRESHOLD {
        let _ = breaker.record_failure();
    }
    assert!(breaker.is_open());
    let res = focus_window_private(pid(1), wid(1), &mut breaker);
    assert!(matches!(
        res,
        Err(FocusSpiError::CircuitOpen | FocusSpiError::UnsupportedOs)
    ));
    assert!(breaker.is_open());
}

#[test]
fn cover_window_tags_level_and_document_exclusion() {
    assert_eq!(COVER_WINDOW_LEVEL, 18);
    assert_eq!(FLOATING_TAG, 1 << 1);
    assert_eq!(DISABLE_SHADOW_TAG, 1 << 3);
    assert_eq!(IGNORE_FOR_EXPOSE_TAG, 1 << 7);
    assert_eq!(IGNORES_MOUSE_TAG, 1 << 9);
    assert_eq!(ON_ALL_WORKSPACES_TAG, 1 << 11);
    assert_eq!(PREVENTS_ACTIVATION_TAG, 1 << 16);
    assert_eq!(IGNORES_CYCLE_TAG, 1 << 18);

    let tags = cover_window_tags();
    for bit in [
        FLOATING_TAG,
        DISABLE_SHADOW_TAG,
        IGNORE_FOR_EXPOSE_TAG,
        IGNORES_MOUSE_TAG,
        ON_ALL_WORKSPACES_TAG,
        PREVENTS_ACTIVATION_TAG,
        IGNORES_CYCLE_TAG,
    ] {
        assert_ne!(tags & bit, 0, "missing cover tag bit {bit:#x}");
    }
    assert_eq!(tags.count_ones(), 7);
    assert_eq!(tags & 1, 0);

    let cover_row = WindowRow {
        id: Some(wid(42)),
        parent: None,
        tags,
        attributes: 0x2,
        level: COVER_WINDOW_LEVEL,
        ordered_in: true,
        is_sticky: true,
    };
    assert_eq!(pick_focused_window([cover_row]), None);
    assert!(filter_space_window_ids([cover_row], true).is_empty());
}

#[test]
fn cover_set_empty_and_degenerate_sync_are_hermetic() {
    let mut set = CoverSet::new();
    assert!(set.is_empty());
    assert_eq!(set.len(), 0);
    assert!(set.window_ids().is_empty());
    assert!(!set.contains(wid(1)));

    assert_eq!(set.sync(&[]), Ok(Vec::new()));
    let degenerate = [
        CoverSpec {
            key: CoverKey::new("D1", 0),
            frame: Rect::ZERO,
            scale: 2.0,
            color: CoverColor {
                red: 0.0,
                green: 0.0,
                blue: 0.0,
                alpha: 1.0,
            },
        },
        CoverSpec {
            key: CoverKey::new("D1", 1),
            frame: Rect::new(f64::NAN, 0.0, 3.0, 64.0),
            scale: 2.0,
            color: CoverColor {
                red: 0.0,
                green: 0.0,
                blue: 0.0,
                alpha: 1.0,
            },
        },
    ];
    assert_eq!(set.sync(&degenerate), Ok(Vec::new()));
    assert!(set.is_empty());
    assert!(CoverKey::new("A", 1) < CoverKey::new("B", 0));
    assert!(CoverKey::new("A", 0) < CoverKey::new("A", 1));
}

#[test]
fn power_event_variants_cover_all_eight_cases() {
    let unique: std::collections::HashSet<PowerEvent> = PowerEvent::ALL.into_iter().collect();
    assert_eq!(unique.len(), 8);
}

#[test]
fn boot_session_uuid_returns_stable_uuid_on_macos_host() {
    let u1 = boot_session_uuid().expect("kern.bootsessionuuid must succeed on macOS");
    let u2 = boot_session_uuid().expect("kern.bootsessionuuid must stay readable");
    assert_eq!(u1, u2);
    assert_eq!(u1.len(), 36);
    let parts: Vec<&str> = u1.split('-').collect();
    assert_eq!(parts.len(), 5);
    assert_eq!(
        parts.iter().map(|p| p.len()).collect::<Vec<_>>(),
        vec![8, 4, 4, 4, 12]
    );
    assert!(
        parts
            .iter()
            .all(|p| p.bytes().all(|b| b.is_ascii_hexdigit()))
    );
}

#[test]
fn parse_watchdog_signal_exact_cases() {
    assert_eq!(parse_watchdog_signal(b""), WatchdogAction::Recover);
    assert_eq!(parse_watchdog_signal(b"\n"), WatchdogAction::Recover);
    assert_eq!(parse_watchdog_signal(b"cl"), WatchdogAction::Recover);
    assert_eq!(parse_watchdog_signal(b"CLEAN\n"), WatchdogAction::Recover);
    assert_eq!(parse_watchdog_signal(b"clean"), WatchdogAction::CleanExit);
    assert_eq!(parse_watchdog_signal(b"clean\n"), WatchdogAction::CleanExit);
    assert_eq!(
        parse_watchdog_signal(WATCHDOG_CLEAN_SIGNAL),
        WatchdogAction::CleanExit
    );
}

#[test]
fn recovery_watchdog_spawns_own_pgid_passes_args_and_signals_clean_shutdown() {
    let dir: PathBuf = std::env::temp_dir().join(format!(
        "gary-wm-macos-watchdog-{}",
        own_pid().map_or(0, Pid::get)
    ));
    let _ignored = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();

    let script = dir.join("fake-watchdog.py");
    let out_file = dir.join("captured.txt");
    let journal = dir.join("journal.json");
    let body = [
        "#!/usr/bin/env python3",
        "import os, sys",
        "data = sys.stdin.read()",
        &format!("with open({:?}, 'w') as f:", out_file.to_string_lossy()),
        "    f.write(f'{sys.argv[1]}|{sys.argv[2]}|{os.getpid()}|{os.getpgrp()}|{data}')",
        "",
    ]
    .join("\n");
    fs::write(&script, body).unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

    let watchdog = RecoveryWatchdog::spawn(&script, &journal).unwrap();
    let child_pid = watchdog.pid().expect("armed watchdog exposes child pid");
    let status = watchdog.shutdown_and_wait().unwrap();
    assert!(status.success(), "watchdog script exited with {status}");

    let captured = fs::read_to_string(&out_file).unwrap();
    let parts: Vec<&str> = captured.split('|').collect();
    assert_eq!(parts.len(), 5, "unexpected captured output: {captured:?}");
    assert_eq!(parts[0], "--recover-parked");
    assert_eq!(parts[1], journal.to_string_lossy());
    assert_eq!(parts[2], child_pid.get().to_string());
    assert_eq!(parts[3], parts[2]);
    assert_eq!(parts[4].as_bytes(), WATCHDOG_CLEAN_SIGNAL);
    assert_eq!(
        parse_watchdog_signal(parts[4].as_bytes()),
        WatchdogAction::CleanExit
    );

    let out_drop = dir.join("captured-drop.txt");
    fs::write(&out_drop, b"").unwrap();
    let watcher = FsWatcher::new().unwrap();
    let _watch = watcher.watch(&out_drop).unwrap();
    let script_drop = dir.join("fake-watchdog-drop.py");
    let body_drop = [
        "#!/usr/bin/env python3",
        "import sys",
        "data = sys.stdin.read()",
        &format!("with open({:?}, 'wb') as f:", out_drop.to_string_lossy()),
        "    f.write(data.encode())",
        "",
    ]
    .join("\n");
    fs::write(&script_drop, body_drop).unwrap();
    fs::set_permissions(&script_drop, fs::Permissions::from_mode(0o755)).unwrap();
    let wd_drop = RecoveryWatchdog::spawn(&script_drop, &journal).unwrap();
    drop(wd_drop);
    for _ in 0..8 {
        if !fs::read(&out_drop).unwrap().is_empty() {
            break;
        }
        assert!(matches!(
            watcher.wait(Some(Duration::from_secs(5))).unwrap(),
            Wait::Events(_)
        ));
    }
    assert_eq!(fs::read(&out_drop).unwrap(), WATCHDOG_CLEAN_SIGNAL);

    let _ignored = fs::remove_dir_all(&dir);
}

#[test]
fn enhanced_ui_burst_hoisting_cooldown_unsupported_assistive_and_forget() {
    assert_eq!(ENHANCED_UI_RESTORE_DELAY, Duration::from_millis(250));
    assert_eq!(ENHANCED_UI_CONFIRMED_OFF_TTL, Duration::from_millis(500));
    let mut state = EnhancedUiState::new();
    let p1 = pid(100);
    let p2 = pid(200);
    let p3 = pid(300);

    assert_eq!(state.begin_burst(p1, 1_000, true), EnhancedUiAction::Skip);
    assert_eq!(state.status(p1), EnhancedUiPidStatus::Idle);

    assert_eq!(
        state.begin_burst(p1, 1_000_000_000, false),
        EnhancedUiAction::CheckAndDisable
    );
    state.note_disabled(p1, 1_000_000_000);
    assert_eq!(
        state.status(p1),
        EnhancedUiPidStatus::Suppressed {
            restore_at: 1_250_000_000
        }
    );
    assert_eq!(state.next_restore_nanos(), Some(1_250_000_000));

    assert_eq!(
        state.begin_burst(p1, 1_100_000_000, false),
        EnhancedUiAction::ExtendHold
    );
    assert_eq!(
        state.status(p1),
        EnhancedUiPidStatus::Suppressed {
            restore_at: 1_350_000_000
        }
    );

    assert_eq!(
        state.begin_burst(p1, 1_300_000_000, true),
        EnhancedUiAction::Skip
    );
    assert_eq!(
        state.status(p1),
        EnhancedUiPidStatus::Suppressed {
            restore_at: 1_350_000_000
        }
    );

    assert!(state.due_restores(1_349_999_999).is_empty());
    assert_eq!(state.due_restores(1_350_000_000), vec![p1]);
    assert_eq!(state.status(p1), EnhancedUiPidStatus::Idle);
    assert_eq!(state.next_restore_nanos(), None);

    state.note_already_off(p2, 2_000_000_000);
    assert_eq!(
        state.status(p2),
        EnhancedUiPidStatus::ConfirmedOff {
            until: 2_500_000_000
        }
    );
    assert!(state.due_restores(u64::MAX).is_empty());
    assert_eq!(
        state.begin_burst(p2, 2_499_999_999, false),
        EnhancedUiAction::Skip
    );
    assert_eq!(
        state.begin_burst(p2, 2_500_000_000, false),
        EnhancedUiAction::CheckAndDisable
    );
    assert_eq!(state.status(p2), EnhancedUiPidStatus::Idle);

    state.note_unsupported(p3);
    assert_eq!(state.status(p3), EnhancedUiPidStatus::Unsupported);
    assert_eq!(
        state.begin_burst(p3, 2_000_000_000, false),
        EnhancedUiAction::Skip
    );
    assert!(state.due_restores(u64::MAX).is_empty());
    state.forget_pid(p3);
    assert_eq!(state.status(p3), EnhancedUiPidStatus::Idle);
    assert_eq!(
        state.begin_burst(p3, 2_000_000_000, false),
        EnhancedUiAction::CheckAndDisable
    );

    state.note_disabled(p3, 500);
    state.note_disabled(p1, 400);
    state.note_disabled(p2, u64::MAX - 10);
    assert_eq!(
        state.status(p2),
        EnhancedUiPidStatus::Suppressed {
            restore_at: u64::MAX
        }
    );
    assert_eq!(state.due_restores(1_000_000_000), vec![p1, p3]);
    assert_eq!(state.due_restores(u64::MAX), vec![p2]);
    assert_eq!(state.check_invariants(), Ok(()));
}
