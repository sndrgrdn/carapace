use std::collections::{BTreeMap, VecDeque};
use std::os::unix::fs::PermissionsExt as _;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gary_wm::app::WATCHED_SIGNALS;
use gary_wm::cli::recover::{
    DisplayArea, PID_LAUNCH_TOLERANCE_SECS, RECOVERY_CONFIRM_TOLERANCE, RECOVERY_TOTAL_TIMEOUT,
    RecoverySummary, WindowRecoverOps, WindowRestoreOutcome, clamp_or_cascade_frame,
    frame_confirmed, pid_matches_entry, plan_recovery_targets, recover_journal_file_with,
    restore_pid_with_ops, restore_window_with_retry,
};
use gary_wm::cli::{Bundle, Environment, ExitStatus, Host, run};
use gary_wm::platform::executors::ax_frames::{
    ElementCache, FOCUS_CONFIRM_INTERVAL, FOCUS_CONFIRM_POLLS, FocusConfirm, FocusOps,
    FocusOutcome, confirm_frontmost, resolve_window_lookup_with_manual_ax, run_focus_pipeline,
    shrink_undershoot_policy,
};
use gary_wm::platform::executors::enhanced_ui::{
    EnhancedUiBackend, EnhancedUiController, EnhancedUiDisableOutcome, enhanced_ui_timeout,
};
use gary_wm::platform::executors::perform_file;
use gary_wm::platform::observe::{
    NSSCREEN_LAG_RETRY_DELAY, is_rescuable_modal_subrole, resolve_screens_with_retry,
};
use gary_wm::platform::{Queue, lock};
use gary_wm_core::ports::{AxError, FileOp, FileReply};
use gary_wm_core::recovery::{Entry, JournalDate, JournalFile, encode_journal};
use gary_wm_frames::driver::{DispatchPriority, FrameScheduler, ManualClock, WindowIo};
use gary_wm_frames::scheduler::dispatch_order;
use gary_wm_frames::write_plan::{
    HANG_BACKOFF, Responsiveness, SHRINK_UNDERSHOOT, WriteOp, plan_frame_write_with_policy,
};
use gary_wm_frames::{FrameJob, Time};
use gary_wm_macos::ax::{Attribute, AxError as SysAxError, MessagingTimeout};
use gary_wm_macos::signals::Signal;
use gary_wm_types::{Pid, Rect, Size, WindowId};

#[derive(Debug, PartialEq, Eq)]
enum FocusStep {
    SetMainAndFocused,
    PrivateCrossApp,
    PrivateSameApp,
    RaiseWindow,
    FrontmostPoll,
    Sleep(Duration),
    SetAppFrontmost,
}

struct FakeFocusOps {
    steps: Vec<FocusStep>,
    private_ok: bool,
    raise_result: Result<(), AxError>,
    frontmost_seq: VecDeque<Option<Pid>>,
    supersede_after_step: Option<usize>,
    live: Arc<AtomicBool>,
}

impl FakeFocusOps {
    fn new(private_ok: bool, frontmost: Vec<Option<Pid>>) -> Self {
        Self {
            steps: Vec::new(),
            private_ok,
            raise_result: Ok(()),
            frontmost_seq: frontmost.into(),
            supersede_after_step: None,
            live: Arc::new(AtomicBool::new(true)),
        }
    }

    fn record(&mut self, step: FocusStep) {
        self.steps.push(step);
        if self.supersede_after_step == Some(self.steps.len()) {
            self.live.store(false, Ordering::SeqCst);
        }
    }
}

impl FocusOps for FakeFocusOps {
    fn set_main_and_focused(&mut self) -> Result<(), AxError> {
        self.record(FocusStep::SetMainAndFocused);
        Ok(())
    }

    fn private_focus(&mut self, same_app: bool) -> bool {
        self.record(if same_app {
            FocusStep::PrivateSameApp
        } else {
            FocusStep::PrivateCrossApp
        });
        self.private_ok
    }

    fn raise_window(&mut self) -> Result<(), AxError> {
        self.record(FocusStep::RaiseWindow);
        self.raise_result
    }

    fn frontmost_pid(&mut self) -> Option<Pid> {
        self.record(FocusStep::FrontmostPoll);
        self.frontmost_seq.pop_front().flatten()
    }

    fn sleep(&mut self, duration: Duration) {
        self.record(FocusStep::Sleep(duration));
    }

    fn set_app_frontmost(&mut self) {
        self.record(FocusStep::SetAppFrontmost);
    }
}

