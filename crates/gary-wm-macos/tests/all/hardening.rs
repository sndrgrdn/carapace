#![cfg(all(test, target_os = "macos"))]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use gary_wm_macos::appkit::displays::DisplayReconfigObserver;
use gary_wm_macos::appkit::power::{is_loginwindow_frontmost, is_screen_locked};
use gary_wm_macos::appkit::workspace::{
    SecureInputStatus, expose_group_apps, process_bundle_and_launch_date, secure_event_input,
    stage_manager_enabled,
};
use gary_wm_macos::ax::{Attribute, is_trusted, is_trusted_standard};
use gary_wm_macos::process::{
    ignore_recovery_signals, own_pid, set_current_thread_user_interactive, write_atomic_0600,
};
use gary_wm_macos::spi::{
    Connection, DESKTOP_WINDOW_ROLE, FOCUS_CIRCUIT_BREAKER_THRESHOLD, FOCUS_EVENT_APPKIT_DEFINED,
    FOCUS_EVENT_MOUSE_DOWN, FOCUS_EVENT_MOUSE_UP, FOCUS_EVENT_PAYLOAD_LEN, FOCUS_EVENT_RECORD_LEN,
    FOCUS_EVENT_SAFE_COORD, FOCUS_SUBTYPE_ACTIVATE, FOCUS_SUBTYPE_DEACTIVATE, FocusCircuitBreaker,
    FocusSpiError, MAX_NOTIFY_WINDOWS, STICKY_WINDOW_TAG, cap_notify_windows,
    focus_same_app_window_private, is_27_3_or_later, is_sticky_window, os_version,
    probe_spi_symbols, same_app_focus_event_records,
};
use gary_wm_types::{Pid, WindowId};

fn wid(raw: u32) -> WindowId {
    assert!(raw > 0);
    WindowId::new(raw).unwrap_or(WindowId::MIN)
}

fn pid(raw: i32) -> Pid {
    assert!(raw > 0);
    Pid::new(raw).unwrap_or(Pid::ONE)
}

fn read_u16_le(buf: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([buf[offset], buf[offset + 1]])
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

fn unique_temp_dir(prefix: &str) -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let seq = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("{prefix}-{}-{seq}", std::process::id()));
    let _ignored = fs::remove_dir_all(&dir);
    assert!(fs::create_dir_all(&dir).is_ok());
    dir
}

#[test]
fn pick_unique_focused_window_distinguishes_none_unique_and_ambiguous() {
    use gary_wm_macos::spi::{UniqueFocus, WindowRow, pick_unique_focused_window};

    let row = |id: u32, level: i32, tags: u64, ordered_in: bool| WindowRow {
        id: WindowId::new(id),
        parent: None,
        tags,
        attributes: if ordered_in { 0x2 } else { 0 },
        level,
        ordered_in,
        is_sticky: false,
    };

    assert_eq!(pick_unique_focused_window([]), UniqueFocus::None);
    assert_eq!(
        pick_unique_focused_window([
            row(10, 0, 1, false),
            row(11, 3, 1, true),
            row(12, 0, 0, true),
        ]),
        UniqueFocus::None
    );
    assert_eq!(
        pick_unique_focused_window([
            row(10, 0, 1, false),
            row(20, 0, 1, true),
            row(20, 0, 1, true),
            row(30, 8, 1, true),
        ]),
        UniqueFocus::Unique(wid(20))
    );
    assert_eq!(
        pick_unique_focused_window([row(20, 0, 1, true), row(21, 0, 1, true)]),
        UniqueFocus::Ambiguous
    );
}

#[test]
fn sticky_window_tag_and_multi_space_boundaries() {
    assert_eq!(STICKY_WINDOW_TAG, 1 << 11);
    assert_eq!(STICKY_WINDOW_TAG, 0x800);
    assert!(!is_sticky_window(0, 0));
    assert!(!is_sticky_window(0, 1));
    assert!(is_sticky_window(0, 2));
    assert!(is_sticky_window(STICKY_WINDOW_TAG, 0));
    assert!(is_sticky_window(STICKY_WINDOW_TAG, 1));
    assert!(!is_sticky_window(!STICKY_WINDOW_TAG, 1));
}

#[test]
fn cap_notify_windows_respects_1024_cap_boundaries() {
    assert_eq!(MAX_NOTIFY_WINDOWS, 1024);
    assert!(cap_notify_windows(&[]).is_empty());

    for (len, expected_len) in [
        (1, 1),
        (1023, 1023),
        (1024, 1024),
        (1025, 1024),
        (2048, 1024),
        (2049, 1024),
    ] {
        let ids: Vec<u32> = (1..=u32::try_from(len).unwrap()).collect();
        let capped = cap_notify_windows(&ids);
        assert_eq!(capped.len(), expected_len);
        assert_eq!(capped, &ids[..expected_len]);
    }
}

