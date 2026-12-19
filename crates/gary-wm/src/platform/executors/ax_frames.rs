use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gary_wm_core::effect::Level;
use gary_wm_core::event::{Completion, Event};
use gary_wm_core::frames::{RaisePlan, Turn, raise_at_turn};
use gary_wm_core::ports::{AxAnswer, AxError, AxOp, AxReply, AxRequest, AxSnapshot};
use gary_wm_frames::driver::{WindowIo, WriteOutcome};
use gary_wm_frames::write_plan::{
    AxFailureKind, Responsiveness, ShrinkUndershoot, WriteOp, classify_ax_failure,
    plan_frame_write_with_options,
};
use gary_wm_frames::{FrameJob, FrameWrites, LatestPasses, Permit, Time};
use gary_wm_macos::ax::{
    Action, Attribute, AxElement, AxError as SysAxError, MessagingTimeout, window_number,
};
use gary_wm_macos::process;
use gary_wm_macos::spi::Connection;
use gary_wm_types::{Pid, Rect, WindowId};

use super::super::{Seam, lock, mono_now};
use super::enhanced_ui::EnhancedUiController;
pub use super::focus::{
    FOCUS_CONFIRM_INTERVAL, FOCUS_CONFIRM_POLLS, FocusConfirm, FocusOps, FocusOutcome,
    confirm_frontmost, run_focus_job, run_focus_pipeline,
};

pub type SharedWrites = Arc<Mutex<FrameWrites>>;
pub type SharedResponsiveness = Arc<Mutex<Responsiveness>>;

pub(crate) fn current_frame_time() -> Time {
    Time::from_duration(Duration::from_nanos(gary_wm_macos::time::uptime_nanos()))
}

/// Decides whether a cached `AXUIElement` handle should be evicted and re-looked up after an error.
///
/// Slow/unanswered failures (`elapsed >= UNANSWERED_AFTER`) retain the cached handle to avoid
/// expensive full window-tree re-enumeration on slow apps; fast `InvalidUiElement` failures evict.
#[must_use]
pub fn should_evict_handle(err: SysAxError, elapsed: Duration) -> bool {
    match classify_ax_failure(elapsed) {
        AxFailureKind::Unanswered {
            retain_handle: true,
        } => false,
        AxFailureKind::Unanswered {
            retain_handle: false,
        }
        | AxFailureKind::FastFail => err.is_invalid_element(),
    }
}

/// Records an Accessibility call outcome in [`Responsiveness`] and returns whether `pid` is now
/// in hang backoff.
pub fn record_ax_outcome(
    responsiveness: &mut Responsiveness,
    pid: Pid,
    now: Time,
    elapsed: Duration,
    err: Option<SysAxError>,
) -> bool {
    let timed_out = matches!(err, Some(SysAxError::CannotComplete));
    responsiveness.record_call(pid, now, elapsed, timed_out);
    responsiveness.should_skip(pid, now)
}

/// Resolves a window element across `AXWindows`, optional lazy `AXManualAccessibility` retry,
/// `AXMainWindow`, and `AXFocusedWindow`, short-circuiting immediately on
/// `SysAxError::CannotComplete` with the call's elapsed duration.
pub fn resolve_window_lookup_with_manual_ax<E>(
    mut list_windows: impl FnMut() -> (Result<Option<Vec<E>>, SysAxError>, Duration),
    mut try_enable_manual_ax: impl FnMut() -> bool,
    mut read_fallback: impl FnMut(Attribute) -> (Result<Option<E>, SysAxError>, Duration),
    matches_window: impl Fn(&E) -> bool,
) -> Result<Option<E>, (SysAxError, Duration)> {
    match list_windows() {
        (Ok(Some(list)), _) if !list.is_empty() => {
            if let Some(found) = list.into_iter().find(|c| matches_window(c)) {
                return Ok(Some(found));
            }
        }
        (Ok(Some(_)), _) => {
            if try_enable_manual_ax() {
                match list_windows() {
                    (Ok(Some(list)), _) => {
                        if let Some(found) = list.into_iter().find(|c| matches_window(c)) {
                            return Ok(Some(found));
                        }
                    }
                    (Err(SysAxError::CannotComplete), elapsed) => {
                        return Err((SysAxError::CannotComplete, elapsed));
                    }
                    (Ok(None) | Err(_), _) => {}
                }
            }
        }
        (Ok(None), _) => {}
        (Err(SysAxError::CannotComplete), elapsed) => {
            return Err((SysAxError::CannotComplete, elapsed));
        }
        (Err(_), _) => {}
    }
    for attr in [Attribute::MainWindow, Attribute::FocusedWindow] {
        match read_fallback(attr) {
            (Ok(Some(el)), _) if matches_window(&el) => return Ok(Some(el)),
            (Ok(_), _) => {}
            (Err(SysAxError::CannotComplete), elapsed) => {
                return Err((SysAxError::CannotComplete, elapsed));
            }
            (Err(_), _) => {}
        }
    }
    Ok(None)
}