#[test]
fn focus_pipeline_sets_main_before_private_spi_routes_same_app_and_skips_fallback_when_confirmed() {
    let pid = Pid::new(101).unwrap();
    let other = Pid::new(102).unwrap();

    // Cross-app: AXMain/AXFocused -> private cross-app -> AXRaise -> poll confirms on 2nd retry.
    let mut cross = FakeFocusOps::new(true, vec![Some(other), Some(other), Some(pid)]);
    let live = Arc::clone(&cross.live);
    let out = run_focus_pipeline(pid, false, &mut cross, &|| live.load(Ordering::SeqCst));
    assert_eq!(out, FocusOutcome::Done(Ok(())));
    assert_eq!(
        cross.steps,
        vec![
            FocusStep::SetMainAndFocused,
            FocusStep::PrivateCrossApp,
            FocusStep::RaiseWindow,
            FocusStep::FrontmostPoll,
            FocusStep::Sleep(FOCUS_CONFIRM_INTERVAL),
            FocusStep::FrontmostPoll,
            FocusStep::Sleep(FOCUS_CONFIRM_INTERVAL),
            FocusStep::FrontmostPoll,
        ]
    );

    // Same-app already frontmost: routes to private same-app, confirms immediately with 0 sleeps.
    let mut same = FakeFocusOps::new(true, vec![Some(pid)]);
    let live = Arc::clone(&same.live);
    let out = run_focus_pipeline(pid, true, &mut same, &|| live.load(Ordering::SeqCst));
    assert_eq!(out, FocusOutcome::Done(Ok(())));
    assert_eq!(
        same.steps,
        vec![
            FocusStep::SetMainAndFocused,
            FocusStep::PrivateSameApp,
            FocusStep::RaiseWindow,
            FocusStep::FrontmostPoll,
        ]
    );
}

#[test]
fn focus_pipeline_confirmation_failure_and_spi_error_trigger_frontmost_and_activate_fallback() {
    let pid = Pid::new(201).unwrap();
    let other = Pid::new(202).unwrap();

    // Private SPI returns Ok, but all confirmation polls fail -> 3 x 10ms sleeps -> AXFrontmost + activate_app.
    let mut unconfirmed = FakeFocusOps::new(true, vec![Some(other); FOCUS_CONFIRM_POLLS + 2]);
    let live = Arc::clone(&unconfirmed.live);
    let out = run_focus_pipeline(pid, false, &mut unconfirmed, &|| {
        live.load(Ordering::SeqCst)
    });
    assert_eq!(out, FocusOutcome::NeedsMainThreadActivate(Ok(())));
    assert_eq!(
        unconfirmed.steps,
        vec![
            FocusStep::SetMainAndFocused,
            FocusStep::PrivateCrossApp,
            FocusStep::RaiseWindow,
            FocusStep::FrontmostPoll,
            FocusStep::Sleep(FOCUS_CONFIRM_INTERVAL),
            FocusStep::FrontmostPoll,
            FocusStep::Sleep(FOCUS_CONFIRM_INTERVAL),
            FocusStep::FrontmostPoll,
            FocusStep::Sleep(FOCUS_CONFIRM_INTERVAL),
            FocusStep::FrontmostPoll,
            FocusStep::SetAppFrontmost,
        ]
    );

    // Private SPI fails (or breaker open) -> skips polling, raises, sets AXFrontmost + activate_app.
    let mut spi_err = FakeFocusOps::new(false, vec![Some(pid)]);
    let live = Arc::clone(&spi_err.live);
    let out = run_focus_pipeline(pid, true, &mut spi_err, &|| live.load(Ordering::SeqCst));
    assert_eq!(out, FocusOutcome::NeedsMainThreadActivate(Ok(())));
    assert_eq!(
        spi_err.steps,
        vec![
            FocusStep::SetMainAndFocused,
            FocusStep::PrivateSameApp,
            FocusStep::RaiseWindow,
            FocusStep::SetAppFrontmost,
        ]
    );

    // Superseded during confirmation poll -> returns Superseded without fallback.
    let mut superseded = FakeFocusOps::new(true, vec![Some(other); 5]);
    superseded.supersede_after_step = Some(5); // right after first 10ms sleep
    let live = Arc::clone(&superseded.live);
    let out = run_focus_pipeline(pid, false, &mut superseded, &|| live.load(Ordering::SeqCst));
    assert_eq!(out, FocusOutcome::Done(Err(AxError::Superseded)));
    assert!(!superseded.steps.contains(&FocusStep::SetAppFrontmost));

    // Direct helper check for confirm_frontmost bounds.
    let mut sleeps = Vec::new();
    let res = confirm_frontmost(pid, || Some(other), |d| sleeps.push(d), &|| true);
    assert_eq!(res, FocusConfirm::NotConfirmed);
    assert_eq!(sleeps, vec![Duration::from_millis(10); 3]);
}

