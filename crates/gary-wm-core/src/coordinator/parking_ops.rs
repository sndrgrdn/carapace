use super::{FlushMode, Tile, Tracked};
use crate::displays::FocusLookup;
use crate::effect::{CoverPlacement, Effect, Level, LogLine, arm_timer, cancel_timer};
use crate::frames::PassKind;
use crate::lifecycle::Lifecycle;
use crate::modal_rescue::ModalRescueEvent;
use crate::model::DisplayInfo;
use crate::parking::{self, ParkAction, ParkEvent, ParkState, RESTORE_RETRY_INTERVAL};
use crate::ports::{AxOp, AxRequest, ListScope, Observe, Request, RequestId};
use crate::root::{CoversKey, Owner, Wm};
use crate::timer::{TimerKind, Token};
use crate::windows::Window;
use gary_wm_config::WorkspaceNumber;
use gary_wm_layout::Layout;
use gary_wm_types::{Pid, Rect, Size, WindowId, swift, swift::text};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

const PIP_AGENT: &str = "com.apple.pipagent";
const FIREFOX: &str = "org.mozilla.firefox";
const ZEN_BROWSER: &str = "app.zen-browser.zen";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UnparkResume {
    /// Resume any parked/settling/stalled/restoring window (or one with a saved pre-park frame).
    Any,
    /// Resume parked/settling/stalled windows, or restoring windows whose retry timer is paused.
    ParkedOrPausedRestore,
    /// Resume only stalled windows or restoring windows whose retry timer is paused.
    PausedRestoreOnly,
}