/// Resolves a window element across `AXWindows`, `AXMainWindow`, and `AXFocusedWindow`,
/// short-circuiting immediately on `SysAxError::CannotComplete` with the call's elapsed duration.
pub fn resolve_window_lookup<E>(
    list_windows: impl FnOnce() -> (Result<Option<Vec<E>>, SysAxError>, Duration),
    read_fallback: impl FnMut(Attribute) -> (Result<Option<E>, SysAxError>, Duration),
    matches_window: impl Fn(&E) -> bool,
) -> Result<Option<E>, (SysAxError, Duration)> {
    let mut once = Some(list_windows);
    resolve_window_lookup_with_manual_ax(
        || {
            once.take()
                .map_or((Ok(None), Duration::ZERO), |call| call())
        },
        || false,
        read_fallback,
        matches_window,
    )
}

/// Applies a window-lookup outcome to [`Responsiveness`], engaging hang backoff on timeout.
pub fn apply_lookup_result<E>(
    result: Result<Option<E>, (SysAxError, Duration)>,
    responsiveness: &mut Responsiveness,
    pid: Pid,
    now: Time,
) -> Result<Option<E>, SysAxError> {
    match result {
        Ok(found) => Ok(found),
        Err((err, elapsed)) => {
            let _ = record_ax_outcome(responsiveness, pid, now, elapsed, Some(err));
            Err(err)
        }
    }
}

fn find_window_timed_with(
    pid: Pid,
    window: WindowId,
    timeout: MessagingTimeout,
    mut try_enable_manual_ax: impl FnMut(&AxElement) -> bool,
) -> Result<Option<AxElement>, (SysAxError, Duration)> {
    let app = AxElement::application(pid);
    let _ok = app.set_messaging_timeout(timeout);
    let want = Some(window.get());
    resolve_window_lookup_with_manual_ax(
        || {
            let t0 = mono_now();
            (app.windows(), t0.elapsed())
        },
        || try_enable_manual_ax(&app),
        |attr| {
            let t0 = mono_now();
            (app.element(attr), t0.elapsed())
        },
        |c| window_number(c) == want,
    )
    .inspect(|opt| {
        if let Some(el) = opt {
            let _ok = el.set_messaging_timeout(timeout);
        }
    })
}

pub fn find_window_timed(
    pid: Pid,
    window: WindowId,
    timeout: MessagingTimeout,
) -> Result<Option<AxElement>, (SysAxError, Duration)> {
    find_window_timed_with(pid, window, timeout, |_| false)
}

pub fn find_window(pid: Pid, window: WindowId, timeout: MessagingTimeout) -> Option<AxElement> {
    find_window_timed(pid, window, timeout).ok().flatten()
}

/// Executes an application-level AX window query while honoring and updating [`Responsiveness`].
pub fn window_answer_with(
    pid: Pid,
    responsiveness: &SharedResponsiveness,
    now: Time,
    query: impl FnOnce() -> (Result<Option<WindowId>, SysAxError>, Duration),
) -> AxAnswer<Option<WindowId>> {
    if lock(responsiveness).should_skip(pid, now) {
        return AxAnswer::Unknown;
    }
    let (res, elapsed) = query();
    let err = res.as_ref().err().copied();
    let _ = record_ax_outcome(&mut lock(responsiveness), pid, now, elapsed, err);
    match res {
        Ok(Some(wid)) => AxAnswer::Known(Some(wid)),
        Err(SysAxError::NoValue) => AxAnswer::Known(None),
        Ok(None) | Err(_) => AxAnswer::Unknown,
    }
}

