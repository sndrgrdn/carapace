use std::collections::BTreeMap;
use std::io;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use gary_wm_core::effect::Level;
use gary_wm_frames::Time;
use gary_wm_frames::write_plan::{HANG_THRESHOLD, Responsiveness};
use gary_wm_macos::appkit::workspace;
use gary_wm_macos::ax::{Attribute, AxElement, AxError as SysAxError, MessagingTimeout};
use gary_wm_macos::process;
use gary_wm_macos::spi::{EnhancedUiAction, EnhancedUiPidStatus, EnhancedUiState};
use gary_wm_types::Pid;

use super::super::{Seam, bounded, guarded, lock, mono_now};
use super::ax_frames::SharedResponsiveness;

/// Short Accessibility messaging timeout (50 ms) for `AXEnhancedUserInterface` reads/writes
/// so a hung application cannot stall `before_batch` for a full frame timeout.
pub const ENHANCED_UI_TIMEOUT_SECS: f32 = 0.05;

#[must_use]
pub fn enhanced_ui_timeout() -> MessagingTimeout {
    MessagingTimeout::from_secs(ENHANCED_UI_TIMEOUT_SECS).unwrap_or(MessagingTimeout::QUICK)
}

/// Feeds an `AXEnhancedUserInterface` timeout into [`Responsiveness`], ensuring a short-timeout
/// hang immediately trips the 5 s backoff window.
pub fn record_enhanced_ui_timeout(
    responsiveness: &mut Responsiveness,
    pid: Pid,
    now: Time,
    elapsed: Duration,
) {
    responsiveness.record_call(pid, now, elapsed.max(HANG_THRESHOLD), true);
}

/// Operating mode of [`EnhancedUiController`].
///
/// States:
/// - `Active`: background restore thread is running.
/// - `Manual`: manual-clock mode without a background restore thread (for deterministic tests).
/// - `Shutdown`: controller stopped or restore thread failed to spawn; suppression is a no-op.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControllerMode {
    Active,
    Manual,
    Shutdown,
}

/// Result of querying and disabling `AXEnhancedUserInterface` for one application.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnhancedUiDisableOutcome {
    Disabled,
    AlreadyOff,
    Unsupported,
    TimedOut,
    Failed,
}

/// Platform operations backing [`EnhancedUiController`].
pub trait EnhancedUiBackend: Send + Sync + 'static {
    fn now_nanos(&self) -> u64;
    fn assistive_active(&self) -> bool;
    fn disable_if_enabled(&self, pid: Pid) -> EnhancedUiDisableOutcome;
    fn restore(&self, pid: Pid);
}

const ASSISTIVE_CACHE_TTL: Duration = Duration::from_secs(5);

/// macOS Accessibility backend for [`EnhancedUiController`].
pub struct MacEnhancedUiBackend {
    seam: Seam,
    responsiveness: SharedResponsiveness,
    assistive_cache: Mutex<Option<(bool, std::time::Instant)>>,
}

impl MacEnhancedUiBackend {
    pub fn new(seam: Seam, responsiveness: SharedResponsiveness) -> Self {
        Self {
            seam,
            responsiveness,
            assistive_cache: Mutex::new(None),
        }
    }
}

impl EnhancedUiBackend for MacEnhancedUiBackend {
    fn now_nanos(&self) -> u64 {
        gary_wm_macos::time::uptime_nanos()
    }

    fn assistive_active(&self) -> bool {
        let now = mono_now();
        {
            let cache = lock(&self.assistive_cache);
            if let Some((active, at)) = *cache
                && now.saturating_duration_since(at) < ASSISTIVE_CACHE_TTL
            {
                return active;
            }
        }
        let (voice_over, switch_control) = workspace::assistive_technology();
        let active = voice_over || switch_control;
        *lock(&self.assistive_cache) = Some((active, now));
        active
    }

