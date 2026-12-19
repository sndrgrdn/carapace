use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant as StdInstant};

use gary_wm_core::recovery::{Entry, JournalFile};
use gary_wm_macos::MainThread;
use gary_wm_macos::appkit::workspace;
use gary_wm_macos::ax::MessagingTimeout;
use gary_wm_macos::spi::Connection;
use gary_wm_macos::{display as cg_display, process, window_list};
use gary_wm_types::{Pid, Rect, WindowId};

use super::{ExitStatus, Host};
use crate::platform::executors::ax_frames::find_window_timed;
use crate::platform::{lock, mono_now};

pub const RECOVERY_TOTAL_TIMEOUT: Duration = Duration::from_secs(60);
pub const RECOVERY_CONFIRM_TOLERANCE: f64 = 64.0;
pub const PID_LAUNCH_TOLERANCE_SECS: f64 = 2.0;
pub const CASCADE_STEP: f64 = 28.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DisplayArea {
    pub frame: Rect,
    pub visible_area: Rect,
    pub main: bool,
}

#[must_use]
pub fn valid_restore_frame(frame: Rect) -> Option<Rect> {
    if frame.is_null() {
        return None;
    }
    let s = frame.standardized();
    let ok = s.origin.x.is_finite()
        && s.origin.y.is_finite()
        && s.size.width.is_finite()
        && s.size.height.is_finite()
        && s.size.width > 0.0
        && s.size.height > 0.0
        && s.max_x().is_finite()
        && s.max_y().is_finite();
    ok.then_some(s)
}

#[must_use]
pub fn pid_matches_entry(
    entry_bundle_id: Option<&str>,
    entry_first_seen_secs: f64,
    live_info: Option<(Option<&str>, Option<f64>)>,
) -> bool {
    let Some((live_bundle, live_launch)) = live_info else {
        return entry_bundle_id.is_none();
    };
    if entry_bundle_id != live_bundle {
        return false;
    }
    match live_launch {
        Some(launch) => {
            launch.is_finite()
                && entry_first_seen_secs.is_finite()
                && launch <= entry_first_seen_secs + PID_LAUNCH_TOLERANCE_SECS
        }
        None => true,
    }
}

#[must_use]
pub fn rects_intersect(a: Rect, b: Rect) -> bool {
    if a.is_null() || b.is_null() {
        return false;
    }
    let (a, b) = (a.standardized(), b.standardized());
    a.min_x() < b.max_x() && b.min_x() < a.max_x() && a.min_y() < b.max_y() && b.min_y() < a.max_y()
}

#[must_use]
pub fn clamp_or_cascade_frame(frame: Rect, displays: &[DisplayArea], cascade_index: usize) -> Rect {
    if displays.is_empty() || displays.iter().any(|d| rects_intersect(frame, d.frame)) {
        return frame;
    }
    let Some(target) = displays
        .iter()
        .find(|d| d.main)
        .or_else(|| displays.first())
    else {
        return frame;
    };
    let area = valid_restore_frame(target.visible_area)
        .or_else(|| valid_restore_frame(target.frame))
        .unwrap_or(frame);
    let w = frame.size.width.min(area.size.width).max(1.0);
    let h = frame.size.height.min(area.size.height).max(1.0);
    let max_dx = (area.size.width - w).max(0.0);
    let max_dy = (area.size.height - h).max(0.0);
    #[expect(clippy::cast_precision_loss, reason = "cascade index is small")]
    let offset = (cascade_index as f64) * CASCADE_STEP;
    let dx = if max_dx > 0.0 {
        (offset % (max_dx + CASCADE_STEP)).min(max_dx)
    } else {
        0.0
    };
    let dy = if max_dy > 0.0 {
        (offset % (max_dy + CASCADE_STEP)).min(max_dy)
    } else {
        0.0
    };
    Rect::new(area.min_x() + dx, area.min_y() + dy, w, h)
}