#[test]
fn watched_signals_include_sighup_and_perform_file_writes_0600_atomically() {
    assert!(WATCHED_SIGNALS.contains(&Signal::Terminate));
    assert!(WATCHED_SIGNALS.contains(&Signal::Interrupt));
    assert!(WATCHED_SIGNALS.contains(&Signal::Hangup));

    let tmp = std::env::temp_dir().join(format!("gary-wm-wavec-file-{}", std::process::id()));
    drop(std::fs::remove_dir_all(&tmp));
    let path = tmp.join("nested/journal.json");
    let payload = br#"{"pid":1,"windows":[]}"#.to_vec();

    let reply = perform_file(&path, &FileOp::Write(payload.clone())).unwrap();
    assert_eq!(reply, FileReply::Done);
    assert_eq!(std::fs::read(&path).unwrap(), payload);
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);

    drop(std::fs::remove_dir_all(&tmp));
}

#[test]
fn watchdog_pid_reuse_display_clamping_and_retry_confirmation() {
    assert_eq!(RECOVERY_TOTAL_TIMEOUT, Duration::from_secs(60));
    assert_eq!(RECOVERY_CONFIRM_TOLERANCE, 64.0);
    assert_eq!(PID_LAUNCH_TOLERANCE_SECS, 2.0);

    // PID reuse check: bundle_id + launchDate within 2 s tolerance.
    let seen = 1_700_000_100.0;
    assert!(pid_matches_entry(
        Some("com.apple.Safari"),
        seen,
        Some((Some("com.apple.Safari"), Some(seen - 500.0)))
    ));
    assert!(pid_matches_entry(
        Some("com.apple.Safari"),
        seen,
        Some((Some("com.apple.Safari"), Some(seen + 2.0)))
    ));
    assert!(!pid_matches_entry(
        Some("com.apple.Safari"),
        seen,
        Some((Some("com.apple.Safari"), Some(seen + 2.1)))
    ));
    assert!(!pid_matches_entry(
        Some("com.apple.Safari"),
        seen,
        Some((Some("com.apple.Terminal"), Some(seen - 10.0)))
    ));
    assert!(!pid_matches_entry(Some("com.apple.Safari"), seen, None));
    assert!(pid_matches_entry(None, seen, None));

    // Off-screen clamping / cascading onto main display's visible_area.
    let main_vis = Rect::new(0.0, 25.0, 1440.0, 875.0);
    let displays = vec![
        DisplayArea {
            frame: Rect::new(1440.0, 0.0, 1920.0, 1080.0),
            visible_area: Rect::new(1440.0, 25.0, 1920.0, 1055.0),
            main: false,
        },
        DisplayArea {
            frame: Rect::new(0.0, 0.0, 1440.0, 900.0),
            visible_area: main_vis,
            main: true,
        },
    ];
    let on_secondary = Rect::new(1500.0, 100.0, 800.0, 600.0);
    assert_eq!(
        clamp_or_cascade_frame(on_secondary, &displays, 0),
        on_secondary
    );

    let offscreen = Rect::new(-2500.0, 100.0, 800.0, 600.0);
    let r0 = clamp_or_cascade_frame(offscreen, &displays, 0);
    let r1 = clamp_or_cascade_frame(offscreen, &displays, 1);
    assert_ne!(r0.origin, r1.origin);
    for r in [r0, r1] {
        assert!(r.min_x() >= main_vis.min_x() && r.max_x() <= main_vis.max_x());
        assert!(r.min_y() >= main_vis.min_y() && r.max_y() <= main_vis.max_y());
        assert_eq!(r.size, Size::new(800.0, 600.0));
    }

    let oversized = Rect::new(5000.0, 5000.0, 2500.0, 1600.0);
    let clamped = clamp_or_cascade_frame(oversized, &displays, 0);
    assert_eq!(clamped, main_vis);

    // Confirmation tolerance (64 pt).
    let target = Rect::new(100.0, 200.0, 800.0, 600.0);
    assert!(frame_confirmed(
        Rect::new(164.0, 136.0, 736.0, 664.0),
        target,
        RECOVERY_CONFIRM_TOLERANCE
    ));
    assert!(!frame_confirmed(
        Rect::new(165.0, 200.0, 800.0, 600.0),
        target,
        RECOVERY_CONFIRM_TOLERANCE
    ));
}