#[test]
fn same_app_handoff_focus_records_have_exact_layout_and_sequence() {
    assert_eq!(FOCUS_EVENT_APPKIT_DEFINED, 0x0D);
    assert_eq!(FOCUS_SUBTYPE_ACTIVATE, 0x01);
    assert_eq!(FOCUS_SUBTYPE_DEACTIVATE, 0x02);

    let target = wid(0x2468_ACE0);
    let seq = same_app_focus_event_records(target);
    assert_eq!(seq.len(), 4);

    for (idx, (expected_type, expected_subtype)) in [
        (FOCUS_EVENT_APPKIT_DEFINED, FOCUS_SUBTYPE_DEACTIVATE),
        (FOCUS_EVENT_APPKIT_DEFINED, FOCUS_SUBTYPE_ACTIVATE),
        (FOCUS_EVENT_MOUSE_DOWN, 0),
        (FOCUS_EVENT_MOUSE_UP, 0),
    ]
    .into_iter()
    .enumerate()
    {
        let rec = &seq[idx];
        assert_eq!(rec.len(), FOCUS_EVENT_RECORD_LEN);
        assert_eq!(read_u32_le(rec, 0x04), FOCUS_EVENT_PAYLOAD_LEN);
        assert_eq!(rec[0x08], expected_type);
        for offset in [0x10, 0x18, 0x20, 0x28] {
            let coord = read_f64_le(rec, offset);
            assert_eq!(coord.to_bits(), FOCUS_EVENT_SAFE_COORD.to_bits());
        }
        assert_eq!(rec[0x3A], 0x10);
        assert_eq!(read_u32_le(rec, 0x3C), target.get());
        assert_eq!(read_u16_le(rec, 0x8A), expected_subtype);
        assert!(rec[0x00..0x04].iter().all(|&b| b == 0));
        assert!(rec[0x09..0x10].iter().all(|&b| b == 0));
        assert!(rec[0x30..0x3A].iter().all(|&b| b == 0));
        assert_eq!(rec[0x3B], 0);
        assert!(rec[0x40..0x8A].iter().all(|&b| b == 0));
        assert!(rec[0x8C..0x100].iter().all(|&b| b == 0));
    }

    let mut breaker = FocusCircuitBreaker::new();
    for _ in 0..FOCUS_CIRCUIT_BREAKER_THRESHOLD {
        let _ = breaker.record_failure();
    }
    let res = focus_same_app_window_private(pid(1), wid(1), &mut breaker);
    assert!(matches!(
        res,
        Err(FocusSpiError::CircuitOpen | FocusSpiError::UnsupportedOs)
    ));
}

#[test]
fn new_ax_attributes_roundtrip_and_trust_queries_are_safe() {
    for (attr, expected) in [
        (Attribute::Frontmost, "AXFrontmost"),
        (Attribute::ManualAccessibility, "AXManualAccessibility"),
        (Attribute::MinimizeButton, "AXMinimizeButton"),
    ] {
        assert_eq!(attr.name(), expected);
        assert_eq!(Attribute::from_name(expected), Some(attr));
    }
    let _standard = is_trusted_standard();
    let _all = is_trusted();
}

#[test]
fn write_atomic_0600_enforces_mode_replaces_atomically_and_cleans_up_on_error() {
    let dir = unique_temp_dir("gary-wm-atomic-0600");
    let target = dir.join("journal.json");

    for payload in [
        &b""[..],
        &b"first payload"[..],
        &[0x00, 0xFF, 0x0A, 0x7F, 0x80][..],
        &vec![0xABu8; 4096][..],
    ] {
        write_atomic_0600(&target, payload).expect("atomic write");
        assert_eq!(fs::read(&target).unwrap(), payload);
        assert_eq!(
            fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).unwrap();
    write_atomic_0600(&target, b"second payload").expect("replacement atomic write");
    assert_eq!(fs::read(&target).unwrap(), b"second payload");
    assert_eq!(
        fs::metadata(&target).unwrap().permissions().mode() & 0o777,
        0o600
    );

    let entries: Vec<String> = fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries, vec!["journal.json"]);

    let bad_parent = dir.join("missing-parent/journal.json");
    assert!(write_atomic_0600(&bad_parent, b"x").is_err());

    let existing_dir = dir.join("cannot-replace-dir");
    fs::create_dir(&existing_dir).unwrap();
    assert!(write_atomic_0600(&existing_dir, b"cannot overwrite dir").is_err());
    let leftovers: Vec<String> = fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(".gary-wm-atomic-"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "orphan temp files left: {leftovers:?}"
    );

    let _ignored = fs::remove_dir_all(&dir);
}