#[must_use]
pub fn frame_confirmed(actual: Rect, target: Rect, tolerance: f64) -> bool {
    if actual.is_null() || target.is_null() || !tolerance.is_finite() || tolerance < 0.0 {
        return false;
    }
    let a = actual.standardized();
    let t = target.standardized();
    (a.origin.x - t.origin.x).abs() <= tolerance
        && (a.origin.y - t.origin.y).abs() <= tolerance
        && (a.size.width - t.size.width).abs() <= tolerance
        && (a.size.height - t.size.height).abs() <= tolerance
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowRestoreOutcome {
    Restored,
    NotFound,
    Unconfirmed,
    TimedOut,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RecoverySummary {
    pub attempted: usize,
    pub restored: usize,
    pub not_found: usize,
    pub unconfirmed: usize,
    pub timed_out: usize,
}

impl RecoverySummary {
    pub fn record(&mut self, outcome: WindowRestoreOutcome) {
        self.attempted = self.attempted.saturating_add(1);
        match outcome {
            WindowRestoreOutcome::Restored => self.restored = self.restored.saturating_add(1),
            WindowRestoreOutcome::NotFound => self.not_found = self.not_found.saturating_add(1),
            WindowRestoreOutcome::Unconfirmed => {
                self.unconfirmed = self.unconfirmed.saturating_add(1);
            }
            WindowRestoreOutcome::TimedOut => self.timed_out = self.timed_out.saturating_add(1),
        }
    }

    pub fn merge(&mut self, other: Self) {
        self.attempted = self.attempted.saturating_add(other.attempted);
        self.restored = self.restored.saturating_add(other.restored);
        self.not_found = self.not_found.saturating_add(other.not_found);
        self.unconfirmed = self.unconfirmed.saturating_add(other.unconfirmed);
        self.timed_out = self.timed_out.saturating_add(other.timed_out);
    }

    #[must_use]
    pub const fn should_remove_journal(self) -> bool {
        self.attempted > 0 && self.unconfirmed == 0 && self.timed_out == 0
    }
}

pub trait WindowRecoverOps {
    fn write_size_pos_size(&mut self, pid: Pid, wid: WindowId, target: Rect) -> bool;
    fn read_window_frame(&mut self, wid: WindowId) -> Option<Rect>;
}

#[must_use]
pub fn restore_window_with_retry<O: WindowRecoverOps>(
    ops: &mut O,
    pid: Pid,
    wid: WindowId,
    target: Rect,
    deadline_reached: &impl Fn() -> bool,
) -> WindowRestoreOutcome {
    for _attempt in 0..2 {
        if deadline_reached() {
            return WindowRestoreOutcome::TimedOut;
        }
        if !ops.write_size_pos_size(pid, wid, target) {
            if deadline_reached() {
                return WindowRestoreOutcome::TimedOut;
            }
            if ops.read_window_frame(wid).is_none() {
                return WindowRestoreOutcome::NotFound;
            }
            continue;
        }
        if deadline_reached() {
            return WindowRestoreOutcome::TimedOut;
        }
        if ops
            .read_window_frame(wid)
            .is_some_and(|got| frame_confirmed(got, target, RECOVERY_CONFIRM_TOLERANCE))
        {
            return WindowRestoreOutcome::Restored;
        }
    }
    WindowRestoreOutcome::Unconfirmed
}

#[must_use]
pub fn restore_pid_with_ops<O: WindowRecoverOps>(
    ops: &mut O,
    pid: Pid,
    windows: &[(WindowId, Rect)],
    deadline_reached: &impl Fn() -> bool,
) -> RecoverySummary {
    let mut summary = RecoverySummary::default();
    for &(wid, target) in windows {
        let outcome = restore_window_with_retry(ops, pid, wid, target, deadline_reached);
        summary.record(outcome);
        if outcome == WindowRestoreOutcome::TimedOut {
            break;
        }
    }
    summary
}

#[must_use]
pub fn clamp_targets_to_displays(
    by_pid: BTreeMap<Pid, Vec<(WindowId, Rect)>>,
    displays: &[DisplayArea],
) -> BTreeMap<Pid, Vec<(WindowId, Rect)>> {
    if displays.is_empty() {
        return by_pid;
    }
    let mut cascade_index = 0usize;
    by_pid
        .into_iter()
        .map(|(pid, windows)| {
            let clamped = windows
                .into_iter()
                .map(|(wid, frame)| {
                    if displays.iter().any(|d| rects_intersect(frame, d.frame)) {
                        (wid, frame)
                    } else {
                        let out = clamp_or_cascade_frame(frame, displays, cascade_index);
                        cascade_index = cascade_index.saturating_add(1);
                        (wid, out)
                    }
                })
                .collect();
            (pid, clamped)
        })
        .collect()
}

pub type ProcessIdentity = (Option<String>, Option<f64>);

#[must_use]
pub fn plan_recovery_targets(
    entries: &[Entry],
    displays: &[DisplayArea],
    is_alive: impl Fn(Pid) -> bool,
    proc_info: impl Fn(Pid) -> Option<ProcessIdentity>,
) -> BTreeMap<Pid, Vec<(WindowId, Rect)>> {
    let mut info_cache: BTreeMap<Pid, Option<ProcessIdentity>> = BTreeMap::new();
    let mut by_pid: BTreeMap<Pid, Vec<(WindowId, Rect)>> = BTreeMap::new();
    for entry in entries {
        let (Some(pid), Some(wid), Some(frame)) = (
            Pid::new(entry.pid),
            entry.window(),
            valid_restore_frame(entry.frame),
        ) else {
            continue;
        };
        if !is_alive(pid) {
            continue;
        }
        let info = info_cache.entry(pid).or_insert_with(|| proc_info(pid));
        let borrowed = info
            .as_ref()
            .map(|(bundle, launched)| (bundle.as_deref(), *launched));
        if !pid_matches_entry(
            entry.bundle_id.as_deref(),
            entry.first_seen.since_1970(),
            borrowed,
        ) {
            continue;
        }
        by_pid.entry(pid).or_default().push((wid, frame));
    }
    clamp_targets_to_displays(by_pid, displays)
}

fn connected_display_areas() -> Vec<DisplayArea> {
    let screens = MainThread::new()
        .map(workspace::screens)
        .unwrap_or_default();
    let pframe = screens.first().map(|s| s.frame);
    let by_num: BTreeMap<u32, Rect> = screens
        .into_iter()
        .filter_map(|s| Some((s.display_number?, s.visible_frame)))
        .collect();
    let visible_for =
        |id: cg_display::DisplayId, bounds: Rect| match (by_num.get(&id.get()), pframe) {
            (Some(v), Some(p)) => {
                Rect::new(v.min_x(), p.max_y() - v.max_y(), v.width(), v.height())
            }
            _ => bounds,
        };
    let listed: Vec<DisplayArea> = Connection::main()
        .displays()
        .into_iter()
        .filter_map(|d| {
            let id = d.display_id.filter(|&i| cg_display::is_online(i))?;
            let bounds = cg_display::bounds(id);
            Some(DisplayArea {
                frame: bounds,
                visible_area: visible_for(id, bounds),
                main: cg_display::is_main(id),
            })
        })
        .collect();
    if !listed.is_empty() {
        return listed;
    }
    cg_display::online_displays()
        .unwrap_or_default()
        .into_iter()
        .map(|id| {
            let bounds = cg_display::bounds(id);
            DisplayArea {
                frame: bounds,
                visible_area: visible_for(id, bounds),
                main: cg_display::is_main(id),
            }
        })
        .collect()
}

struct MacRecoverOps;

impl WindowRecoverOps for MacRecoverOps {
    fn write_size_pos_size(&mut self, pid: Pid, wid: WindowId, target: Rect) -> bool {
        let Ok(Some(el)) = find_window_timed(pid, wid, MessagingTimeout::FRAME) else {
            return false;
        };
        let _ok = el.set_size(target.size);
        let _ok = el.set_position(target.origin);
        let _ok = el.set_size(target.size);
        true
    }

    fn read_window_frame(&mut self, wid: WindowId) -> Option<Rect> {
        window_list::windows(window_list::ListOptions::ALL, None)
            .into_iter()
            .find(|w| w.id == Some(wid))
            .and_then(|w| w.bounds)
    }
}

fn restore_pid_windows(
    pid: Pid,
    windows: &[(WindowId, Rect)],
    deadline: StdInstant,
) -> RecoverySummary {
    let mut ops = MacRecoverOps;
    restore_pid_with_ops(&mut ops, pid, windows, &|| mono_now() >= deadline)
}

fn load_valid_journal(journal_path: &Path, boot_session: Option<&str>) -> Option<JournalFile> {
    let bytes = std::fs::read(journal_path).ok()?;
    let journal = gary_wm_core::recovery::decode_journal(&bytes)
        .or_else(|| gary_wm_core::recovery::salvage_journal(&bytes))?;
    gary_wm_core::recovery::boot_session_matches(journal.boot_session_uuid.as_deref(), boot_session)
        .then_some(journal)
}

pub fn recover_journal_file_with<O: WindowRecoverOps>(
    journal_path: &Path,
    boot_session: Option<&str>,
    displays: &[DisplayArea],
    is_alive: impl Fn(Pid) -> bool,
    proc_info: impl Fn(Pid) -> Option<ProcessIdentity>,
    ops: &mut O,
    deadline_reached: &impl Fn() -> bool,
) -> RecoverySummary {
    let Some(journal) = load_valid_journal(journal_path, boot_session) else {
        return RecoverySummary::default();
    };
    let by_pid = plan_recovery_targets(&journal.windows, displays, is_alive, proc_info);
    if by_pid.is_empty() {
        return RecoverySummary::default();
    }
    let mut total = RecoverySummary::default();
    for (pid, windows) in &by_pid {
        total.merge(restore_pid_with_ops(ops, *pid, windows, deadline_reached));
    }
    if total.should_remove_journal() {
        let _ignored = std::fs::remove_file(journal_path);
    }
    total
}

pub fn run_recover_parked(journal_path: &Path, host: &mut dyn Host) -> ExitStatus {
    host.ignore_recovery_signals();
    let signal = host.read_stdin_to_end();
    match process::parse_watchdog_signal(&signal) {
        process::WatchdogAction::CleanExit => return ExitStatus::Success,
        process::WatchdogAction::Recover => {}
    }
    let Some(journal) = load_valid_journal(journal_path, process::boot_session_uuid().as_deref())
    else {
        return ExitStatus::Success;
    };
    let live_entries = plan_recovery_targets(
        &journal.windows,
        &[],
        process::is_alive,
        process::process_bundle_and_launch_date,
    );
    if live_entries.is_empty() {
        return ExitStatus::Success;
    }
    let displays = connected_display_areas();
    let by_pid = clamp_targets_to_displays(live_entries, &displays);
    let deadline = mono_now() + RECOVERY_TOTAL_TIMEOUT;
    let total = Mutex::new(RecoverySummary::default());
    std::thread::scope(|scope| {
        for (&pid, windows) in &by_pid {
            let total_ref = &total;
            if std::thread::Builder::new()
                .name(format!("gary-wm.recover.{pid}"))
                .spawn_scoped(scope, move || {
                    let s = restore_pid_windows(pid, windows, deadline);
                    lock(total_ref).merge(s);
                })
                .is_err()
            {
                let s = restore_pid_windows(pid, windows, deadline);
                lock(total_ref).merge(s);
            }
        }
    });
    if lock(&total).should_remove_journal() {
        let _ignored = std::fs::remove_file(journal_path);
    }
    ExitStatus::Success
}