pub fn window_answer(
    pid: Pid,
    attr: Attribute,
    responsiveness: &SharedResponsiveness,
) -> AxAnswer<Option<WindowId>> {
    window_answer_with(pid, responsiveness, current_frame_time(), || {
        let app = AxElement::application(pid);
        let _ok = app.set_messaging_timeout(MessagingTimeout::QUICK);
        let t0 = mono_now();
        let res = app.attribute(attr).map(|v| {
            v.as_element()
                .and_then(window_number)
                .and_then(WindowId::new)
        });
        (res, t0.elapsed())
    })
}

pub(super) fn ax_err(pid: Pid, err: Option<SysAxError>) -> AxError {
    if !process::is_alive(pid) {
        return AxError::AppGone;
    }
    match err {
        None => AxError::NoElement,
        Some(SysAxError::CannotComplete) => AxError::Timeout,
        Some(SysAxError::InvalidUiElement) => AxError::InvalidElement,
        Some(SysAxError::ApiDisabled) => AxError::NotTrusted,
        Some(other) => AxError::Failed(other.code()),
    }
}

type ElementMap = BTreeMap<(Pid, WindowId), AxElement>;

struct CacheState {
    elements: ElementMap,
    generation: u64,
    manual_ax_enabled: BTreeSet<Pid>,
}

pub struct ElementCache {
    entries: Mutex<CacheState>,
    seam: Seam,
    responsiveness: SharedResponsiveness,
}

impl ElementCache {
    pub fn new(seam: Seam, responsiveness: SharedResponsiveness) -> Self {
        Self {
            entries: Mutex::new(CacheState {
                elements: BTreeMap::new(),
                generation: 0,
                manual_ax_enabled: BTreeSet::new(),
            }),
            seam,
            responsiveness,
        }
    }

    pub fn try_enable_manual_ax_with(
        &self,
        pid: Pid,
        has_live_layer0: impl FnOnce() -> bool,
        enable_ax: impl FnOnce(),
    ) -> bool {
        if lock(&self.entries).manual_ax_enabled.contains(&pid) {
            return false;
        }
        if !has_live_layer0() {
            return false;
        }
        if !lock(&self.entries).manual_ax_enabled.insert(pid) {
            return false;
        }
        enable_ax();
        true
    }

    #[must_use]
    pub fn has_manual_ax_enabled(&self, pid: Pid) -> bool {
        lock(&self.entries).manual_ax_enabled.contains(&pid)
    }

    fn look_up_with_timeout(
        &self,
        pid: Pid,
        w: WindowId,
        app_timeout: MessagingTimeout,
    ) -> Result<Option<AxElement>, SysAxError> {
        let started = lock(&self.entries).generation;
        let lookup = find_window_timed_with(pid, w, app_timeout, |app| {
            self.try_enable_manual_ax_with(
                pid,
                || {
                    Connection::query().window_pid(w) == Some(pid)
                        && Connection::query()
                            .window_level(w)
                            .is_some_and(|level| level == 0)
                },
                || {
                    let _ok = app.set_manual_accessibility(true);
                },
            )
        });
        let el = apply_lookup_result(
            lookup,
            &mut lock(&self.responsiveness),
            pid,
            current_frame_time(),
        )?;
        if let Some(f) = &el
            && app_timeout != MessagingTimeout::FRAME
        {
            let _ok = f.set_messaging_timeout(MessagingTimeout::FRAME);
        }
        let mut s = lock(&self.entries);
        match &el {
            Some(f) if s.generation == started => {
                s.elements.insert((pid, w), f.clone());
            }
            _ => {
                s.elements.remove(&(pid, w));
            }
        }
        Ok(el)
    }

    pub fn with_element<T>(
        &self,
        pid: Pid,
        w: WindowId,
        body: impl FnMut(&AxElement) -> (T, Option<(SysAxError, Duration)>),
    ) -> Result<Option<T>, SysAxError> {
        self.with_element_timeout(pid, w, MessagingTimeout::FRAME, body)
    }