struct FakeRecoverOps {
    writes: Vec<(Pid, WindowId, Rect)>,
    found: bool,
    reads: VecDeque<Option<Rect>>,
}

impl WindowRecoverOps for FakeRecoverOps {
    fn write_size_pos_size(&mut self, pid: Pid, wid: WindowId, target: Rect) -> bool {
        self.writes.push((pid, wid, target));
        self.found
    }

    fn read_window_frame(&mut self, _wid: WindowId) -> Option<Rect> {
        self.reads.pop_front().flatten()
    }
}

#[test]
fn watchdog_retry_deadline_cap_and_journal_cleanup() {
    let pid = Pid::new(501).unwrap();
    let reused_pid = Pid::new(502).unwrap();
    let w1 = WindowId::new(11).unwrap();
    let w2 = WindowId::new(12).unwrap();
    let target = Rect::new(100.0, 100.0, 600.0, 400.0);

    // Attempt 1 misses (> 64pt off), attempt 2 (1 retry) lands within 64pt -> Restored.
    let mut ops = FakeRecoverOps {
        writes: Vec::new(),
        found: true,
        reads: VecDeque::from([
            Some(Rect::new(900.0, 900.0, 600.0, 400.0)),
            Some(Rect::new(120.0, 110.0, 590.0, 410.0)),
        ]),
    };
    assert_eq!(
        restore_window_with_retry(&mut ops, pid, w1, target, &|| false),
        WindowRestoreOutcome::Restored
    );
    assert_eq!(ops.writes.len(), 2);

    // Both attempts unconfirmed -> Unconfirmed after 2 writes.
    let mut unconf = FakeRecoverOps {
        writes: Vec::new(),
        found: true,
        reads: VecDeque::from([
            Some(Rect::new(900.0, 900.0, 600.0, 400.0)),
            Some(Rect::new(900.0, 900.0, 600.0, 400.0)),
        ]),
    };
    assert_eq!(
        restore_window_with_retry(&mut unconf, pid, w1, target, &|| false),
        WindowRestoreOutcome::Unconfirmed
    );
    assert_eq!(unconf.writes.len(), 2);

    // 60 s deadline reached -> TimedOut with 0 writes.
    let mut timed = FakeRecoverOps {
        writes: Vec::new(),
        found: true,
        reads: VecDeque::new(),
    };
    let summary = restore_pid_with_ops(&mut timed, pid, &[(w1, target), (w2, target)], &|| true);
    assert_eq!(
        summary,
        RecoverySummary {
            attempted: 1,
            restored: 0,
            not_found: 0,
            unconfirmed: 0,
            timed_out: 1,
        }
    );
    assert!(timed.writes.is_empty());
    assert!(!summary.should_remove_journal());

    // End-to-end recover_journal_file_with: filters reused PID, clamps off-screen frame, removes journal on success.
    let tmp = std::env::temp_dir().join(format!("gary-wm-wavec-recover-{}", std::process::id()));
    drop(std::fs::remove_dir_all(&tmp));
    std::fs::create_dir_all(&tmp).unwrap();
    let jpath = tmp.join("journal.json");
    let seen = 1_700_000_500.0;
    let journal = JournalFile {
        pid: 1,
        launched: JournalDate::from_since_1970(seen),
        boot_session_uuid: Some("boot-abc".into()),
        active_workspaces: BTreeMap::new(),
        windows: vec![
            Entry {
                id: w1.get(),
                pid: pid.get(),
                bundle_id: Some("com.example.good".into()),
                first_seen: JournalDate::from_since_1970(seen),
                frame: Rect::new(-3000.0, 0.0, 700.0, 500.0),
                workspace: None,
            },
            Entry {
                id: w2.get(),
                pid: reused_pid.get(),
                bundle_id: Some("com.example.old".into()),
                first_seen: JournalDate::from_since_1970(seen),
                frame: Rect::new(50.0, 50.0, 700.0, 500.0),
                workspace: None,
            },
        ],
    };
    let bytes = encode_journal(&journal).unwrap();
    std::fs::write(&jpath, &bytes).unwrap();
    let displays = vec![DisplayArea {
        frame: Rect::new(0.0, 0.0, 1440.0, 900.0),
        visible_area: Rect::new(0.0, 25.0, 1440.0, 875.0),
        main: true,
    }];
    let planned = plan_recovery_targets(
        &journal.windows,
        &displays,
        |_| true,
        |p| {
            if p == pid {
                Some((Some("com.example.good".into()), Some(seen - 50.0)))
            } else {
                Some((Some("com.example.reused".into()), Some(seen + 10.0)))
            }
        },
    );
    assert_eq!(planned.len(), 1);
    let clamped_target = planned[&pid][0].1;
    assert_eq!(clamped_target, Rect::new(0.0, 25.0, 700.0, 500.0));

    let mut ok_ops = FakeRecoverOps {
        writes: Vec::new(),
        found: true,
        reads: VecDeque::from([Some(clamped_target)]),
    };
    let res = recover_journal_file_with(
        &jpath,
        Some("boot-abc"),
        &displays,
        |_| true,
        |p| {
            if p == pid {
                Some((Some("com.example.good".into()), Some(seen - 50.0)))
            } else {
                Some((Some("com.example.reused".into()), Some(seen + 10.0)))
            }
        },
        &mut ok_ops,
        &|| false,
    );
    assert!(res.should_remove_journal());
    assert_eq!(res.restored, 1);
    assert!(
        !jpath.exists(),
        "journal should be removed after successful recovery"
    );

    // Failed/timed-out recovery keeps journal on disk.
    std::fs::write(&jpath, &bytes).unwrap();
    let mut fail_ops = FakeRecoverOps {
        writes: Vec::new(),
        found: true,
        reads: VecDeque::from([None, None]),
    };
    let fail_res = recover_journal_file_with(
        &jpath,
        Some("boot-abc"),
        &displays,
        |_| true,
        |p| {
            if p == pid {
                Some((Some("com.example.good".into()), Some(seen - 50.0)))
            } else {
                None
            }
        },
        &mut fail_ops,
        &|| false,
    );
    assert!(!fail_res.should_remove_journal());
    assert!(
        jpath.exists(),
        "journal should remain if recovery did not confirm"
    );

    // Verify `--recover-parked` invokes Host::ignore_recovery_signals immediately.
    struct SignalCheckHost {
        ignored_signals: bool,
    }
    impl Host for SignalCheckHost {
        fn stdout(&mut self, _text: &str) -> bool {
            true
        }
        fn stderr(&mut self, _text: &str) {}
        fn read_stdin_to_end(&mut self) -> Vec<u8> {
            b"clean\n".to_vec()
        }
        fn ignore_recovery_signals(&mut self) {
            self.ignored_signals = true;
        }
    }
    let mut host = SignalCheckHost {
        ignored_signals: false,
    };
    let env = Environment {
        home: tmp.clone(),
        temp_dir: tmp.clone(),
        current_dir: tmp.clone(),
        bundle: Bundle::default(),
    };
    assert_eq!(
        run(
            vec![
                "--recover-parked".into(),
                jpath.to_string_lossy().into_owned()
            ],
            env,
            &mut host,
        ),
        ExitStatus::Success
    );
    assert!(host.ignored_signals);

    drop(std::fs::remove_dir_all(&tmp));
}