impl Wm {
    pub(crate) fn park_cancel_emitted_timers(actions: &[ParkAction], fx: &mut Vec<Effect>) {
        for action in actions {
            if let ParkAction::CancelRestoreTimer { window, token } = *action {
                cancel_timer(fx, TimerKind::ParkRestoreRetry(window), token);
            }
        }
    }
    pub(crate) fn is_sticky_or_pip(&self, w: &Window, os: &dyn Observe) -> bool {
        if w.sticky {
            return true;
        }
        let bundle = w.bundle_id.as_deref();
        if bundle.is_some_and(|b| text::equal(b, PIP_AGENT)) {
            return true;
        }
        bundle.is_some_and(|b| text::equal(b, FIREFOX) || text::equal(b, ZEN_BROWSER))
            && os.is_minimize_disabled(w.pid, w.id)
    }
    pub(crate) fn begin_unpark(&mut self, window: WindowId, target: Rect, fx: &mut Vec<Effect>) -> Option<Rect> {
        let mut restore_target = None;
        for action in self.park_table.step(self.now, ParkEvent::UnparkRequested { window, target }) {
            match action {
                ParkAction::CancelRestoreTimer { window, token } => {
                    cancel_timer(fx, TimerKind::ParkRestoreRetry(window), token);
                }
                ParkAction::WriteRestore { window, target } => {
                    self.arm_park_restore_retry(window, fx);
                    drop(self.modal_rescue.step(self.now, ModalRescueEvent::NoteRestored(window)));
                    restore_target = Some(target);
                }
                ParkAction::WritePark { .. }
                | ParkAction::RetryRestore { .. }
                | ParkAction::Abandoned { .. }
                | ParkAction::RehomeToVisible(_) => {}
            }
        }
        restore_target
    }
    pub(crate) fn pending_unpark_resume(&self, wid: WindowId, mode: UnparkResume) -> Option<Option<Rect>> {
        match self.park_table.state(wid) {
            Some(ParkState::Settling { .. } | ParkState::Parked { .. })
                if matches!(mode, UnparkResume::Any | UnparkResume::ParkedOrPausedRestore) =>
            {
                Some(None)
            }
            Some(ParkState::Restoring { target, retry_timer, .. }) => {
                let eligible = match mode {
                    UnparkResume::Any => true,
                    UnparkResume::ParkedOrPausedRestore | UnparkResume::PausedRestoreOnly => retry_timer.is_none(),
                };
                eligible.then(|| (!target.is_null()).then_some(*target))
            }
            Some(ParkState::RestoreStalled { target }) => Some((!target.is_null()).then_some(*target)),
            Some(ParkState::Settling { .. } | ParkState::Parked { .. } | ParkState::Exempt) | None => {
                (mode == UnparkResume::Any && self.pre_park_frames.contains_key(&wid)).then_some(None)
            }
        }
    }
    pub(crate) fn resume_unpark_target(
        &mut self,
        wid: WindowId,
        fallback_frame: Rect,
        display: Option<&DisplayInfo>,
        mode: UnparkResume,
        fx: &mut Vec<Effect>,
    ) -> Option<Rect> {
        let pending_target = self.pending_unpark_resume(wid, mode)?;
        let saved = self.pre_park_frames.remove(&wid).filter(|r| !r.is_null()).or(pending_target);
        let target = match display {
            Some(d) => restore_frame_on_display(saved, fallback_frame, d),
            None => saved.unwrap_or(fallback_frame),
        };
        self.begin_unpark(wid, target, fx)
    }
    pub(crate) fn arm_park_restore_retry(&mut self, window: WindowId, fx: &mut Vec<Effect>) {
        if let Some(tok) = self.park_table.clear_restore_timer(window) {
            cancel_timer(fx, TimerKind::ParkRestoreRetry(window), tok);
        }
        if !self.layout_paused() && matches!(self.park_table.state(window), Some(ParkState::Restoring { .. })) {
            let tok = arm_timer(&mut self.tokens, fx, TimerKind::ParkRestoreRetry(window), RESTORE_RETRY_INTERVAL);
            let _ = self.park_table.set_restore_timer(window, tok);
        }
    }
    pub(crate) fn cancel_all_park_restore_retries(&mut self, fx: &mut Vec<Effect>) {
        for (window, tok) in self.park_table.take_all_restore_timers() {
            cancel_timer(fx, TimerKind::ParkRestoreRetry(window), tok);
        }
    }
    pub(crate) fn park_restore_retry_tick(
        &mut self,
        window: WindowId,
        tok: Token,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) {
        if self.park_table.restore_timer(window) != Some(tok) {
            return;
        }
        if !self.tiling().is_on() || self.layout_paused() {
            let _ = self.park_table.clear_restore_timer(window);
            return;
        }
        let actions = self.park_table.step(self.now, ParkEvent::RestoreTick { window, token: tok });
        for action in actions {
            match action {
                ParkAction::RetryRestore { window, target } => {
                    self.arm_park_restore_retry(window, fx);
                    self.submit_park_jobs(vec![(window, target)], os, fx);
                }
                ParkAction::Abandoned { window } => {
                    fx.push(Effect::Log(LogLine::stamped(
                        Level::Warning,
                        format!(
                            "park: window {window} did not confirm restore after retries; abandoning Restoring state"
                        ),
                    )));
                }
                ParkAction::CancelRestoreTimer { window, token } => {
                    cancel_timer(fx, TimerKind::ParkRestoreRetry(window), token);
                }
                ParkAction::WritePark { .. } | ParkAction::WriteRestore { .. } | ParkAction::RehomeToVisible(_) => {}
            }
        }
    }
    pub(crate) fn carry_floats_with_workspaces(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) {
        if !self.tiling().is_on() || self.layout_paused() {
            return;
        }
        let mut reclamp_jobs = Vec::new();
        for wid in self.virtual_ws.visible_window_ids() {
            if self.coordinator.is_floating(wid) != Some(true) || self.park_table.is_parked_or_settling(wid) {
                continue;
            }
            let Some(w) = self.coordinator.windows().get(wid) else { continue };
            if !w.is_normal() || self.is_excluded_native_space(w.space) || w.frame.is_null() {
                continue;
            }
            let Some(ws) = self.virtual_ws.workspace_of(wid) else { continue };
            let Some(disp) = self.workspace_display(ws) else { continue };
            if self.display_suspended(&disp.uuid) || disp.visible_area.is_empty() {
                continue;
            }
            let clamped = clamp_to_display(w.frame, disp.visible_area);
            if !clamped.is_close(w.frame, 1.0) {
                reclamp_jobs.push((wid, clamped));
            }
        }
        if !reclamp_jobs.is_empty() {
            self.submit_park_jobs(reclamp_jobs, os, fx);
        }
    }
    pub(crate) fn capture_pre_park_frame(&self, wid: WindowId) -> Option<Rect> {
        match self.park_table.state(wid) {
            Some(ParkState::Restoring { target, .. } | ParkState::RestoreStalled { target }) if !target.is_null() => {
                Some(*target)
            }
            Some(ParkState::Settling { .. } | ParkState::Parked { .. }) => None,
            _ => self.coordinator.windows().get(wid).map(|w| w.frame).filter(|f| !f.is_null()),
        }
    }
    pub(crate) fn show_workspace_windows(
        &mut self,
        ws_num: WorkspaceNumber,
        windows: &[WindowId],
        display: &DisplayInfo,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) {
        if !self.tiling().is_on() || self.layout_paused() || self.display_suspended(&display.uuid) {
            return;
        }
        if self.coordinator.workspaces.contains_key(&ws_num) {
            let autohide = os.dock().autohide;
            self.coord_fit_workspace(ws_num, display, autohide, os, fx);
            self.coordinator.mark_flush(ws_num, FlushMode::Snap);
            self.flush_workspace(ws_num, os, fx);
        }
        let mut restore_jobs = Vec::new();
        for &wid in windows {
            if self.coordinator.workspace_of(wid) == Some(ws_num) {
                continue;
            }
            let Some(frame) = self
                .coordinator
                .windows()
                .get(wid)
                .filter(|w| w.is_normal() && !self.is_excluded_native_space(w.space))
                .map(|w| w.frame)
            else {
                continue;
            };
            if let Some(target) = self.resume_unpark_target(wid, frame, Some(display), UnparkResume::Any, fx) {
                restore_jobs.push((wid, target));
            }
        }
        if !restore_jobs.is_empty() {
            self.submit_park_jobs(restore_jobs, os, fx);
        }
    }
    pub(crate) fn show_parked_visible_workspaces(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) {
        if !self.tiling().is_on() || self.layout_paused() {
            return;
        }
        let visible: Vec<(WorkspaceNumber, DisplayInfo)> = self
            .virtual_ws
            .displays()
            .iter()
            .filter(|(_, s)| !s.is_suspended())
            .filter_map(|(uuid, s)| Some((s.active()?, self.displays.display(uuid)?.clone())))
            .collect();
        for (ws, display) in visible {
            let wins = self.virtual_ws.windows_on(ws);
            if wins.iter().any(|&id| self.pending_unpark_resume(id, UnparkResume::Any).is_some()) {
                self.show_workspace_windows(ws, &wins, &display, os, fx);
            }
        }
        let sticky_windows: Vec<WindowId> = self
            .park_table
            .tracked_windows()
            .filter(|&wid| {
                self.pending_unpark_resume(wid, UnparkResume::ParkedOrPausedRestore).is_some()
                    && self.coordinator.windows().get(wid).is_some_and(|w| self.is_sticky_or_pip(w, os))
            })
            .collect();
        let mut sticky_jobs = Vec::new();
        for wid in sticky_windows {
            let Some(frame) = self.coordinator.windows().get(wid).map(|w| w.frame) else { continue };
            let disp = self
                .virtual_ws
                .workspace_of(wid)
                .and_then(|ws| self.workspace_display(ws).cloned())
                .or_else(|| self.displays.main_or_first().cloned());
            if let Some(target) =
                self.resume_unpark_target(wid, frame, disp.as_ref(), UnparkResume::ParkedOrPausedRestore, fx)
            {
                sticky_jobs.push((wid, target));
            }
        }
        if !sticky_jobs.is_empty() {
            self.submit_park_jobs(sticky_jobs, os, fx);
        }
    }
    pub(crate) fn probe_stalled_restores(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) {
        if !self.tiling().is_on() || self.layout_paused() {
            return;
        }
        let stalled: Vec<(WindowId, Rect)> = self.park_table.stalled_restores().collect();
        if stalled.is_empty() {
            return;
        }
        let mut jobs = Vec::new();
        for (wid, stalled_target) in stalled {
            let Some(w) = self.coordinator.windows().get(wid).cloned() else { continue };
            if !w.is_normal() || self.is_excluded_native_space(w.space) {
                continue;
            }
            let sticky = self.is_sticky_or_pip(&w, os);
            if !sticky && !self.virtual_ws.is_window_visible(wid) {
                continue;
            }
            let ws = self.virtual_ws.workspace_of(wid);
            let disp =
                ws.and_then(|n| self.workspace_display(n).cloned()).or_else(|| self.displays.main_or_first().cloned());
            let Some(disp) = disp else { continue };
            if self.display_suspended(&disp.uuid) {
                continue;
            }
            let live_frame = os.window_frame(wid).ok().flatten().filter(|f| !f.is_null());
            if let Some(live) = live_frame {
                self.coordinator.table.note_observed_frame(wid, live);
            }
            let target = ws
                .and_then(|n| self.coordinator.workspace(n))
                .and_then(|tree| tree.layout_ref().frames.get(&wid).copied())
                .unwrap_or_else(|| {
                    restore_frame_on_display(Some(stalled_target), live_frame.unwrap_or(w.frame), &disp)
                });
            let actions = self.park_table.step(self.now, ParkEvent::RetryStalled { window: wid, target });
            if let Some(live) = live_frame
                && !target.is_null()
                && live.is_close(target, parking::RESTORE_CONFIRM_TOLERANCE)
            {
                self.park_observed_frame(wid, live, os, fx);
                continue;
            }
            for action in actions {
                if let ParkAction::RetryRestore { window, target } = action {
                    jobs.push((window, target));
                }
            }
        }
        if !jobs.is_empty() {
            self.submit_park_jobs(jobs, os, fx);
        }
    }
    pub(crate) fn park_workspace_windows(
        &mut self,
        windows: &[WindowId],
        display: &DisplayInfo,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) {
        if windows.is_empty() || self.display_suspended(&display.uuid) {
            return;
        }
        self.park_workspaces_batch(vec![(windows.to_vec(), display.clone())], false, os, fx);
    }
    pub(crate) fn park_hidden_workspaces(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) {
        self.park_hidden_workspaces_with_mode(false, os, fx);
    }
    pub(crate) fn park_hidden_workspaces_reassert(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) {
        self.park_hidden_workspaces_with_mode(true, os, fx);
    }
    fn park_hidden_workspaces_with_mode(&mut self, reassert: bool, os: &dyn Observe, fx: &mut Vec<Effect>) {
        if !self.tiling().is_on() || self.recovery.mode().is_none() || self.layout_paused() {
            return;
        }
        let batches: Vec<(Vec<WindowId>, DisplayInfo)> = self
            .virtual_ws
            .workspaces()
            .keys()
            .copied()
            .filter(|&ws| !self.virtual_ws.is_workspace_visible(ws))
            .filter_map(|ws| {
                let display = self.workspace_display(ws)?.clone();
                if self.display_suspended(&display.uuid) {
                    return None;
                }
                let wins = self.virtual_ws.windows_on(ws);
                (!wins.is_empty()).then_some((wins, display))
            })
            .collect();
        if !batches.is_empty() {
            self.park_workspaces_batch(batches, reassert, os, fx);
        }
    }
    pub(crate) fn park_workspaces_batch(
        &mut self,
        batches: Vec<(Vec<WindowId>, DisplayInfo)>,
        reassert: bool,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) {
        if !self.tiling().is_on() || self.recovery.mode().is_none() || self.layout_paused() {
            return;
        }
        let filtered: Vec<(Vec<WindowId>, DisplayInfo)> = batches
            .into_iter()
            .filter_map(|(windows, display)| {
                if self.display_suspended(&display.uuid) {
                    return None;
                }
                let candidates: Vec<WindowId> = windows
                    .into_iter()
                    .filter(|&wid| {
                        !self.park_table.is_exempt(wid)
                            && self.coordinator.windows().get(wid).is_some_and(|w| {
                                w.is_normal()
                                    && !self.is_excluded_native_space(w.space)
                                    && !self.is_sticky_or_pip(w, os)
                            })
                    })
                    .collect();
                (!candidates.is_empty()).then_some((candidates, display))
            })
            .collect();
        if filtered.is_empty() {
            return;
        }
        if let Some(dragging) = self.drag.dragging()
            && filtered.iter().any(|(c, _)| c.contains(&dragging))
        {
            self.drag_cancel(fx);
        }
        let listed = os.window_list(ListScope::All).unwrap_or_default();
        let server_frames: BTreeMap<WindowId, Rect> = listed.iter().map(|lw| (lw.id, lw.frame)).collect();
        let front_to_back: Vec<WindowId> = listed.into_iter().map(|w| w.id).collect();
        let all_displays = self.displays.displays().to_vec();

        let mut planned_batches: Vec<Vec<(WindowId, Pid, crate::model::DisplayUuid, parking::ParkedPlacement)>> =
            Vec::with_capacity(filtered.len());
        let mut any_new_park = false;

        for (candidates, display) in filtered {
            let ordered = parking::order_back_to_front(&candidates, &front_to_back);
            let mut batch_items = Vec::new();
            for wid in ordered {
                let Some((w_pid, w_frame)) = self.coordinator.windows().get(wid).map(|w| (w.pid, w.frame)) else {
                    continue;
                };
                if let Some(pre) = self.capture_pre_park_frame(wid) {
                    self.pre_park_frames.entry(wid).or_insert(pre);
                }
                let known = self.pre_park_frames.get(&wid).map_or(w_frame.size, |r| r.size);
                let live_frame = server_frames
                    .get(&wid)
                    .copied()
                    .or_else(|| os.window_frame(wid).ok().flatten())
                    .filter(|f| !f.is_null())
                    .unwrap_or(w_frame);
                let size = Size::new(
                    swift::max(live_frame.size.width, swift::max(known.width, w_frame.size.width)),
                    swift::max(live_frame.size.height, swift::max(known.height, w_frame.size.height)),
                );
                let planned = parking::plan_park(size, &display, &all_displays);
                let has_in_flight_park = self.frames.in_flight.values().any(|p| {
                    p.kind == PassKind::Parking
                        && self.frames.gate.allows(p.permit)
                        && p.jobs.iter().any(|j| j.id == wid)
                        && !p.gone.contains(&wid)
                });
                let already_at_target = !reassert
                    && match self.park_table.state(wid) {
                        Some(ParkState::Settling { planned: cur, display: cur_disp, .. }) => {
                            cur_disp == &display.uuid
                                && *cur == planned
                                && (parking::is_parked_at(live_frame, &planned, &display) || has_in_flight_park)
                        }
                        Some(ParkState::Parked { planned: cur, display: cur_disp, .. }) => {
                            cur_disp == &display.uuid
                                && *cur == planned
                                && parking::is_parked_at(live_frame, &planned, &display)
                        }
                        Some(ParkState::Restoring { .. } | ParkState::RestoreStalled { .. } | ParkState::Exempt)
                        | None => false,
                    };
                if already_at_target {
                    continue;
                }
                any_new_park = true;
                batch_items.push((wid, w_pid, display.uuid.clone(), planned));
            }
            if !batch_items.is_empty() {
                planned_batches.push(batch_items);
            }
        }
        if !any_new_park {
            return;
        }
        self.recovery_flush_before_park(os, fx);
        for batch_items in planned_batches {
            let mut park_jobs = Vec::with_capacity(batch_items.len());
            for (wid, w_pid, disp_uuid, planned) in batch_items {
                for action in self
                    .park_table
                    .step(self.now, ParkEvent::ParkRequested { window: wid, planned, display: disp_uuid })
                {
                    match action {
                        ParkAction::CancelRestoreTimer { window, token } => {
                            cancel_timer(fx, TimerKind::ParkRestoreRetry(window), token);
                        }
                        ParkAction::WritePark { window, planned } => {
                            self.frames_stop_window_anim(window, fx);
                            self.follow_note_parked(w_pid);
                            self.borders_mark_window(window);
                            park_jobs.push((window, planned.frame));
                        }
                        ParkAction::WriteRestore { .. }
                        | ParkAction::RetryRestore { .. }
                        | ParkAction::Abandoned { .. }
                        | ParkAction::RehomeToVisible(_) => {}
                    }
                }
            }
            if !park_jobs.is_empty() {
                self.submit_park_jobs(park_jobs, os, fx);
            }
        }
    }
    pub(crate) fn submit_park_jobs(&mut self, entries: Vec<(WindowId, Rect)>, _os: &dyn Observe, fx: &mut Vec<Effect>) {
        if entries.is_empty() {
            return;
        }
        let (mut order, mut frames, mut pids) = (Vec::with_capacity(entries.len()), BTreeMap::new(), BTreeMap::new());
        for (id, frame) in entries {
            if let Some(w) = self.coordinator.windows().get(id) {
                order.push(id);
                frames.insert(id, frame);
                pids.insert(id, w.pid);
            }
        }
        if !order.is_empty() {
            self.frames_submit(PassKind::Parking, Arc::new(Layout::new(frames, order)), pids, None, fx);
        }
    }
    pub(crate) fn park_observed_frame(&mut self, id: WindowId, frame: Rect, os: &dyn Observe, fx: &mut Vec<Effect>) {
        let Some(state) = self.park_table.state(id).cloned() else { return };
        let display = self
            .park_table
            .park_display(id)
            .and_then(|u| self.displays.display(u))
            .or_else(|| self.virtual_ws.workspace_of(id).and_then(|ws| self.workspace_display(ws)))
            .or_else(|| self.displays.display_containing(frame))
            .or_else(|| self.displays.main_or_first())
            .cloned();
        let Some(display) = display else { return };
        if matches!(state, ParkState::Settling { .. } | ParkState::Parked { .. })
            && (!self.tiling().is_on() || self.layout_paused() || self.display_suspended(&display.uuid))
        {
            return;
        }
        let actions = self.park_table.step(self.now, ParkEvent::ObservedFrame { window: id, frame, display });
        for action in actions {
            match action {
                ParkAction::CancelRestoreTimer { window, token } => {
                    cancel_timer(fx, TimerKind::ParkRestoreRetry(window), token);
                }
                ParkAction::WritePark { window, planned } => {
                    self.submit_park_jobs(vec![(window, planned.frame)], os, fx);
                }
                ParkAction::WriteRestore { window, target } | ParkAction::RetryRestore { window, target } => {
                    self.submit_park_jobs(vec![(window, target)], os, fx);
                }
                ParkAction::Abandoned { .. } => {}
                ParkAction::RehomeToVisible(window) => self.rehome_resisting_window(window, os, fx),
            }
        }
    }
    fn rehome_resisting_window(&mut self, id: WindowId, os: &dyn Observe, fx: &mut Vec<Effect>) {
        let target = self
            .virtual_ws
            .workspace_of(id)
            .and_then(|ws| self.virtual_ws.display_of(ws).cloned())
            .and_then(|disp| self.active_workspace_on(&disp))
            .or_else(|| self.virtual_ws.focused_workspace().filter(|&ws| self.virtual_ws.is_workspace_visible(ws)));
        let Some(target) = target else { return };
        let saved = self.pre_park_frames.remove(&id);
        self.frames_stop_window_anim(id, fx);
        let moved = self.virtual_ws.workspace_of(id) != Some(target);
        if moved {
            drop(self.virtual_ws.move_window(id, target));
        }
        if let Some(Tracked::Tiling(Tile::Tiled { workspace, departing, tabs })) =
            self.coordinator.tracked.get(&id).cloned()
        {
            if workspace != target {
                self.migrate_tiled_window(id, workspace, target, departing, tabs, true, os, fx);
            } else {
                self.coordinator.mark_flush(target, FlushMode::Snap);
                self.flush_workspace(target, os, fx);
            }
        } else if let Some(disp) = self.workspace_display(target).cloned()
            && !self.display_suspended(&disp.uuid)
            && let Some(w) = self.coordinator.windows().get(id).cloned()
            && w.is_normal()
            && !self.is_excluded_native_space(w.space)
        {
            let restore = restore_frame_on_display(saved, w.frame, &disp);
            self.submit_park_jobs(vec![(id, restore)], os, fx);
        }
        if moved {
            fx.push(Effect::Log(LogLine::stamped(
                Level::Info,
                format!("park: window {id} resisted parking; re-homed to visible workspace {target}"),
            )));
        }
        self.borders_mark_window(id);
    }
    pub(crate) fn sync_covers(&mut self, fx: &mut Vec<Effect>) {
        let started = self.lifecycle.started();
        let quitting = matches!(self.lifecycle, Lifecycle::Quitting(_) | Lifecycle::Gone);
        let tiling_on = self.tiling().is_on();
        let paused = self.layout_paused();
        let dark_mode = self.theme.is_dark().unwrap_or(true);
        let key = CoversKey {
            started,
            quitting,
            tiling_on,
            paused,
            park_rev: self.park_table.revision(),
            displays_rev: self.covers_displays_rev,
            dark_mode,
        };
        if self.covers_key == Some(key) {
            return;
        }
        self.covers_key = Some(key);
        let desired = if !started || quitting || !tiling_on || paused {
            Vec::new()
        } else {
            let mut pairs: Vec<(&DisplayInfo, &parking::ParkedPlacement)> = Vec::new();
            for (wid, placement) in self.park_table.active_placements() {
                let disp = self
                    .park_table
                    .park_display(wid)
                    .and_then(|u| self.displays.display(u))
                    .or_else(|| self.virtual_ws.workspace_of(wid).and_then(|ws| self.workspace_display(ws)))
                    .or_else(|| self.displays.main_or_first());
                if let Some(d) = disp
                    && !self.display_suspended(&d.uuid)
                {
                    pairs.push((d, placement));
                }
            }
            parking::active_cover_rects(&pairs)
                .into_iter()
                .map(|((display, corner), frame)| {
                    let scale = self.displays.display(&display).map_or(2.0, |d| d.backing_scale);
                    CoverPlacement { display, corner, frame, scale, dark: dark_mode }
                })
                .collect()
        };
        if desired != self.covers {
            self.covers = desired.clone();
            fx.push(Effect::Covers(desired));
        }
    }
    pub(crate) fn rescue_offscreen_modals(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) {
        if !self.tiling().is_on() || self.layout_paused() || self.park_table.is_empty() {
            return;
        }
        if let Some(hint_pid) = self.coordinator.rescue_pid_hint {
            let has_parked_for_pid = self
                .park_table
                .active_placements()
                .any(|(wid, _)| self.coordinator.windows().get(wid).is_some_and(|w| w.pid == hint_pid));
            if !has_parked_for_pid {
                return;
            }
        }
        let parked_windows: BTreeSet<WindowId> = self.park_table.active_placements().map(|(id, _)| id).collect();
        if parked_windows.is_empty() {
            return;
        }
        let parked_pids: BTreeSet<Pid> =
            parked_windows.iter().filter_map(|&wid| self.coordinator.windows().get(wid).map(|w| w.pid)).collect();
        if parked_pids.is_empty() {
            return;
        }
        let active_display = self
            .displays
            .focused_display(os, &self.virtual_ws, FocusLookup::Window(self.focus.last_focused()))
            .or_else(|| self.displays.main_or_first())
            .cloned();
        let Some(active_display) = active_display else { return };
        let Ok(listed) = os.window_list(ListScope::All) else { return };
        let rescued = self.modal_rescue.step(
            self.now,
            ModalRescueEvent::Scan {
                displays: self.displays.displays(),
                active_display: &active_display,
                parked_pids: &parked_pids,
                parked_windows: &parked_windows,
                listed: &listed,
            },
        );
        for (pid, window, pt) in rescued {
            if !os.is_rescuable_modal(pid, window) {
                continue;
            }
            let id = RequestId(self.tokens.issue());
            self.req(Owner::Coordinator, Request::Ax(AxRequest { id, pid, window, op: AxOp::SetPosition(pt) }), fx);
            fx.push(Effect::Log(LogLine::stamped(
                Level::Info,
                format!("modal-rescue: moved off-screen modal {window} of pid {pid} to ({:.0}, {:.0})", pt.x, pt.y),
            )));
        }
    }
}

