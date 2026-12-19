use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use gary_wm::cli::{Bundle, Environment, ExitStatus, Host, run};
use gary_wm::platform::executors::ax_frames::{
    apply_lookup_result, record_ax_outcome, resolve_window_lookup, should_evict_handle,
    window_answer_with,
};
use gary_wm::platform::executors::enhanced_ui::{
    ControllerMode, EnhancedUiBackend, EnhancedUiController, EnhancedUiDisableOutcome,
};
use gary_wm::platform::executors::focus::run_private_focus_unlocked;
use gary_wm::platform::executors::{cover_color, cover_specs};
use gary_wm::platform::observe::{ax_query_if_responsive, canary_error_ok};
use gary_wm::platform::sources::map_power_event;
use gary_wm::platform::{Item, Queue, lock};
use gary_wm_core::effect::CoverPlacement;
use gary_wm_core::event::Event;
use gary_wm_core::model::DisplayUuid;
use gary_wm_core::parking::ParkingCorner;
use gary_wm_core::power::PowerEvent as CorePowerEvent;
use gary_wm_core::recovery::{Entry, JournalDate, JournalFile, encode_journal};
use gary_wm_core::timer::{TimerId, TimerKind, Tokens};
use gary_wm_frames::Time;
use gary_wm_frames::write_plan::{
    HANG_BACKOFF, HANG_THRESHOLD, Responsiveness, SHRINK_UNDERSHOOT, UNANSWERED_AFTER, WriteOp,
    plan_frame_write,
};
use gary_wm_macos::appkit::power::PowerEvent as MacPowerEvent;
use gary_wm_macos::ax::{Attribute, AxError as SysAxError};
use gary_wm_macos::spi::{
    ENHANCED_UI_CONFIRMED_OFF_TTL, ENHANCED_UI_RESTORE_DELAY, EnhancedUiPidStatus,
};
use gary_wm_types::{Pid, Rect, Size};

#[test]
fn queue_coalesces_wakeups() {
    let wakes = Arc::new(Mutex::new(0usize));
    let w = Arc::clone(&wakes);
    let q = Queue::new(move || *w.lock().unwrap() += 1, false);
    let timer = TimerId {
        kind: TimerKind::StatusRefresh,
        token: Tokens::new().issue(),
    };
    q.deliver(Event::Timer(timer));
    q.push(Item::Commands);
    assert_eq!((q.len(), *wakes.lock().unwrap()), (2, 1));
    assert!(matches!(q.pop(), Some(Item::Event(Event::Timer(_)))));
    assert!(matches!(q.pop(), Some(Item::Commands)));
    assert!(q.pop().is_none());
    q.deliver(Event::ActiveSpaceChanged);
    assert_eq!(*wakes.lock().unwrap(), 2);
}

#[test]
fn step_write_ops_avoids_duplicate_size_and_skips_noops() {
    use gary_wm::platform::executors::step_write_ops;
    use gary_wm_frames::write_plan::WriteOp;
    use gary_wm_types::{Point, Size};

    let base = Rect::new(100.0, 40.0, 600.0, 800.0);
    // No-op within tolerance emits zero AX writes.
    assert!(step_write_ops(Some(base), Rect::new(100.2, 40.2, 600.1, 799.9)).is_empty());
    // Pure move emits only Position.
    assert_eq!(
        step_write_ops(Some(base), Rect::new(200.0, 40.0, 600.0, 800.0)).as_slice(),
        &[WriteOp::Position(Point::new(200.0, 40.0))]
    );
    // Mixed-axis resize (wider + shorter) emits at most 2 ops, never duplicate Size.
    let mixed = Rect::new(50.0, 120.0, 900.0, 500.0);
    let ops = step_write_ops(Some(base), mixed);
    assert_eq!(
        ops.as_slice(),
        &[
            WriteOp::Position(Point::new(50.0, 120.0)),
            WriteOp::Size(Size::new(900.0, 500.0)),
        ]
    );
    // Pure shrink puts Size before Position.
    let smaller = Rect::new(50.0, 120.0, 400.0, 500.0);
    assert_eq!(
        step_write_ops(Some(base), smaller).as_slice(),
        &[
            WriteOp::Size(Size::new(400.0, 500.0)),
            WriteOp::Position(Point::new(50.0, 120.0)),
        ]
    );
}