    fn disable_if_enabled(&self, pid: Pid) -> EnhancedUiDisableOutcome {
        let app = AxElement::application(pid);
        let _ok = app.set_messaging_timeout(enhanced_ui_timeout());
        match app.bool(Attribute::EnhancedUserInterface) {
            Ok(Some(true)) => match app.set_bool(Attribute::EnhancedUserInterface, false) {
                Ok(()) => {
                    self.seam.log(
                        Level::Info,
                        format!("frames: pid {pid} Enhanced UI suppressed for frame batch"),
                    );
                    EnhancedUiDisableOutcome::Disabled
                }
                Err(SysAxError::CannotComplete) => EnhancedUiDisableOutcome::TimedOut,
                Err(e) if e.is_unsupported() => EnhancedUiDisableOutcome::Unsupported,
                Err(_) => EnhancedUiDisableOutcome::Failed,
            },
            Ok(Some(false)) | Ok(None) => EnhancedUiDisableOutcome::AlreadyOff,
            Err(SysAxError::CannotComplete) => EnhancedUiDisableOutcome::TimedOut,
            Err(e) if e.is_unsupported() => EnhancedUiDisableOutcome::Unsupported,
            Err(_) => EnhancedUiDisableOutcome::Failed,
        }
    }

    fn restore(&self, pid: Pid) {
        if !process::is_alive(pid) {
            return;
        }
        let app = AxElement::application(pid);
        let _ok = app.set_messaging_timeout(enhanced_ui_timeout());
        let t0 = mono_now();
        if matches!(
            app.set_bool(Attribute::EnhancedUserInterface, true),
            Err(SysAxError::CannotComplete)
        ) {
            let now = Time::from_duration(Duration::from_nanos(self.now_nanos()));
            record_enhanced_ui_timeout(&mut lock(&self.responsiveness), pid, now, t0.elapsed());
        }
    }
}

struct Inner {
    state: EnhancedUiState,
    mode: ControllerMode,
    checking: BTreeMap<Pid, u64>,
    next_gen: u64,
}

struct Shared<B> {
    backend: B,
    responsiveness: Option<SharedResponsiveness>,
    inner: Mutex<Inner>,
    changed: Condvar,
}

/// Burst-hoisted `AXEnhancedUserInterface` controller with a shared deferred restore thread.
pub struct EnhancedUiController<B: EnhancedUiBackend = MacEnhancedUiBackend> {
    shared: Arc<Shared<B>>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl EnhancedUiController<MacEnhancedUiBackend> {
    pub fn start_mac(seam: Seam, responsiveness: SharedResponsiveness) -> Self {
        let backend = MacEnhancedUiBackend::new(seam, Arc::clone(&responsiveness));
        Self::start_with_responsiveness(backend, responsiveness)
    }
}

impl<B: EnhancedUiBackend> EnhancedUiController<B> {
    fn new_shared(
        backend: B,
        mode: ControllerMode,
        responsiveness: Option<SharedResponsiveness>,
    ) -> Arc<Shared<B>> {
        Arc::new(Shared {
            backend,
            responsiveness,
            inner: Mutex::new(Inner {
                state: EnhancedUiState::new(),
                mode,
                checking: BTreeMap::new(),
                next_gen: 1,
            }),
            changed: Condvar::new(),
        })
    }

    pub fn start(backend: B) -> Self {
        Self::start_inner(backend, None, |work| {
            thread::Builder::new()
                .name("gary-wm.enhanced-ui-restore".into())
                .spawn(work)
        })
    }

    pub fn start_with_responsiveness(backend: B, responsiveness: SharedResponsiveness) -> Self {
        Self::start_inner(backend, Some(responsiveness), |work| {
            thread::Builder::new()
                .name("gary-wm.enhanced-ui-restore".into())
                .spawn(work)
        })
    }