    pub fn with_element_timeout<T>(
        &self,
        pid: Pid,
        w: WindowId,
        lookup_timeout: MessagingTimeout,
        mut body: impl FnMut(&AxElement) -> (T, Option<(SysAxError, Duration)>),
    ) -> Result<Option<T>, SysAxError> {
        let cached = lock(&self.entries).elements.get(&(pid, w)).cloned();
        let was_cached = cached.is_some();
        let Some(el) = (match cached {
            Some(el) => Some(el),
            None => self.look_up_with_timeout(pid, w, lookup_timeout)?,
        }) else {
            return Ok(None);
        };
        let (val, err) = body(&el);
        if !(was_cached && err.is_some_and(|(e, elapsed)| should_evict_handle(e, elapsed))) {
            return Ok(Some(val));
        }
        let Some(fresh) = self.look_up_with_timeout(pid, w, lookup_timeout)? else {
            self.seam.log(
                Level::Info,
                format!("frames: window {w} of pid {pid} no longer has an Accessibility element"),
            );
            return Ok(None);
        };
        Ok(Some(body(&fresh).0))
    }

    pub fn forget(&self, keep: impl Fn(Pid, WindowId) -> bool) {
        let mut s = lock(&self.entries);
        s.generation = s.generation.wrapping_add(1);
        s.elements.retain(|&(p, w), _| keep(p, w));
    }

    pub fn forget_pid(&self, pid: Pid) {
        let mut s = lock(&self.entries);
        s.generation = s.generation.wrapping_add(1);
        s.elements.retain(|&(p, _), _| p != pid);
        s.manual_ax_enabled.remove(&pid);
    }
}

pub fn run_ax_job(
    seam: &Seam,
    cache: &ElementCache,
    responsiveness: &SharedResponsiveness,
    req: AxRequest,
) {
    let (id, pid, w) = (req.id, req.pid, req.window);
    let skip = lock(responsiveness).should_skip(pid, current_frame_time());
    let result = match req.op {
        _ if skip => Err(AxError::Timeout),
        AxOp::Classify => read_ax(cache, responsiveness, pid, w, classify).map(AxReply::Snapshot),
        AxOp::ReadTitle => read_ax(cache, responsiveness, pid, w, |el| {
            match el.string(Attribute::Title) {
                Ok(t) => Ok(t),
                Err(SysAxError::NoValue) => Ok(None),
                Err(e) => Err(e),
            }
        })
        .map(AxReply::Title),
        AxOp::SetPosition(o) => {
            read_ax(cache, responsiveness, pid, w, |el| el.set_position(o)).map(|()| AxReply::Done)
        }
    };
    seam.deliver(Event::Completed(Completion::Ax { id, result }));
}

fn read_ax<T>(
    cache: &ElementCache,
    responsiveness: &SharedResponsiveness,
    pid: Pid,
    w: WindowId,
    mut body: impl FnMut(&AxElement) -> Result<T, SysAxError>,
) -> Result<T, AxError> {
    let read = cache.with_element(pid, w, |el| {
        let t0 = mono_now();
        let v = body(el);
        let elapsed = t0.elapsed();
        let e = v.as_ref().err().copied();
        let _ = record_ax_outcome(
            &mut lock(responsiveness),
            pid,
            current_frame_time(),
            elapsed,
            e,
        );
        (v, e.map(|err| (err, elapsed)))
    });
    match read {
        Ok(None) => Err(ax_err(pid, None)),
        Ok(Some(Ok(v))) => Ok(v),
        Ok(Some(Err(e))) | Err(e) => Err(ax_err(pid, Some(e))),
    }
}

fn classify(el: &AxElement) -> Result<AxSnapshot, SysAxError> {
    let subrole = el
        .attributes(&[Attribute::Subrole])?
        .into_iter()
        .next()
        .flatten()
        .and_then(|v| v.as_string().map(str::to_owned));
    let resizable = match el.is_settable(Attribute::Size) {
        Ok(s) => s,
        Err(SysAxError::InvalidUiElement) => return Err(SysAxError::InvalidUiElement),
        Err(_) => false,
    };
    let btn = |a: Attribute| {
        let b = el.element(a).ok()??;
        let _ok = b.set_messaging_timeout(MessagingTimeout::FRAME);
        Some(b.bool(Attribute::Enabled).ok().flatten() == Some(true))
    };
    Ok(AxSnapshot {
        subrole,
        resizable,
        fullscreen_button: btn(Attribute::FullScreenButton),
        close_button: btn(Attribute::CloseButton),
    })
}