#[derive(Clone)]
struct TimeoutEnhancedUi {
    now_nanos: Arc<AtomicU64>,
    outcome: EnhancedUiDisableOutcome,
    call_duration_nanos: u64,
}

impl EnhancedUiBackend for TimeoutEnhancedUi {
    fn now_nanos(&self) -> u64 {
        self.now_nanos.load(Ordering::SeqCst)
    }
    fn assistive_active(&self) -> bool {
        false
    }
    fn disable_if_enabled(&self, _pid: Pid) -> EnhancedUiDisableOutcome {
        self.now_nanos
            .fetch_add(self.call_duration_nanos, Ordering::SeqCst);
        self.outcome
    }
    fn restore(&self, _pid: Pid) {}
}

#[test]
fn enhanced_ui_short_timeout_trips_responsiveness_backoff_and_lazy_manual_ax_triggers_once() {
    assert!(enhanced_ui_timeout().as_secs() <= 0.05);
    assert!(enhanced_ui_timeout().as_secs() < MessagingTimeout::FRAME.as_secs());

    let hung = Pid::new(601).unwrap();
    let resp = Arc::new(Mutex::new(Responsiveness::new()));
    let backend = TimeoutEnhancedUi {
        now_nanos: Arc::new(AtomicU64::new(10_000_000_000)),
        outcome: EnhancedUiDisableOutcome::TimedOut,
        call_duration_nanos: 50_000_000, // 50 ms short timeout
    };
    let ctrl = EnhancedUiController::new_manual_with_responsiveness(backend, Arc::clone(&resp));
    ctrl.begin_burst(hung);

    let after = Time::from_duration(Duration::from_nanos(10_050_000_000));
    assert!(lock(&resp).should_skip(hung, after));
    assert!(lock(&resp).should_skip(
        hung,
        after.saturating_add(HANG_BACKOFF - Duration::from_millis(1))
    ));
    assert!(!lock(&resp).should_skip(hung, after.saturating_add(HANG_BACKOFF)));

    // Lazy AXManualAccessibility: only on empty AXWindows + live layer-0 window, once per PID until forget_pid.
    let seam = Queue::new(|| {}, false);
    let cache = ElementCache::new(seam, Arc::clone(&resp));
    let electron_pid = Pid::new(602).unwrap();

    // Non-empty AXWindows -> must NOT trigger manual AX.
    let mut manual_triggers = 0usize;
    let res = resolve_window_lookup_with_manual_ax(
        || (Ok(Some(vec![1u32, 2u32])), Duration::from_millis(1)),
        || {
            manual_triggers += 1;
            true
        },
        |_| (Ok(None), Duration::from_millis(1)),
        |&id| id == 99,
    );
    assert_eq!(res, Ok(None));
    assert_eq!(manual_triggers, 0);

    // Empty AXWindows + live layer-0 -> triggers once and retries AXWindows to find window 99.
    let mut calls = 0usize;
    let mut enable_calls = 0usize;
    let found = resolve_window_lookup_with_manual_ax(
        || {
            calls += 1;
            if calls == 1 {
                (Ok(Some(Vec::<u32>::new())), Duration::from_millis(1))
            } else {
                (Ok(Some(vec![99u32])), Duration::from_millis(1))
            }
        },
        || {
            cache.try_enable_manual_ax_with(
                electron_pid,
                || true,
                || {
                    enable_calls += 1;
                },
            )
        },
        |_| (Ok(None), Duration::from_millis(1)),
        |&id| id == 99,
    );
    assert_eq!(found, Ok(Some(99)));
    assert_eq!(calls, 2);
    assert_eq!(enable_calls, 1);
    assert!(cache.has_manual_ax_enabled(electron_pid));

    // Second empty AXWindows for same PID -> cached, must NOT re-trigger.
    let mut second_calls = 0usize;
    let found2 = resolve_window_lookup_with_manual_ax(
        || {
            second_calls += 1;
            (Ok(Some(Vec::<u32>::new())), Duration::from_millis(1))
        },
        || {
            cache.try_enable_manual_ax_with(
                electron_pid,
                || true,
                || {
                    enable_calls += 1;
                },
            )
        },
        |_| (Ok(None), Duration::from_millis(1)),
        |&id| id == 99,
    );
    assert_eq!(found2, Ok(None));
    assert_eq!(second_calls, 1);
    assert_eq!(enable_calls, 1);

    // forget_pid clears the cache so a subsequent lookup can trigger again.
    cache.forget_pid(electron_pid);
    assert!(!cache.has_manual_ax_enabled(electron_pid));
    assert!(cache.try_enable_manual_ax_with(
        electron_pid,
        || true,
        || {
            enable_calls += 1;
        },
    ));
    assert_eq!(enable_calls, 2);

    // CannotComplete on AXWindows must short-circuit without trying manual AX or fallbacks.
    let mut fallback_hits = 0usize;
    let err = resolve_window_lookup_with_manual_ax(
        || (Err(SysAxError::CannotComplete), Duration::from_millis(500)),
        || {
            enable_calls += 1;
            true
        },
        |_attr: Attribute| {
            fallback_hits += 1;
            (Ok(None), Duration::from_millis(1))
        },
        |&id: &u32| id == 99,
    );
    assert_eq!(
        err,
        Err((SysAxError::CannotComplete, Duration::from_millis(500)))
    );
    assert_eq!(enable_calls, 2);
    assert_eq!(fallback_hits, 0);
}