pub(crate) fn clamp_to_display(frame: Rect, vis: Rect) -> Rect {
    let x = frame.min_x().clamp(vis.min_x(), (vis.max_x() - frame.width()).max(vis.min_x()));
    let y = frame.min_y().clamp(vis.min_y(), (vis.max_y() - frame.height()).max(vis.min_y()));
    Rect::new(x, y, frame.width(), frame.height())
}

/// Returns `frame` unchanged when it is non-null and intersects `display.frame`,
/// otherwise clamps it into `display.visible_area`.
pub(crate) fn clamp_into_display(frame: Rect, display: &DisplayInfo) -> Rect {
    if !frame.is_null() && !frame.intersection(display.frame).is_empty() {
        frame
    } else {
        clamp_to_display(frame, display.visible_area)
    }
}

/// Resolves an unpark target frame on `display`.
///
/// A valid `saved` pre-park frame is preserved if it intersects `display.frame` and
/// clamped otherwise; when no valid saved frame exists, `fallback` (which may sit at
/// a parked corner with a 2 pt sliver intersecting `display.frame`) is always clamped
/// fully into `display.visible_area`.
pub(crate) fn restore_frame_on_display(saved: Option<Rect>, fallback: Rect, display: &DisplayInfo) -> Rect {
    match saved.filter(|r| !r.is_null()) {
        Some(saved) => clamp_into_display(saved, display),
        None => clamp_to_display(fallback, display.visible_area),
    }
}