/// Resolves which windows in `plan` need `AXRaise` on the main thread using `Connection::query()`
/// so SkyLight window queries never stall on AppKit's `SLSCATransaction` on `Connection::main()`.
#[must_use]
pub fn resolve_raise_targets(
    plan: &RaisePlan,
    writes: &SharedWrites,
    passes: &Mutex<LatestPasses>,
) -> Vec<(Pid, WindowId)> {
    let (gate, latest) = (lock(writes).clone(), lock(passes).clone());
    raise_at_turn(plan, &gate, &latest, || {
        let conn = Connection::query();
        let focused = conn.focused_window();
        let owner = focused.and_then(|w| conn.window_pid(w));
        Turn {
            on_screen: conn.on_screen_window_ids(),
            focused,
            focused_owner: owner,
        }
    })
}

pub fn run_raise_job(
    permit: Permit,
    windows: Vec<(Pid, WindowId)>,
    writes: &SharedWrites,
    cache: &ElementCache,
) {
    for (pid, window) in windows {
        if !lock(writes).allows(permit) {
            return;
        }
        let _res = cache.with_element(pid, window, |el| {
            if !lock(writes).allows(permit) {
                return ((), None);
            }
            let t0 = mono_now();
            match el.bool(Attribute::Minimized) {
                Err(e @ SysAxError::InvalidUiElement) => return ((), Some((e, t0.elapsed()))),
                Ok(Some(true)) => return ((), None),
                _ => {}
            }
            let t1 = mono_now();
            (
                (),
                el.perform(Action::Raise).err().map(|e| (e, t1.elapsed())),
            )
        });
    }
}

#[must_use]
pub const fn shrink_undershoot_policy(display_max_y: Option<f64>) -> ShrinkUndershoot {
    match display_max_y {
        Some(max_y) => ShrinkUndershoot::bottom_edge(max_y),
        None => ShrinkUndershoot::None,
    }
}

#[derive(Clone)]
pub struct AxWindowIo {
    pub cache: Arc<ElementCache>,
    pub writes: SharedWrites,
    pub enhanced_ui: Arc<EnhancedUiController>,
    pub responsiveness: SharedResponsiveness,
}

impl AxWindowIo {
    pub fn forget_pid(&self, pid: Pid) {
        self.enhanced_ui.forget_pid(pid);
        lock(&self.responsiveness).forget_pid(pid);
    }

    fn execute_plan(
        &self,
        job: &FrameJob,
        permit: Permit,
        ops: &[WriteOp],
        allow_backoff: bool,
    ) -> WriteOutcome {
        if ops.is_empty() {
            return WriteOutcome::Applied;
        }
        if lock(&self.responsiveness).should_skip(job.pid, current_frame_time()) {
            return WriteOutcome::Skipped;
        }
        let outcome = self.cache.with_element(job.pid, job.id, |el| {
            for &op in ops {
                if !lock(&self.writes).allows(permit) {
                    return (WriteOutcome::Skipped, None);
                }
                let t0 = mono_now();
                let res = match op {
                    WriteOp::Position(pt) => el.set_position(pt),
                    WriteOp::Size(sz) => el.set_size(sz),
                };
                let elapsed = t0.elapsed();
                let err = res.err();
                let in_backoff = if allow_backoff {
                    record_ax_outcome(
                        &mut lock(&self.responsiveness),
                        job.pid,
                        current_frame_time(),
                        elapsed,
                        err,
                    )
                } else {
                    // Speculative animation steps update EWMA so slow apps are detected without
                    // tripping multi-second hang backoff that would starve the final FramePass.
                    lock(&self.responsiveness).record_call(
                        job.pid,
                        current_frame_time(),
                        elapsed,
                        false,
                    );
                    false
                };
                if let Some(e) = err {
                    if in_backoff {
                        return (WriteOutcome::Skipped, None);
                    }
                    if !allow_backoff && matches!(e, SysAxError::CannotComplete) {
                        return (WriteOutcome::Skipped, None);
                    }
                    if should_evict_handle(e, elapsed) {
                        return (WriteOutcome::Skipped, Some((e, elapsed)));
                    }
                }
            }
            (WriteOutcome::Applied, None)
        });
        match outcome {
            Ok(Some(status)) => status,
            Ok(None) | Err(_) => WriteOutcome::Skipped,
        }
    }
}