#[derive(Clone)]
struct RecordingIo {
    prepared: Arc<AtomicUsize>,
    frames: Arc<Mutex<BTreeMap<WindowId, Rect>>>,
}

impl WindowIo for RecordingIo {
    fn prepare(&self, _pid: Pid) {
        self.prepared.fetch_add(1, Ordering::SeqCst);
    }
    fn alive(&self, _pid: Pid) -> bool {
        true
    }
    fn read(&self, job: &FrameJob) -> Option<Rect> {
        lock(&self.frames).get(&job.id).copied()
    }
    fn write(
        &self,
        job: &FrameJob,
        _current: Option<Rect>,
    ) -> gary_wm_frames::driver::WriteOutcome {
        lock(&self.frames).insert(job.id, job.frame);
        gary_wm_frames::driver::WriteOutcome::Applied
    }
}

#[test]
fn priority_dispatch_orders_focus_first_and_slow_pids_and_bottom_edge_undershoot_is_targeted() {
    // 1. Targeted bottom-edge shrink undershoot via display_max_y.
    let bottom_policy = shrink_undershoot_policy(Some(1080.0));
    let bottom_prev = Rect::new(0.0, 200.0, 800.0, 880.0); // max_y = 1080
    let bottom_target = Rect::new(0.0, 200.0, 800.0, 700.0); // shrinks height near bottom edge
    let bottom_plan = plan_frame_write_with_policy(Some(bottom_prev), bottom_target, bottom_policy);
    assert_eq!(
        bottom_plan,
        vec![
            WriteOp::Size(Size::new(800.0, 700.0 - SHRINK_UNDERSHOOT)),
            WriteOp::Size(Size::new(800.0, 700.0)),
        ]
    );

    // Mid-screen shrink far from display_max_y -> NO undershoot!
    let mid_prev = Rect::new(0.0, 100.0, 800.0, 500.0); // max_y = 600 (480 pt from 1080)
    let mid_target = Rect::new(0.0, 100.0, 800.0, 400.0);
    let mid_plan = plan_frame_write_with_policy(Some(mid_prev), mid_target, bottom_policy);
    assert_eq!(mid_plan, vec![WriteOp::Size(Size::new(800.0, 400.0))]);

    // display_max_y = None -> ShrinkUndershoot::None, no undershoot even at bottom edge.
    let none_plan = plan_frame_write_with_policy(
        Some(bottom_prev),
        bottom_target,
        shrink_undershoot_policy(None),
    );
    assert_eq!(none_plan, vec![WriteOp::Size(Size::new(800.0, 700.0))]);

    // 2. Responsiveness::slow_pids + DispatchPriority::with_focus_first + with_slow_pids.
    let slow_pid = Pid::new(10).unwrap();
    let normal_pid = Pid::new(20).unwrap();
    let focus_pid = Pid::new(30).unwrap();
    let mut resp = Responsiveness::new();
    let t = Time::from_duration(Duration::from_secs(1));
    for _ in 0..20 {
        resp.record_call(slow_pid, t, Duration::from_millis(120), false);
    }
    resp.record_call(normal_pid, t, Duration::from_millis(5), false);
    resp.record_call(focus_pid, t, Duration::from_millis(5), false);
    let slow = resp.slow_pids();
    assert!(slow.contains(&slow_pid));
    assert!(!slow.contains(&normal_pid));

    let priority = DispatchPriority::new()
        .with_focus_first(Some(focus_pid))
        .with_slow_pids(slow);
    assert_eq!(
        dispatch_order(
            &[slow_pid, normal_pid, focus_pid],
            priority.focus_first,
            &priority.slow_pids,
        ),
        vec![focus_pid, normal_pid, slow_pid]
    );

    let io = RecordingIo {
        prepared: Arc::new(AtomicUsize::new(0)),
        frames: Arc::new(Mutex::new(BTreeMap::new())),
    };
    let sched = FrameScheduler::with_clock(io.clone(), ManualClock::new(), Duration::ZERO);
    let jobs = vec![
        FrameJob::new(
            slow_pid,
            WindowId::new(1).unwrap(),
            Rect::new(0.0, 0.0, 400.0, 400.0),
        ),
        FrameJob::new(
            normal_pid,
            WindowId::new(2).unwrap(),
            Rect::new(400.0, 0.0, 400.0, 400.0),
        ),
        FrameJob::new(
            focus_pid,
            WindowId::new(3).unwrap(),
            Rect::new(800.0, 0.0, 400.0, 400.0),
        ),
    ];
    let (tx, rx) = std::sync::mpsc::channel();
    sched.submit_then_with_priority(jobs, &priority, move |res| {
        drop(tx.send(res));
    });
    let results = rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(results.len(), 3);
    assert_eq!(io.prepared.load(Ordering::SeqCst), 3);
    sched.shutdown();
}