#[cfg(test)]
#[cfg(feature = "sim")]
mod tests {
    use crate::parking::ParkState;
    use crate::sim::{Driver, Op, WorldConfig};
    use gary_wm_config::WorkspaceNumber;
    use gary_wm_types::Rect;
    use std::time::Duration;

    fn settle_for(d: &mut Driver, ms: u64) {
        let until = d.world.now.saturating_add(Duration::from_millis(ms));
        while d.world.now < until && d.deliver() {
            assert_eq!(d.wm.check_invariants(), Ok(()));
        }
    }

    #[test]
    fn unparking_floating_window_without_pre_park_frame_clamps_fully_on_screen() {
        let mut d = Driver::new(WorldConfig::default());
        d.world.apply(Op::WriteConfig("workspaces = 2\n[animations]\nenabled = false\n".into()));
        d.world.apply(Op::GrantAccessibility);
        d.world.apply(Op::LaunchApp(Some("com.example.float".into())));
        d.world.apply(Op::OpenWindow(0, Rect::new(100.0, 100.0, 500.0, 400.0)));
        d.launch();
        settle_for(&mut d, 600);
        let wid = *d.world.window_ids_sorted().first().expect("window id");

        let _ = d.command("layout floating");
        settle_for(&mut d, 200);
        let _ = d.command("workspace 2");
        settle_for(&mut d, 400);
        assert!(d.wm.park_table.is_parked_or_settling(wid));

        // Simulate missing pre_park_frames while the window sits at its 2 pt parked corner sliver.
        d.wm.pre_park_frames.remove(&wid);
        let disp = d.wm.displays.displays().first().expect("primary display").clone();
        let parked_frame = d.wm.coordinator.windows().get(wid).expect("tracked window").frame;
        assert!(!parked_frame.intersection(disp.frame).is_empty(), "parked sliver intersects display");

        let _ = d.command("workspace 1");
        settle_for(&mut d, 400);
        assert!(!d.wm.park_table.is_parked_or_settling(wid));
        let restored = d.wm.coordinator.windows().get(wid).expect("tracked window").frame;
        assert!(
            restored.min_x() >= disp.visible_area.min_x() - 1.0
                && restored.max_x() <= disp.visible_area.max_x() + 1.0
                && restored.min_y() >= disp.visible_area.min_y() - 1.0
                && restored.max_y() <= disp.visible_area.max_y() + 1.0,
            "restored frame {restored:?} must be clamped fully inside visible_area {:?}",
            disp.visible_area
        );
        assert_eq!(d.wm.check_invariants(), Ok(()));
    }