#[test]
fn probe_spi_symbols_and_desktop_role_windows_on_macos_host() {
    assert_eq!(DESKTOP_WINDOW_ROLE, 1);
    let report = probe_spi_symbols();
    let names: Vec<&str> = report.symbols().into_iter().map(|s| s.name).collect();
    assert_eq!(
        names,
        vec![
            "_SLPSSetFrontProcessWithOptions",
            "SLPSPostEventRecordTo",
            "SLPSGetKeyFocusProcess",
            "GetProcessForPID",
            "SLSCopyManagedDisplaySpaces",
            "SLSManagedDisplaysCopyRoleWindows",
        ]
    );
    assert_eq!(report.all_available(), report.missing().is_empty());
    if is_27_3_or_later(os_version()) {
        assert!(
            report.all_available(),
            "expected all 6 SPI symbols on macOS 27.3+, missing: {:?}",
            report.missing()
        );
    }

    let conn = Connection::main();
    let query = Connection::query();
    assert_ne!(
        query.id(),
        0,
        "Connection::query() must return a valid SkyLight connection"
    );
    assert_eq!(query.displays(), conn.displays());
    let spaces = query.current_space_ids();
    assert_eq!(spaces, conn.current_space_ids());
    assert_eq!(query.all_space_ids(), conn.all_space_ids());
    assert_eq!(query.focused_window_in_spaces(&[]), None);
    assert_eq!(
        query.focused_window_in_spaces(&spaces),
        conn.focused_window()
    );
    if spaces.len() == 1 {
        assert_eq!(
            query.focused_window_single_space(spaces[0]),
            conn.focused_window()
        );
    }
    assert_eq!(query.focused_window(), conn.focused_window());
    let all_desktops = query.all_desktop_role_windows();
    assert_eq!(all_desktops, conn.all_desktop_role_windows());
    if let Some(&desktop_wid) = all_desktops.first() {
        assert_eq!(
            query.is_window_sticky(desktop_wid),
            conn.is_window_sticky(desktop_wid)
        );
        assert_eq!(
            query.window_level(desktop_wid),
            conn.window_level(desktop_wid)
        );
        assert_eq!(
            query.window_frame(desktop_wid),
            conn.window_frame(desktop_wid)
        );
        assert_eq!(
            query.window_alpha(desktop_wid),
            conn.window_alpha(desktop_wid)
        );
        if let Some(alpha) = query.window_alpha(desktop_wid) {
            assert!(
                (0.0..=1.0).contains(&alpha),
                "unexpected desktop window alpha {alpha}"
            );
        }
        assert_eq!(query.window_pid(desktop_wid), conn.window_pid(desktop_wid));
        let info = query.window_info(desktop_wid).expect("desktop window info");
        assert_eq!(
            info.frame,
            query.window_frame(desktop_wid).unwrap_or(info.frame)
        );
        assert_eq!(info.pid, query.window_pid(desktop_wid));
        let batch = query.window_infos(&[desktop_wid]);
        assert_eq!(batch, vec![info]);
    }
    if let Some(first) = query.displays().first() {
        let per_display = query.desktop_role_windows(&first.uuid);
        for wid in &per_display {
            assert!(all_desktops.contains(wid));
        }
    }
    let _unknown = query.desktop_role_windows("00000000-0000-0000-0000-000000000000");
}

#[test]
fn readonly_system_probes_observer_and_qos_smoke_safety() {
    let _locked = is_screen_locked();
    let _loginwindow = is_loginwindow_frontmost();
    let _stage_manager = stage_manager_enabled();
    let _expose_group = expose_group_apps();
    match secure_event_input() {
        SecureInputStatus::Inactive | SecureInputStatus::Active { .. } => {}
    }

    let self_pid = own_pid().expect("own pid");
    let _bundle_launch = process_bundle_and_launch_date(self_pid);

    let observer = DisplayReconfigObserver::new(|_event| {}).expect("register reconfig observer");
    drop(observer);

    assert!(
        thread::spawn(set_current_thread_user_interactive)
            .join()
            .unwrap()
    );
}

#[test]
fn ignore_recovery_signals_ignores_all_four_signals_in_child_process() {
    let exe = std::env::current_exe().expect("test binary path");
    let status = Command::new(exe)
        .args([
            "--exact",
            "hardening::ignore_recovery_signals_child_helper",
            "--nocapture",
        ])
        .env("GARY_WM_TEST_IGNORE_SIGNALS_CHILD", "1")
        .status()
        .expect("spawn child test process");
    assert!(status.success(), "child died to ignored signal: {status}");
}

#[test]
#[expect(
    clippy::disallowed_methods,
    reason = "gates child-process signal test helper so parent test runner keeps default signals"
)]
fn ignore_recovery_signals_child_helper() {
    if std::env::var_os("GARY_WM_TEST_IGNORE_SIGNALS_CHILD").is_none() {
        return;
    }
    ignore_recovery_signals();
    let pid_str = std::process::id().to_string();
    for sig in ["-TERM", "-INT", "-HUP", "-PIPE"] {
        let st = Command::new("/bin/kill")
            .args([sig, &pid_str])
            .status()
            .expect("invoke /bin/kill");
        assert!(st.success(), "/bin/kill {sig} failed: {st}");
    }
}