    pub fn start_with_spawner(
        backend: B,
        spawn: impl FnOnce(Box<dyn FnOnce() + Send + 'static>) -> io::Result<JoinHandle<()>>,
    ) -> Self {
        Self::start_inner(backend, None, spawn)
    }

    fn start_inner(
        backend: B,
        responsiveness: Option<SharedResponsiveness>,
        spawn: impl FnOnce(Box<dyn FnOnce() + Send + 'static>) -> io::Result<JoinHandle<()>>,
    ) -> Self {
        let shared = Self::new_shared(backend, ControllerMode::Active, responsiveness);
        let bg = Arc::clone(&shared);
        let handle = match spawn(Box::new(move || restore_loop(&bg))) {
            Ok(handle) => Some(handle),
            Err(_) => {
                lock(&shared.inner).mode = ControllerMode::Shutdown;
                None
            }
        };
        Self {
            shared,
            thread: Mutex::new(handle),
        }
    }

    /// Creates a controller without spawning a background thread, for deterministic manual-clock tests.
    pub fn new_manual(backend: B) -> Self {
        Self {
            shared: Self::new_shared(backend, ControllerMode::Manual, None),
            thread: Mutex::new(None),
        }
    }

    /// Creates a manual-clock controller wired to a shared [`Responsiveness`] tracker.
    pub fn new_manual_with_responsiveness(
        backend: B,
        responsiveness: SharedResponsiveness,
    ) -> Self {
        Self {
            shared: Self::new_shared(backend, ControllerMode::Manual, Some(responsiveness)),
            thread: Mutex::new(None),
        }
    }

    pub fn mode(&self) -> ControllerMode {
        lock(&self.shared.inner).mode
    }

    pub fn begin_burst(&self, pid: Pid) {
        let now = self.shared.backend.now_nanos();
        {
            let st = lock(&self.shared.inner);
            if st.mode == ControllerMode::Shutdown || st.checking.contains_key(&pid) {
                return;
            }
            match st.state.status(pid) {
                EnhancedUiPidStatus::Unsupported => return,
                EnhancedUiPidStatus::ConfirmedOff { until } if now < until => return,
                EnhancedUiPidStatus::Idle
                | EnhancedUiPidStatus::ConfirmedOff { .. }
                | EnhancedUiPidStatus::Suppressed { .. } => {}
            }
        }
        let assistive = self.shared.backend.assistive_active();
        let check_gen = {
            let mut st = lock(&self.shared.inner);
            if st.mode == ControllerMode::Shutdown || st.checking.contains_key(&pid) {
                return;
            }
            let action = st.state.begin_burst(pid, now, assistive);
            match action {
                EnhancedUiAction::Skip => return,
                EnhancedUiAction::ExtendHold => {
                    self.shared.changed.notify_all();
                    return;
                }
                EnhancedUiAction::CheckAndDisable => {
                    let generation = st.next_gen;
                    st.next_gen = st.next_gen.wrapping_add(1);
                    st.checking.insert(pid, generation);
                    generation
                }
            }
        };
        let outcome = self.shared.backend.disable_if_enabled(pid);
        let after = self.shared.backend.now_nanos();
        let (restore_immediately, record_timeout) = {
            let mut st = lock(&self.shared.inner);
            let still_valid = if st.checking.get(&pid) == Some(&check_gen) {
                st.checking.remove(&pid);
                true
            } else {
                false
            };
            let active = still_valid && st.mode != ControllerMode::Shutdown;
            let restore = match outcome {
                EnhancedUiDisableOutcome::Disabled if !active => true,
                EnhancedUiDisableOutcome::Disabled => {
                    st.state.note_disabled(pid, after);
                    self.shared.changed.notify_all();
                    false
                }
                EnhancedUiDisableOutcome::AlreadyOff if active => {
                    st.state.note_already_off(pid, after);
                    false
                }
                EnhancedUiDisableOutcome::Unsupported if active => {
                    st.state.note_unsupported(pid);
                    false
                }
                EnhancedUiDisableOutcome::AlreadyOff
                | EnhancedUiDisableOutcome::Unsupported
                | EnhancedUiDisableOutcome::TimedOut
                | EnhancedUiDisableOutcome::Failed => false,
            };
            (
                restore,
                outcome == EnhancedUiDisableOutcome::TimedOut && active,
            )
        };
        if record_timeout && let Some(resp) = &self.shared.responsiveness {
            let elapsed = Duration::from_nanos(after.saturating_sub(now));
            record_enhanced_ui_timeout(
                &mut lock(resp),
                pid,
                Time::from_duration(Duration::from_nanos(after)),
                elapsed,
            );
        }
        if restore_immediately {
            let _ = guarded(|| self.shared.backend.restore(pid));
        }
    }

    pub fn after_batch(&self, pid: Pid) {
        let now = self.shared.backend.now_nanos();
        let mut st = lock(&self.shared.inner);
        if st.mode != ControllerMode::Shutdown
            && matches!(st.state.status(pid), EnhancedUiPidStatus::Suppressed { .. })
        {
            st.state.note_disabled(pid, now);
            self.shared.changed.notify_all();
        }
    }

    pub fn forget_pid(&self, pid: Pid) {
        let mut st = lock(&self.shared.inner);
        st.state.forget_pid(pid);
        st.checking.remove(&pid);
        self.shared.changed.notify_all();
    }

    pub fn status(&self, pid: Pid) -> EnhancedUiPidStatus {
        lock(&self.shared.inner).state.status(pid)
    }

    pub fn restore_due_now(&self) -> Vec<Pid> {
        let now = self.shared.backend.now_nanos();
        let due = lock(&self.shared.inner).state.due_restores(now);
        restore_pids(&self.shared.backend, &due);
        due
    }

    pub fn shutdown(&self, within: Duration) -> bool {
        {
            let mut st = lock(&self.shared.inner);
            st.mode = ControllerMode::Shutdown;
            st.checking.clear();
            self.shared.changed.notify_all();
        }
        if let Some(handle) = lock(&self.thread).take() {
            return bounded("gary-wm.enhanced-ui-stop", within, move || {
                drop(handle.join());
            });
        }
        let remaining = lock(&self.shared.inner).state.due_restores(u64::MAX);
        restore_pids(&self.shared.backend, &remaining);
        true
    }
}

impl<B: EnhancedUiBackend> Drop for EnhancedUiController<B> {
    fn drop(&mut self) {
        let _ = self.shutdown(Duration::from_millis(500));
    }
}

fn restore_pids<B: EnhancedUiBackend>(backend: &B, pids: &[Pid]) {
    for &pid in pids {
        let _ = guarded(|| backend.restore(pid));
    }
}

fn restore_loop<B: EnhancedUiBackend>(shared: &Shared<B>) {
    loop {
        let due = {
            let mut st = lock(&shared.inner);
            loop {
                let now = shared.backend.now_nanos();
                let due = st.state.due_restores(now);
                if !due.is_empty() {
                    break due;
                }
                if st.mode == ControllerMode::Shutdown {
                    let remaining = st.state.due_restores(u64::MAX);
                    drop(st);
                    restore_pids(&shared.backend, &remaining);
                    return;
                }
                st = match st.state.next_restore_nanos() {
                    Some(next) => {
                        let wait = Duration::from_nanos(next.saturating_sub(now));
                        shared
                            .changed
                            .wait_timeout(st, wait)
                            .unwrap_or_else(PoisonError::into_inner)
                            .0
                    }
                    None => shared
                        .changed
                        .wait(st)
                        .unwrap_or_else(PoisonError::into_inner),
                };
            }
        };
        restore_pids(&shared.backend, &due);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    #[derive(Clone)]
    struct CountingBackend {
        now: Arc<AtomicU64>,
        assistive_calls: Arc<AtomicUsize>,
        outcome: EnhancedUiDisableOutcome,
    }
    impl EnhancedUiBackend for CountingBackend {
        fn now_nanos(&self) -> u64 {
            self.now.load(Ordering::SeqCst)
        }
        fn assistive_active(&self) -> bool {
            self.assistive_calls.fetch_add(1, Ordering::SeqCst);
            false
        }
        fn disable_if_enabled(&self, _pid: Pid) -> EnhancedUiDisableOutcome {
            self.outcome
        }
        fn restore(&self, _pid: Pid) {}
    }

    #[test]
    fn begin_burst_skips_assistive_query_for_unsupported_and_confirmed_off() {
        let pid = Pid::new(42).unwrap();
        for outcome in [
            EnhancedUiDisableOutcome::Unsupported,
            EnhancedUiDisableOutcome::AlreadyOff,
        ] {
            let calls = Arc::new(AtomicUsize::new(0));
            let backend = CountingBackend {
                now: Arc::new(AtomicU64::new(1_000_000_000)),
                assistive_calls: Arc::clone(&calls),
                outcome,
            };
            let ctrl = EnhancedUiController::new_manual(backend);
            ctrl.begin_burst(pid);
            assert_eq!(calls.load(Ordering::SeqCst), 1);
            ctrl.begin_burst(pid);
            ctrl.begin_burst(pid);
            assert_eq!(
                calls.load(Ordering::SeqCst),
                1,
                "cached status must skip assistive_active()"
            );
        }
    }
}