    #[test]
    fn switching_workspace_mid_animation_stops_anim_and_never_fights_parking() {
        let mut d = Driver::new(WorldConfig {
            displays: vec![Rect::new(0.0, 0.0, 1512.0, 982.0)],
            trusted: true,
            ..WorldConfig::default()
        });
        d.world.apply(Op::WriteConfig("workspaces = 3\n[animations]\nenabled = true\n".into()));
        d.world.apply(Op::LaunchApp(Some("com.mitchellh.ghostty".into())));
        d.launch();
        settle_for(&mut d, 600);

        let _ = d.command("workspace 2");
        settle_for(&mut d, 80);
        d.world.apply(Op::OpenWindow(0, Rect::new(120.0, 120.0, 600.0, 400.0)));
        settle_for(&mut d, 50);
        d.world.apply(Op::OpenWindow(0, Rect::new(120.0, 120.0, 600.0, 400.0)));
        settle_for(&mut d, 50);
        let ids = d.world.window_ids_sorted();
        let (w0, w1) = (ids[0], ids[1]);

        let _ = d.command(&format!("move-window-to-workspace --window-id {} 1", w0.get()));
        settle_for(&mut d, 80);
        let _ = d.command("workspace 1");
        settle_for(&mut d, 600);

        assert_eq!(d.wm.virtual_ws.workspace_of(w1), Some(WorkspaceNumber::new(2).expect("ws 2")));
        assert!(d.wm.park_table.is_parked_or_settling(w1));
        assert!(!d.wm.park_table.is_exempt(w1));
        assert!(!d.logs.iter().any(|l| l.message.contains("resisted parking")));
        assert_eq!(d.wm.check_invariants(), Ok(()));
    }