/// Stack-allocated write sequence (at most 2 AX writes) for an intermediate animation step.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StepOps {
    ops: [WriteOp; 2],
    len: usize,
}

impl StepOps {
    const EMPTY_OP: WriteOp = WriteOp::Position(gary_wm_types::Point::ZERO);

    const fn empty() -> Self {
        Self {
            ops: [Self::EMPTY_OP; 2],
            len: 0,
        }
    }

    const fn one(a: WriteOp) -> Self {
        Self {
            ops: [a, Self::EMPTY_OP],
            len: 1,
        }
    }

    const fn two(a: WriteOp, b: WriteOp) -> Self {
        Self {
            ops: [a, b],
            len: 2,
        }
    }

    #[must_use]
    pub fn as_slice(&self) -> &[WriteOp] {
        self.ops.get(..self.len).unwrap_or(&[])
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl std::ops::Deref for StepOps {
    type Target = [WriteOp];

    fn deref(&self) -> &Self::Target {
        self.as_slice()
    }
}

/// Builds at most two Accessibility writes for an intermediate animation step without duplicating
/// `AXSize` on mixed-axis resizes and without heap allocation.
#[must_use]
pub fn step_write_ops(prev: Option<Rect>, target: Rect) -> StepOps {
    let target = target.standardized();
    if !(target.origin.x.is_finite()
        && target.origin.y.is_finite()
        && target.size.width.is_finite()
        && target.size.height.is_finite())
    {
        return StepOps::empty();
    }
    let Some(prev) = prev.map(Rect::standardized).filter(|r| {
        r.origin.x.is_finite()
            && r.origin.y.is_finite()
            && r.size.width.is_finite()
            && r.size.height.is_finite()
    }) else {
        return StepOps::two(WriteOp::Position(target.origin), WriteOp::Size(target.size));
    };
    let tol = gary_wm_frames::write_plan::FRAME_NOOP_TOLERANCE;
    let same_origin = (target.origin.x - prev.origin.x).abs() <= tol
        && (target.origin.y - prev.origin.y).abs() <= tol;
    let same_size = (target.size.width - prev.size.width).abs() <= tol
        && (target.size.height - prev.size.height).abs() <= tol;
    if same_origin && same_size {
        return StepOps::empty();
    }
    if same_size {
        return StepOps::one(WriteOp::Position(target.origin));
    }
    if same_origin {
        return StepOps::one(WriteOp::Size(target.size));
    }
    if target.size.width <= prev.size.width && target.size.height <= prev.size.height {
        StepOps::two(WriteOp::Size(target.size), WriteOp::Position(target.origin))
    } else {
        StepOps::two(WriteOp::Position(target.origin), WriteOp::Size(target.size))
    }
}

impl WindowIo for AxWindowIo {
    fn prepare(&self, _pid: Pid) {
        let _ = process::set_current_thread_user_interactive();
    }
    fn before_batch(&self, pid: Pid) {
        if !lock(&self.responsiveness).should_skip(pid, current_frame_time()) {
            self.enhanced_ui.begin_burst(pid);
        }
    }
    fn after_batch(&self, pid: Pid) {
        self.enhanced_ui.after_batch(pid);
    }
    fn alive(&self, pid: Pid) -> bool {
        process::is_alive(pid)
    }
    fn read(&self, job: &FrameJob) -> Option<Rect> {
        Connection::query().window_frame(job.id)
    }
    fn write(&self, job: &FrameJob, prev: Option<Rect>) -> WriteOutcome {
        let Some(permit) = job.permit else {
            return WriteOutcome::Skipped;
        };
        let plan = plan_frame_write_with_options(prev, job.frame, job.write_options);
        self.execute_plan(job, permit, &plan, true)
    }
    fn step_write(&self, job: &FrameJob) {
        let Some(permit) = job.permit else {
            return;
        };
        if lock(&self.responsiveness).is_slow(job.pid) {
            return;
        }
        let plan = step_write_ops(self.read(job), job.frame);
        let _ = self.execute_plan(job, permit, &plan, false);
    }
    fn move_window(&self, job: &FrameJob) {
        let Some(permit) = job.permit else {
            return;
        };
        if lock(&self.responsiveness).is_slow(job.pid) {
            return;
        }
        let ops = [WriteOp::Position(job.frame.origin)];
        let _ = self.execute_plan(job, permit, &ops, false);
    }
}