#[test]
fn nsscreen_lag_retry_and_modal_subrole_filtering() {
    // No lag -> 1 fetch, 0 sleeps.
    let mut fetches = 0usize;
    let mut sleeps = Vec::new();
    let (screens, missing) = resolve_screens_with_retry(
        &[1, 2],
        || {
            fetches += 1;
            vec![1u32, 2u32]
        },
        |&id| Some(id),
        |d| sleeps.push(d),
    );
    assert_eq!((fetches, screens, missing), (1, vec![1, 2], vec![]));
    assert!(sleeps.is_empty());

    // Transient lag -> 2 fetches, 1 sleep of 20 ms, resolved.
    let mut fetches = 0usize;
    let mut sleeps = Vec::new();
    let (screens, missing) = resolve_screens_with_retry(
        &[1, 2],
        || {
            fetches += 1;
            if fetches == 1 {
                vec![1u32]
            } else {
                vec![1u32, 2u32]
            }
        },
        |&id| Some(id),
        |d| sleeps.push(d),
    );
    assert_eq!((fetches, screens, missing), (2, vec![1, 2], vec![]));
    assert_eq!(sleeps, vec![NSSCREEN_LAG_RETRY_DELAY]);

    // Persistent lag -> 2 fetches, 1 sleep of 20 ms, still missing [2].
    let mut fetches = 0usize;
    let mut sleeps = Vec::new();
    let (_screens, missing) = resolve_screens_with_retry(
        &[1, 2],
        || {
            fetches += 1;
            vec![1u32]
        },
        |&id| Some(id),
        |d| sleeps.push(d),
    );
    assert_eq!((fetches, missing), (2, vec![2]));
    assert_eq!(sleeps, vec![NSSCREEN_LAG_RETRY_DELAY]);

    // Modal rescue subrole filtering.
    assert!(is_rescuable_modal_subrole(Some("AXStandardWindow")));
    assert!(is_rescuable_modal_subrole(Some("AXDialog")));
    assert!(is_rescuable_modal_subrole(Some("AXSystemDialog")));
    assert!(is_rescuable_modal_subrole(Some("AXSheet")));
    assert!(!is_rescuable_modal_subrole(Some("AXUnknown")));
    assert!(!is_rescuable_modal_subrole(Some("AXFloatingWindow")));
    assert!(!is_rescuable_modal_subrole(None));
}