    #[test]
    fn rehoming_floating_window_restores_frame_on_screen() {
        let mut d = Driver::new(WorldConfig {
            displays: vec![Rect::new(0.0, 0.0, 1512.0, 982.0)],
            trusted: true,
            ..WorldConfig::default()
        });
        d.world.apply(Op::WriteConfig("workspaces = 2\n[animations]\nenabled = false\n".into()));
        d.world.apply(Op::LaunchApp(Some("com.example.float".into())));
        d.world.apply(Op::OpenWindow(0, Rect::new(100.0, 100.0, 500.0, 400.0)));
        d.launch();
        settle_for(&mut d, 600);
        let wid = *d.world.window_ids_sorted().first().expect("window id");

        let _ = d.command("layout floating");
        settle_for(&mut d, 200);
        let _ = d.command("workspace 2");
        settle_for(&mut d, 400);
        assert!(d.wm.park_table.is_parked_or_settling(wid));

        // Simulate 3 fight-back observations so ParkTable emits RehomeToVisible while
        // the window sits at the parked corner.
        let disp = d.wm.displays.displays().first().expect("primary display").clone();
        let on_screen = Rect::new(100.0, 100.0, 500.0, 400.0);
        for strike in 0..crate::parking::REPARK_ATTEMPT_LIMIT {
            d.world.apply(Op::Advance(Duration::from_secs(3)));
            if strike + 1 == crate::parking::REPARK_ATTEMPT_LIMIT {
                // Keep raw frame at the parked corner right as the 3rd strike fires so
                // rehome_resisting_window must actively restore the floating window on-screen.
                let mut fx = Vec::new();
                d.wm.park_observed_frame(wid, on_screen, &d.world, &mut fx);
                for e in &fx {
                    d.world.perform(e);
                }
            } else {
                d.world.apply(Op::MoveWindow(0, on_screen));
            }
            settle_for(&mut d, 200);
        }

        assert_eq!(d.wm.virtual_ws.workspace_of(wid), Some(WorkspaceNumber::new(2).expect("ws 2")));
        let restored = d.wm.coordinator.windows().get(wid).expect("tracked window").frame;
        let inter = restored.intersection(disp.visible_area);
        assert!(
            inter.width() > 100.0 && inter.height() > 100.0,
            "rehomed floating window must be restored on-screen, got {restored:?}"
        );
        assert_eq!(d.wm.check_invariants(), Ok(()));
    }