#[test]
fn cover_specs_maps_corners_scale_and_appearance_colors() {
    let placements = vec![
        CoverPlacement {
            display: DisplayUuid::new("disp-1"),
            corner: ParkingCorner::BottomRight,
            frame: Rect::new(1437.0, 836.0, 3.0, 64.0),
            scale: 2.0,
            dark: true,
        },
        CoverPlacement {
            display: DisplayUuid::new("disp-2"),
            corner: ParkingCorner::BottomEdge,
            frame: Rect::new(400.0, 897.0, 200.0, 3.0),
            scale: 1.0,
            dark: false,
        },
    ];
    let specs = cover_specs(&placements);
    assert_eq!(specs.len(), 2);
    assert_eq!(
        (specs[0].key.display_uuid.as_str(), specs[0].key.slot),
        ("disp-1", 0)
    );
    assert_eq!(
        (specs[1].key.display_uuid.as_str(), specs[1].key.slot),
        ("disp-2", 4)
    );
    assert_eq!(specs[0].color, cover_color(true));
    assert_eq!(specs[1].color, cover_color(false));
    assert_ne!(cover_color(true), cover_color(false));
    assert_eq!(specs[0].scale, 2.0);
    assert_eq!(specs[1].scale, 1.0);
}

struct WatchdogHost {
    stdin: Vec<u8>,
    stdout: String,
    stderr: String,
}

impl Host for WatchdogHost {
    fn stdout(&mut self, text: &str) -> bool {
        self.stdout.push_str(text);
        true
    }
    fn stderr(&mut self, text: &str) {
        self.stderr.push_str(text);
    }
    fn read_stdin_to_end(&mut self) -> Vec<u8> {
        self.stdin.clone()
    }
}