#[test]
fn watchdog_ax_lookup_failure_on_live_window_retries_and_preserves_journal() {
    let pid = Pid::new(701).unwrap();
    let wid = WindowId::new(77).unwrap();
    let target = Rect::new(100.0, 100.0, 600.0, 400.0);
    let live_parked = Rect::new(1437.0, 836.0, 600.0, 400.0);

    // AX lookup fails (write_size_pos_size -> false), but window still exists in WindowServer -> retries and returns Unconfirmed.
    let mut live_miss = FakeRecoverOps {
        writes: Vec::new(),
        found: false,
        reads: VecDeque::from([Some(live_parked), Some(live_parked)]),
    };
    assert_eq!(
        restore_window_with_retry(&mut live_miss, pid, wid, target, &|| false),
        WindowRestoreOutcome::Unconfirmed
    );
    assert_eq!(live_miss.writes.len(), 2);

    // Genuinely closed window (AX lookup fails AND read_window_frame -> None) -> NotFound on attempt 1.
    let mut closed = FakeRecoverOps {
        writes: Vec::new(),
        found: false,
        reads: VecDeque::from([None]),
    };
    assert_eq!(
        restore_window_with_retry(&mut closed, pid, wid, target, &|| false),
        WindowRestoreOutcome::NotFound
    );
    assert_eq!(closed.writes.len(), 1);

    // End-to-end: AX lookup failure on a live window must keep journal.json on disk.
    let tmp = std::env::temp_dir().join(format!("gary-wm-wavec-ax-miss-{}", std::process::id()));
    drop(std::fs::remove_dir_all(&tmp));
    std::fs::create_dir_all(&tmp).unwrap();
    let jpath = tmp.join("journal.json");
    let seen = 1_700_000_700.0;
    let journal = JournalFile {
        pid: 1,
        launched: JournalDate::from_since_1970(seen),
        boot_session_uuid: Some("boot-ax-miss".into()),
        active_workspaces: BTreeMap::new(),
        windows: vec![Entry {
            id: wid.get(),
            pid: pid.get(),
            bundle_id: Some("com.example.live".into()),
            first_seen: JournalDate::from_since_1970(seen),
            frame: target,
            workspace: None,
        }],
    };
    std::fs::write(&jpath, encode_journal(&journal).unwrap()).unwrap();
    let mut ops = FakeRecoverOps {
        writes: Vec::new(),
        found: false,
        reads: VecDeque::from([Some(live_parked), Some(live_parked)]),
    };
    let summary = recover_journal_file_with(
        &jpath,
        Some("boot-ax-miss"),
        &[],
        |_| true,
        |_| Some((Some("com.example.live".into()), Some(seen - 10.0))),
        &mut ops,
        &|| false,
    );
    assert_eq!(summary.unconfirmed, 1);
    assert_eq!(summary.not_found, 0);
    assert!(!summary.should_remove_journal());
    assert!(
        jpath.exists(),
        "journal must stay on disk when AX lookup fails on a live window"
    );
    drop(std::fs::remove_dir_all(&tmp));
}