    #[test]
    fn stalled_unpark_recovers_automatically_on_tiler_scan_after_app_unfreezes() {
        let mut d = Driver::new(WorldConfig {
            displays: vec![Rect::new(0.0, 0.0, 1512.0, 982.0)],
            trusted: true,
            ..WorldConfig::default()
        });
        d.world.apply(Op::WriteConfig("workspaces = 2\n[animations]\nenabled = false\n".into()));
        d.world.apply(Op::LaunchApp(Some("com.example.slow".into())));
        d.world.apply(Op::OpenWindow(0, Rect::new(100.0, 100.0, 500.0, 400.0)));
        d.launch();
        settle_for(&mut d, 600);
        let wid = *d.world.window_ids_sorted().first().expect("window id");

        let _ = d.command("workspace 2");
        settle_for(&mut d, 400);
        assert!(d.wm.park_table.is_parked_or_settling(wid));

        d.world.apply(Op::Inject(crate::sim::Fault::AppAx(0, crate::sim::AxMode::TimesOut)));
        let _ = d.command("workspace 1");
        settle_for(&mut d, 5000);
        assert!(d.wm.park_table.is_restore_stalled(wid));

        // App recovers; the next periodic 5 s TilerScan rescues the window automatically.
        d.world.apply(Op::Inject(crate::sim::Fault::AppAx(0, crate::sim::AxMode::Responsive)));
        settle_for(&mut d, 5500);
        assert_eq!(d.wm.park_table.state(wid), None);
        let disp = d.wm.displays.displays().first().expect("primary display").clone();
        let frame = d.wm.coordinator.windows().get(wid).expect("tracked window").frame;
        assert!(frame.intersection(disp.visible_area).width() > 100.0, "expected rescued frame, got {frame:?}");
        assert_eq!(d.wm.check_invariants(), Ok(()));
    }