#[test]
fn recover_parked_cli_clean_exit_and_recover_dispatch() {
    let tmp = std::env::temp_dir().join(format!("gary-wm-recover-test-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let env = Environment {
        home: tmp.clone(),
        temp_dir: tmp.clone(),
        current_dir: tmp.clone(),
        bundle: Bundle::default(),
    };

    // CleanExit must return Success immediately without touching files or windows.
    let missing = tmp.join("nonexistent-journal.json");
    let mut clean_host = WatchdogHost {
        stdin: b"clean\n".to_vec(),
        stdout: String::new(),
        stderr: String::new(),
    };
    let status = run(
        vec![
            "--recover-parked".into(),
            missing.to_string_lossy().into_owned(),
        ],
        env.clone(),
        &mut clean_host,
    );
    assert_eq!(status, ExitStatus::Success);
    assert!(clean_host.stdout.is_empty() && clean_host.stderr.is_empty());

    // Recover with missing journal -> Success.
    let mut recover_missing = WatchdogHost {
        stdin: Vec::new(),
        stdout: String::new(),
        stderr: String::new(),
    };
    assert_eq!(
        run(
            vec![
                "--recover-parked".into(),
                missing.to_string_lossy().into_owned()
            ],
            env.clone(),
            &mut recover_missing,
        ),
        ExitStatus::Success
    );

    // Recover with empty journal -> Success.
    let empty_path: PathBuf = tmp.join("empty-journal.json");
    std::fs::write(&empty_path, b"").unwrap();
    let mut recover_empty = WatchdogHost {
        stdin: Vec::new(),
        stdout: String::new(),
        stderr: String::new(),
    };
    assert_eq!(
        run(
            vec![
                "--recover-parked".into(),
                empty_path.to_string_lossy().into_owned()
            ],
            env.clone(),
            &mut recover_empty,
        ),
        ExitStatus::Success
    );

    // Recover with corrupt unparseable journal -> Success.
    let corrupt_path = tmp.join("corrupt-journal.json");
    std::fs::write(&corrupt_path, b"{{{not valid json").unwrap();
    let mut recover_corrupt = WatchdogHost {
        stdin: Vec::new(),
        stdout: String::new(),
        stderr: String::new(),
    };
    assert_eq!(
        run(
            vec![
                "--recover-parked".into(),
                corrupt_path.to_string_lossy().into_owned(),
            ],
            env.clone(),
            &mut recover_corrupt,
        ),
        ExitStatus::Success
    );

    // Recover with zero-extent/non-positive frame on own PID -> skipped cleanly without AX calls.
    let degenerate_path = tmp.join("degenerate-journal.json");
    let degenerate_journal = JournalFile {
        pid: 1,
        launched: JournalDate::from_since_1970(1_700_000_000.0),
        boot_session_uuid: None,
        active_workspaces: std::collections::BTreeMap::new(),
        windows: vec![Entry {
            id: 42,
            pid: i32::try_from(std::process::id()).unwrap_or(1),
            bundle_id: Some("com.example.degenerate".into()),
            first_seen: JournalDate::from_since_1970(1_700_000_000.0),
            frame: Rect::new(100.0, 100.0, 0.0, 400.0),
            workspace: None,
        }],
    };
    std::fs::write(
        &degenerate_path,
        encode_journal(&degenerate_journal).unwrap(),
    )
    .unwrap();
    let mut recover_degenerate = WatchdogHost {
        stdin: Vec::new(),
        stdout: String::new(),
        stderr: String::new(),
    };
    assert_eq!(
        run(
            vec![
                "--recover-parked".into(),
                degenerate_path.to_string_lossy().into_owned(),
            ],
            env.clone(),
            &mut recover_degenerate,
        ),
        ExitStatus::Success
    );

    // Recover with stale bootSessionUUID or non-existent PID -> Success (no live windows touched).
    let stale_path = tmp.join("stale-journal.json");
    let stale_journal = JournalFile {
        pid: 1,
        launched: JournalDate::from_since_1970(1_700_000_000.0),
        boot_session_uuid: Some("definitely-not-this-boot-uuid".into()),
        active_workspaces: std::collections::BTreeMap::new(),
        windows: vec![Entry {
            id: 42,
            pid: 999_999,
            bundle_id: Some("com.example.dead".into()),
            first_seen: JournalDate::from_since_1970(1_700_000_000.0),
            frame: Rect::new(100.0, 100.0, 500.0, 400.0),
            workspace: None,
        }],
    };
    std::fs::write(&stale_path, encode_journal(&stale_journal).unwrap()).unwrap();
    let mut recover_stale = WatchdogHost {
        stdin: Vec::new(),
        stdout: String::new(),
        stderr: String::new(),
    };
    assert_eq!(
        run(
            vec![
                "--recover-parked".into(),
                stale_path.to_string_lossy().into_owned()
            ],
            env,
            &mut recover_stale,
        ),
        ExitStatus::Success
    );

    drop(std::fs::remove_dir_all(&tmp));
}

#[test]
fn power_event_mapping_covers_all_eight_variants_and_canary_errors() {
    let mapped: Vec<CorePowerEvent> = MacPowerEvent::ALL
        .into_iter()
        .map(map_power_event)
        .collect();
    assert_eq!(mapped.as_slice(), &CorePowerEvent::ALL);

    assert!(canary_error_ok(SysAxError::NoValue));
    assert!(canary_error_ok(SysAxError::AttributeUnsupported));
    assert!(canary_error_ok(SysAxError::NotImplemented));
    assert!(!canary_error_ok(SysAxError::CannotComplete));
    assert!(!canary_error_ok(SysAxError::ApiDisabled));
    assert!(!canary_error_ok(SysAxError::Failure));
}

#[derive(Clone)]
struct FakeEnhancedUi {
    now_nanos: Arc<AtomicU64>,
    assistive: Arc<AtomicBool>,
    outcomes: Arc<Mutex<BTreeMap<Pid, EnhancedUiDisableOutcome>>>,
    disable_calls: Arc<Mutex<Vec<Pid>>>,
    restore_calls: Arc<Mutex<Vec<Pid>>>,
}

impl FakeEnhancedUi {
    fn new(start_nanos: u64) -> Self {
        Self {
            now_nanos: Arc::new(AtomicU64::new(start_nanos)),
            assistive: Arc::new(AtomicBool::new(false)),
            outcomes: Arc::new(Mutex::new(BTreeMap::new())),
            disable_calls: Arc::new(Mutex::new(Vec::new())),
            restore_calls: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn advance(&self, by: Duration) {
        let ns = u64::try_from(by.as_nanos()).unwrap_or(u64::MAX);
        self.now_nanos.fetch_add(ns, Ordering::SeqCst);
    }

    fn set_outcome(&self, pid: Pid, outcome: EnhancedUiDisableOutcome) {
        lock(&self.outcomes).insert(pid, outcome);
    }
}

impl EnhancedUiBackend for FakeEnhancedUi {
    fn now_nanos(&self) -> u64 {
        self.now_nanos.load(Ordering::SeqCst)
    }

    fn assistive_active(&self) -> bool {
        self.assistive.load(Ordering::SeqCst)
    }

    fn disable_if_enabled(&self, pid: Pid) -> EnhancedUiDisableOutcome {
        lock(&self.disable_calls).push(pid);
        lock(&self.outcomes)
            .get(&pid)
            .copied()
            .unwrap_or(EnhancedUiDisableOutcome::AlreadyOff)
    }

    fn restore(&self, pid: Pid) {
        lock(&self.restore_calls).push(pid);
    }
}

#[test]
fn enhanced_ui_controller_hoists_bursts_defers_restore_and_restores_on_shutdown() {
    let p_enabled = Pid::new(101).unwrap();
    let p_off = Pid::new(102).unwrap();
    let p_unsup = Pid::new(103).unwrap();
    let p_forgotten = Pid::new(104).unwrap();

    let fake = FakeEnhancedUi::new(1_000_000_000);
    fake.set_outcome(p_enabled, EnhancedUiDisableOutcome::Disabled);
    fake.set_outcome(p_off, EnhancedUiDisableOutcome::AlreadyOff);
    fake.set_outcome(p_unsup, EnhancedUiDisableOutcome::Unsupported);
    fake.set_outcome(p_forgotten, EnhancedUiDisableOutcome::Disabled);

    let ctrl = EnhancedUiController::new_manual(fake.clone());

    fake.assistive.store(true, Ordering::SeqCst);
    ctrl.begin_burst(p_enabled);
    assert!(fake.disable_calls.lock().unwrap().is_empty());
    assert_eq!(ctrl.status(p_enabled), EnhancedUiPidStatus::Idle);
    fake.assistive.store(false, Ordering::SeqCst);

    ctrl.begin_burst(p_enabled);
    assert_eq!(fake.disable_calls.lock().unwrap().as_slice(), &[p_enabled]);
    fake.advance(Duration::from_millis(100));
    ctrl.begin_burst(p_enabled);
    assert_eq!(fake.disable_calls.lock().unwrap().len(), 1);
    fake.advance(Duration::from_millis(50));
    ctrl.after_batch(p_enabled);

    fake.advance(ENHANCED_UI_RESTORE_DELAY - Duration::from_millis(1));
    assert!(ctrl.restore_due_now().is_empty());
    assert!(fake.restore_calls.lock().unwrap().is_empty());

    fake.advance(Duration::from_millis(1));
    assert_eq!(ctrl.restore_due_now(), vec![p_enabled]);
    assert_eq!(fake.restore_calls.lock().unwrap().as_slice(), &[p_enabled]);
    assert_eq!(ctrl.status(p_enabled), EnhancedUiPidStatus::Idle);

    ctrl.begin_burst(p_off);
    let off_calls_1 = fake.disable_calls.lock().unwrap().len();
    fake.advance(ENHANCED_UI_CONFIRMED_OFF_TTL - Duration::from_millis(1));
    ctrl.begin_burst(p_off);
    assert_eq!(fake.disable_calls.lock().unwrap().len(), off_calls_1);
    fake.advance(Duration::from_millis(1));
    ctrl.begin_burst(p_off);
    assert_eq!(fake.disable_calls.lock().unwrap().len(), off_calls_1 + 1);

    ctrl.begin_burst(p_unsup);
    let unsup_calls_1 = fake.disable_calls.lock().unwrap().len();
    fake.advance(Duration::from_secs(10));
    ctrl.begin_burst(p_unsup);
    assert_eq!(fake.disable_calls.lock().unwrap().len(), unsup_calls_1);
    ctrl.forget_pid(p_unsup);
    ctrl.begin_burst(p_unsup);
    assert_eq!(fake.disable_calls.lock().unwrap().len(), unsup_calls_1 + 1);

    ctrl.begin_burst(p_forgotten);
    ctrl.forget_pid(p_forgotten);
    fake.advance(ENHANCED_UI_RESTORE_DELAY);
    assert!(ctrl.restore_due_now().is_empty());

    let bg_fake = FakeEnhancedUi::new(10_000_000_000);
    bg_fake.set_outcome(p_enabled, EnhancedUiDisableOutcome::Disabled);
    let bg_ctrl = EnhancedUiController::start(bg_fake.clone());
    bg_ctrl.begin_burst(p_enabled);
    assert!(matches!(
        bg_ctrl.status(p_enabled),
        EnhancedUiPidStatus::Suppressed { .. }
    ));
    assert!(bg_ctrl.shutdown(Duration::from_secs(1)));
    assert_eq!(
        bg_fake.restore_calls.lock().unwrap().as_slice(),
        &[p_enabled]
    );
}

#[test]
fn responsiveness_backoff_unanswered_handle_retention_and_shrink_undershoot() {
    assert!(should_evict_handle(
        SysAxError::InvalidUiElement,
        Duration::from_millis(5)
    ));
    assert!(!should_evict_handle(
        SysAxError::CannotComplete,
        UNANSWERED_AFTER
    ));
    assert!(!should_evict_handle(
        SysAxError::InvalidUiElement,
        UNANSWERED_AFTER
    ));
    assert!(!should_evict_handle(
        SysAxError::CannotComplete,
        Duration::from_millis(20)
    ));

    let hung = Pid::new(201).unwrap();
    let healthy = Pid::new(202).unwrap();
    let mut resp = Responsiveness::new();
    let t0 = Time::from_duration(Duration::from_secs(10));

    assert!(!record_ax_outcome(
        &mut resp,
        healthy,
        t0,
        Duration::from_millis(4),
        None
    ));
    assert!(record_ax_outcome(
        &mut resp,
        hung,
        t0,
        HANG_THRESHOLD,
        Some(SysAxError::CannotComplete)
    ));
    assert!(resp.should_skip(hung, t0));
    assert!(!resp.should_skip(healthy, t0));
    assert!(resp.should_skip(
        hung,
        t0.saturating_add(HANG_BACKOFF - Duration::from_millis(1))
    ));
    assert!(!resp.should_skip(hung, t0.saturating_add(HANG_BACKOFF)));

    let _ = record_ax_outcome(
        &mut resp,
        hung,
        t0,
        HANG_THRESHOLD,
        Some(SysAxError::CannotComplete),
    );
    assert!(resp.should_skip(hung, t0));
    resp.forget_pid(hung);
    assert!(!resp.should_skip(hung, t0));

    let prev = Rect::new(0.0, 0.0, 800.0, 600.0);
    let target = Rect::new(0.0, 0.0, 800.0, 500.0);
    let plan = plan_frame_write(Some(prev), target, true);
    assert_eq!(
        plan,
        vec![
            WriteOp::Size(Size::new(800.0, 500.0 - SHRINK_UNDERSHOOT)),
            WriteOp::Size(Size::new(800.0, 500.0)),
        ]
    );
}

#[derive(Clone)]
struct BlockingEnhancedUi {
    now_nanos: Arc<AtomicU64>,
    entered: Arc<(Mutex<bool>, Condvar)>,
    release: Arc<(Mutex<bool>, Condvar)>,
    disable_calls: Arc<AtomicUsize>,
    restore_calls: Arc<Mutex<Vec<Pid>>>,
}

impl BlockingEnhancedUi {
    fn new() -> Self {
        Self {
            now_nanos: Arc::new(AtomicU64::new(1_000_000_000)),
            entered: Arc::new((Mutex::new(false), Condvar::new())),
            release: Arc::new((Mutex::new(false), Condvar::new())),
            disable_calls: Arc::new(AtomicUsize::new(0)),
            restore_calls: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn wait_entered(&self) {
        let (m, cv) = &*self.entered;
        let mut g = lock(m);
        while !*g {
            g = cv
                .wait(g)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }

    fn release_call(&self) {
        let (m, cv) = &*self.release;
        *lock(m) = true;
        cv.notify_all();
    }
}

impl EnhancedUiBackend for BlockingEnhancedUi {
    fn now_nanos(&self) -> u64 {
        self.now_nanos.load(Ordering::SeqCst)
    }

    fn assistive_active(&self) -> bool {
        false
    }

    fn disable_if_enabled(&self, _pid: Pid) -> EnhancedUiDisableOutcome {
        self.disable_calls.fetch_add(1, Ordering::SeqCst);
        {
            let (m, cv) = &*self.entered;
            *lock(m) = true;
            cv.notify_all();
        }
        {
            let (m, cv) = &*self.release;
            let mut g = lock(m);
            while !*g {
                g = cv
                    .wait(g)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
        }
        EnhancedUiDisableOutcome::Disabled
    }

    fn restore(&self, pid: Pid) {
        lock(&self.restore_calls).push(pid);
    }
}

#[test]
fn enhanced_ui_controller_deduplicates_concurrent_check_handles_forget_and_spawn_failure() {
    let pid = Pid::new(301).unwrap();
    let backend = BlockingEnhancedUi::new();
    let ctrl = Arc::new(EnhancedUiController::new_manual(backend.clone()));

    let c1 = Arc::clone(&ctrl);
    let t1 = std::thread::spawn(move || c1.begin_burst(pid));
    backend.wait_entered();

    ctrl.begin_burst(pid);
    assert_eq!(backend.disable_calls.load(Ordering::SeqCst), 1);

    ctrl.forget_pid(pid);
    backend.release_call();
    t1.join().unwrap();

    assert_eq!(ctrl.status(pid), EnhancedUiPidStatus::Idle);
    assert_eq!(lock(&backend.restore_calls).as_slice(), &[pid]);

    let fake = FakeEnhancedUi::new(5_000_000_000);
    fake.set_outcome(pid, EnhancedUiDisableOutcome::Disabled);
    let failed = EnhancedUiController::start_with_spawner(fake.clone(), |_| {
        Err(io::Error::other("simulated spawn failure"))
    });
    assert_eq!(failed.mode(), ControllerMode::Shutdown);
    failed.begin_burst(pid);
    assert!(lock(&fake.disable_calls).is_empty());
    assert_eq!(failed.status(pid), EnhancedUiPidStatus::Idle);
}

#[test]
fn lookup_cannot_complete_short_circuits_fallbacks_and_engages_backoff() {
    let hung = Pid::new(401).unwrap();
    let mut resp = Responsiveness::new();
    let t0 = Time::from_duration(Duration::from_secs(20));

    let mut fallback_calls = 0usize;
    let res: Result<Option<u32>, _> = resolve_window_lookup(
        || (Err(SysAxError::CannotComplete), HANG_THRESHOLD),
        |_| {
            fallback_calls += 1;
            (Ok(Some(42)), Duration::from_millis(1))
        },
        |&n| n == 42,
    );
    assert_eq!(fallback_calls, 0);
    assert_eq!(
        apply_lookup_result(res, &mut resp, hung, t0),
        Err(SysAxError::CannotComplete)
    );
    assert!(resp.should_skip(hung, t0));
    assert!(resp.should_skip(
        hung,
        t0.saturating_add(HANG_BACKOFF - Duration::from_millis(1))
    ));
    assert!(!resp.should_skip(hung, t0.saturating_add(HANG_BACKOFF)));

    let hung2 = Pid::new(402).unwrap();
    let mut seen_attrs = Vec::new();
    let res2: Result<Option<u32>, _> = resolve_window_lookup(
        || (Ok(Some(Vec::new())), Duration::from_millis(2)),
        |attr| {
            seen_attrs.push(attr);
            (Err(SysAxError::CannotComplete), HANG_THRESHOLD)
        },
        |&n| n == 42,
    );
    assert_eq!(seen_attrs, vec![Attribute::MainWindow]);
    assert_eq!(
        apply_lookup_result(res2, &mut resp, hung2, t0),
        Err(SysAxError::CannotComplete)
    );
    assert!(resp.should_skip(hung2, t0));
}

#[test]
fn focus_private_spi_does_not_hold_circuit_breaker_mutex() {
    use gary_wm_macos::spi::{FOCUS_CIRCUIT_BREAKER_THRESHOLD, FocusCircuitBreaker, FocusSpiError};

    let breaker = Mutex::new(FocusCircuitBreaker::new());

    // 1. Mutex must be unlocked while the SPI closure runs.
    let (ok, tripped) = run_private_focus_unlocked(&breaker, |_probe| {
        assert!(
            breaker.try_lock().is_ok(),
            "FocusCircuitBreaker mutex must not be held during private SPI call"
        );
        Ok(())
    });
    assert_eq!((ok, tripped), (true, false));
    assert_eq!(lock(&breaker).consecutive_failures(), 0);

    // 2. Non-SPI errors (ProcessLookupFailed, UnsupportedOs) do not increment failure count.
    assert_eq!(
        run_private_focus_unlocked(&breaker, |_| Err(FocusSpiError::ProcessLookupFailed(-600))),
        (false, false)
    );
    assert_eq!(
        run_private_focus_unlocked(&breaker, |_| Err(FocusSpiError::UnsupportedOs)),
        (false, false)
    );
    assert_eq!(lock(&breaker).consecutive_failures(), 0);

    // 3. SPI failures increment streak, Ok resets streak, 3 consecutive failures trip open once.
    assert_eq!(
        run_private_focus_unlocked(&breaker, |_| Err(FocusSpiError::SetFrontFailed(1))),
        (false, false)
    );
    assert_eq!(lock(&breaker).consecutive_failures(), 1);
    assert_eq!(
        run_private_focus_unlocked(&breaker, |_| Ok(())),
        (true, false)
    );
    assert_eq!(lock(&breaker).consecutive_failures(), 0);

    for step in 1..FOCUS_CIRCUIT_BREAKER_THRESHOLD {
        assert_eq!(
            run_private_focus_unlocked(&breaker, |_| Err(FocusSpiError::PostEventFailed(2))),
            (false, false)
        );
        assert_eq!(lock(&breaker).consecutive_failures(), step);
    }
    assert_eq!(
        run_private_focus_unlocked(&breaker, |_| Err(FocusSpiError::SymbolUnavailable("sym"))),
        (false, true)
    );
    assert!(lock(&breaker).is_open());

    // 4. Once open, subsequent calls short-circuit without invoking SPI closure.
    let mut called = false;
    assert_eq!(
        run_private_focus_unlocked(&breaker, |_| {
            called = true;
            Ok(())
        }),
        (false, false)
    );
    assert!(!called);
}

#[test]
fn observe_ax_queries_short_circuit_during_hang_backoff_and_record_timeouts() {
    use gary_wm_core::ports::AxAnswer;
    use gary_wm_types::WindowId;

    let own = Pid::new(10).unwrap();
    let hung = Pid::new(501).unwrap();
    let resp = Arc::new(Mutex::new(Responsiveness::new()));
    let t0 = Time::from_duration(Duration::from_secs(30));

    // Timeout during window_answer_with trips hang backoff for `hung`.
    let mut calls = 0usize;
    let ans = window_answer_with(hung, &resp, t0, || {
        calls += 1;
        (Err(SysAxError::CannotComplete), HANG_THRESHOLD)
    });
    assert_eq!(ans, AxAnswer::Unknown);
    assert_eq!(calls, 1);

    // Immediate follow-up short-circuits without invoking AX.
    let ans2 = window_answer_with(hung, &resp, t0, || {
        calls += 1;
        (
            Ok(Some(WindowId::new(9).unwrap())),
            Duration::from_millis(1),
        )
    });
    assert_eq!(ans2, AxAnswer::Unknown);
    assert_eq!(calls, 1);

    // ax_query_if_responsive skips own_pid and hung PID during backoff.
    let mut body_ran = false;
    assert!(!ax_query_if_responsive(own, own, &resp, t0, false, || {
        body_ran = true;
        true
    }));
    assert!(!ax_query_if_responsive(hung, own, &resp, t0, false, || {
        body_ran = true;
        true
    }));
    assert!(!body_ran);

    // Once backoff expires, queries execute again and map NoValue/Some properly.
    let after = t0.saturating_add(HANG_BACKOFF);
    assert!(ax_query_if_responsive(
        hung,
        own,
        &resp,
        after,
        false,
        || {
            body_ran = true;
            true
        }
    ));
    assert!(body_ran);
    let wid = WindowId::new(42).unwrap();
    assert_eq!(
        window_answer_with(hung, &resp, after, || (
            Ok(Some(wid)),
            Duration::from_millis(2)
        )),
        AxAnswer::Known(Some(wid))
    );
    assert_eq!(
        window_answer_with(hung, &resp, after, || (
            Err(SysAxError::NoValue),
            Duration::from_millis(2)
        )),
        AxAnswer::Known(None)
    );
}