    #[test]
    fn pause_cancels_restore_retry_timers_and_resume_restores() {
        let mut d = Driver::new(WorldConfig::default());
        d.world.apply(Op::WriteConfig("workspaces = 2\n[animations]\nenabled = false\n".into()));
        d.world.apply(Op::GrantAccessibility);
        d.world.apply(Op::LaunchApp(Some("com.example.pause".into())));
        d.world.apply(Op::OpenWindow(0, Rect::new(100.0, 100.0, 500.0, 400.0)));
        d.launch();
        settle_for(&mut d, 600);
        let wid = *d.world.window_ids_sorted().first().expect("window id");

        let _ = d.command("workspace 2");
        settle_for(&mut d, 400);
        d.world.apply(Op::Inject(crate::sim::Fault::AppAx(0, crate::sim::AxMode::Hangs)));
        let _ = d.command("workspace 1");
        settle_for(&mut d, 200);
        assert!(d.wm.park_table.has_any_restore_timers());

        d.world.apply(Op::MissionControl(true));
        settle_for(&mut d, 200);
        assert!(!d.wm.park_table.has_any_restore_timers(), "pause must cancel all ParkRestoreRetry timers");
        assert_eq!(d.wm.check_invariants(), Ok(()));

        d.world.apply(Op::Inject(crate::sim::Fault::AppAx(0, crate::sim::AxMode::Responsive)));
        d.world.apply(Op::MissionControl(false));
        settle_for(&mut d, 1000);
        assert_eq!(d.wm.park_table.state(wid), None);
        assert_eq!(d.wm.check_invariants(), Ok(()));
    }

    #[test]
    fn stalled_restore_refreshes_target_when_workspace_layout_changes() {
        let mut d = Driver::new(WorldConfig {
            displays: vec![Rect::new(0.0, 0.0, 1512.0, 982.0)],
            trusted: true,
            ..WorldConfig::default()
        });
        d.world.apply(Op::WriteConfig("workspaces = 2\n[animations]\nenabled = false\n".into()));
        d.world.apply(Op::LaunchApp(Some("com.example.slow".into())));
        d.world.apply(Op::LaunchApp(Some("com.example.fast".into())));
        d.world.apply(Op::OpenWindow(0, Rect::new(100.0, 100.0, 500.0, 400.0)));
        d.launch();
        settle_for(&mut d, 600);
        let w0 = d.world.window_ids_sorted()[0];

        let _ = d.command("workspace 2");
        settle_for(&mut d, 400);
        assert!(d.wm.park_table.is_parked_or_settling(w0));

        // App 0 times out during unpark so w0 enters RestoreStalled with full-width target.
        d.world.apply(Op::Inject(crate::sim::Fault::AppAx(0, crate::sim::AxMode::TimesOut)));
        let _ = d.command("workspace 1");
        settle_for(&mut d, 5000);
        assert!(d.wm.park_table.is_restore_stalled(w0));

        // Open a second window from responsive App 1 on WS 1 so w0's tiled target shrinks to half width.
        d.world.apply(Op::OpenWindow(1, Rect::new(200.0, 200.0, 500.0, 400.0)));
        settle_for(&mut d, 500);

        // App 0 recovers; TilerScan must refresh RestoreStalled.target so arrival confirms cleanly.
        d.world.apply(Op::Inject(crate::sim::Fault::AppAx(0, crate::sim::AxMode::Responsive)));
        settle_for(&mut d, 5500);
        assert_eq!(d.wm.park_table.state(w0), None);
        assert_eq!(d.wm.check_invariants(), Ok(()));
    }

    #[test]
    fn sticky_window_in_restoring_recovers_after_pause_resume() {
        let mut d = Driver::new(WorldConfig {
            displays: vec![Rect::new(0.0, 0.0, 1512.0, 982.0)],
            trusted: true,
            ..WorldConfig::default()
        });
        d.world.apply(Op::WriteConfig("workspaces = 2\n[animations]\nenabled = false\n".into()));
        d.world.apply(Op::LaunchApp(Some("com.example.sticky".into())));
        d.world.apply(Op::OpenWindow(0, Rect::new(100.0, 100.0, 500.0, 400.0)));
        d.launch();
        settle_for(&mut d, 600);
        let wid = d.world.window_ids_sorted()[0];

        let _ = d.command("workspace 2");
        settle_for(&mut d, 400);
        assert!(d.wm.park_table.is_parked_or_settling(wid));

        // Window turns sticky while on hidden WS 1 as app hangs -> enters Restoring.
        d.world.apply(Op::Inject(crate::sim::Fault::AppAx(0, crate::sim::AxMode::Hangs)));
        d.world.sticky_windows.insert(wid);
        let _ = d.command("retile");
        settle_for(&mut d, 200);
        assert!(matches!(d.wm.park_table.state(wid), Some(ParkState::Restoring { .. })));

        // Mission Control opens -> cancels restore retry timer.
        d.world.apply(Op::MissionControl(true));
        settle_for(&mut d, 200);
        assert!(!d.wm.park_table.has_any_restore_timers());

        // App recovers and Mission Control closes -> sticky window on hidden WS 1 must unpark cleanly.
        d.world.apply(Op::Inject(crate::sim::Fault::AppAx(0, crate::sim::AxMode::Responsive)));
        d.world.apply(Op::MissionControl(false));
        settle_for(&mut d, 1000);
        assert_eq!(d.wm.park_table.state(wid), None);
        let disp = d.wm.displays.displays().first().expect("primary display").clone();
        let frame = d.wm.coordinator.windows().get(wid).expect("tracked window").frame;
        assert!(frame.intersection(disp.visible_area).width() > 100.0, "sticky window must be on-screen: {frame:?}");
        assert_eq!(d.wm.check_invariants(), Ok(()));
    }
}
