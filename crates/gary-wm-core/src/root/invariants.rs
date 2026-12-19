use super::{Blocker, Owner, Phase, ReplyTo, Wm};
use crate::borders::BorderWindow;
use crate::chk;
use crate::coordinator::{DragState, OverviewState, Tile, Tracked};
use crate::effect::PlaceholderView;
use crate::event::Event;
use crate::focus::Check;
use crate::hooks::{TRIGGER_CHAIN_LIMIT, TRIGGER_STEP_LIMIT};
use crate::invariant::InvariantViolation;
use crate::lifecycle::{Enablement, Lifecycle, Onboarding, Since, Started};
use crate::parking::ParkState;
use crate::ports::BorderHandle;
use crate::power::SleepWakePhase;
use crate::recovery::{Mode, Phase as RecPhase, Restore};
use crate::ui::tilers_named;
use gary_wm_frames::WriteState;
use gary_wm_types::WindowId;
use std::collections::BTreeSet;

const S: &str = "Wm";

enum UniqueBuf<T: Copy + Ord, const N: usize> {
    Stack { buf: [T; N], len: usize },
    Heap(Vec<T>),
}

impl<T: Copy + Ord, const N: usize> UniqueBuf<T, N> {
    const fn new(seed: T) -> Self {
        Self::Stack { buf: [seed; N], len: 0 }
    }
    fn push(&mut self, value: T) {
        match self {
            Self::Stack { buf, len } => {
                if let Some(slot) = buf.get_mut(*len) {
                    *slot = value;
                    *len += 1;
                } else {
                    let mut v = Vec::with_capacity(N * 2);
                    v.extend_from_slice(buf);
                    v.push(value);
                    *self = Self::Heap(v);
                }
            }
            Self::Heap(v) => v.push(value),
        }
    }
    fn all_unique(&mut self) -> bool {
        let slice: &mut [T] = match self {
            Self::Stack { buf, len } => buf.get_mut(..*len).unwrap_or_default(),
            Self::Heap(v) => v.as_mut_slice(),
        };
        if slice.len() <= 1 {
            return true;
        }
        slice.sort_unstable();
        slice.iter().zip(slice.iter().skip(1)).all(|(a, b)| a < b)
    }
}

enum SmallUnique<T: Copy + Ord, const N: usize> {
    Small { buf: [T; N], len: usize },
    Large(BTreeSet<T>),
}

impl<T: Copy + Ord, const N: usize> SmallUnique<T, N> {
    const fn new(seed: T) -> Self {
        Self::Small { buf: [seed; N], len: 0 }
    }
    fn insert(&mut self, value: T) -> bool {
        match self {
            Self::Small { buf, len } => {
                if buf.get(..*len).is_some_and(|used| used.contains(&value)) {
                    return false;
                }
                if let Some(slot) = buf.get_mut(*len) {
                    *slot = value;
                    *len += 1;
                    return true;
                }
                let mut set: BTreeSet<T> = buf.iter().copied().collect();
                let inserted = set.insert(value);
                *self = Self::Large(set);
                inserted
            }
            Self::Large(set) => set.insert(value),
        }
    }
}

impl Wm {
    pub fn chain_timers(&self) -> Vec<crate::timer::TimerId> {
        self.chain.timers.keys().copied().collect()
    }
    pub fn check_invariants(&self) -> Result<(), InvariantViolation> {
        self.tokens.check_invariants()?;
        self.hotkeys.check_invariants()?;
        self.swipe.check_invariants()?;
        self.swipe_transition.check_invariants()?;
        self.theme.check_invariants()?;
        self.virtual_ws.check_invariants()?;
        self.park_table.check_invariants()?;
        self.modal_rescue.check_invariants()?;
        self.close_watch.check_invariants(&self.tokens)?;
        self.sleep_wake.check_invariants()?;
        self.logout_guard.check_invariants()?;
        self.frames.gate.check_invariants().map_err(|e| InvariantViolation::new(S, e.to_string()))?;
        self.frames.latest.check_invariants().map_err(|e| InvariantViolation::new(S, e.to_string()))?;
        if let Phase::Busy { queued, .. } = &self.phase {
            chk!(queued.iter().zip(queued.iter().skip(1)).all(|(a, b)| a.now <= b.now), S, "queue");
        }
        let bits = |r: gary_wm_types::Rect| [r.origin.x, r.origin.y, r.size.width, r.size.height].map(f64::to_bits);
        chk!(
            self.frames.gate.state() == self.desired_write_state()
                && self.frames.timeout >= 1.0
                && self.frames.in_flight.values().all(|p| {
                    p.jobs.iter().all(|j| {
                        p.pids.get(&j.id) == Some(&j.pid)
                            && p.layout.frames.get(&j.id).is_some_and(|f| bits(*f) == bits(j.frame))
                    }) && p.gone.iter().all(|g| p.jobs.iter().any(|j| j.id == *g))
                })
                && self.frames.running.as_ref().is_none_or(|r| {
                    !(r.entries.is_empty() && r.finishes.is_empty())
                        && r.entries.values().all(|e| r.finishes.contains_key(&e.key))
                        && r.finishes.iter().all(|(ws, f)| f.workspace == *ws)
                }),
            S,
            "frames"
        );
        let r = &self.recovery;
        let rec_run = |run: &crate::recovery::Run| {
            run.problems.len() <= run.total
                && run.results.keys().all(|id| run.live.iter().any(|e| e.window() == Some(*id)))
        };
        chk!(
            r.entries.iter().all(|(id, e)| id.get() == e.id)
                && r.carried.iter().all(|id| r.entries.contains_key(id))
                && r.pending_writes.iter().all(|id| self.requests.get(id) == Some(&Owner::Recovery))
                && (matches!(r.phase, RecPhase::Started(_))
                    || (r.entries.is_empty() && r.carried.is_empty() && r.save.is_none()))
                && (matches!(r.phase, RecPhase::LoadingForRestore { .. })
                    == matches!(r.restore, Restore::AwaitingJournal))
                && match &r.restore {
                    Restore::Writing { run, .. } => rec_run(run),
                    Restore::Idle | Restore::AwaitingJournal | Restore::Finished(_) => true,
                },
            S,
            "recovery"
        );
        let table = &self.coordinator.table;
        for (&ws_num, ws) in &self.coordinator.workspaces {
            ws.check_invariants().map_err(|e| InvariantViolation::new(S, format!("{ws_num}: {e}")))?;
            ws.try_for_each_window(|id| {
                chk!(
                    self.virtual_ws.workspace_of(id) == Some(ws_num)
                        && matches!(self.coordinator.tracked.get(&id), Some(Tracked::Tiling(Tile::Tiled { workspace: w, .. })) if *w == ws_num),
                    S,
                    "tree"
                );
                Ok(())
            })?;
        }
        let mut reqs: SmallUnique<u64, 8> = SmallUnique::new(0);
        chk!(
            table.settling.keys().all(|id| table.windows.contains_key(id))
                && table.windows.iter().all(|(&id, w)| w.id == id && table.seeded.is_none_or(|(_, own)| w.pid != own))
                && table.windows.keys().eq(table.watched.iter())
                && self.coordinator.tracked.keys().all(|id| table.contains(*id))
                && self.pre_park_frames.keys().all(|id| table.contains(*id))
                && self.park_table.tracked_windows().all(|id| table.contains(id))
                && self
                    .park_displays
                    .keys()
                    .all(|id| table.contains(*id) && self.park_table.is_parked_or_settling(*id))
                && self.park_restore_timers.iter().all(|(&wid, &tok)| {
                    self.tokens.issued(tok) && matches!(self.park_table.state(wid), Some(ParkState::Restoring { .. }))
                })
                && (!self.layout_paused() || self.park_restore_timers.is_empty())
                && match self.coordinator.overview {
                    OverviewState::Settling(tok) => self.tokens.issued(tok),
                    OverviewState::Closed | OverviewState::Open => true,
                }
                && self.virtual_ws.managed_windows().all(|id| table.contains(id))
                && self.coordinator.tracked.iter().all(|(&id, t)| match t {
                    Tracked::Tiling(Tile::Tiled { workspace, departing, .. }) => {
                        self.coordinator
                            .workspaces
                            .get(workspace)
                            .is_some_and(|ws| ws.layout_ref().frames.contains_key(&id))
                            && departing.is_none_or(|d| d.settle_cycles >= 1)
                    }
                    Tracked::Tiling(Tile::Held { host, settle_cycles, .. }) => *host != id && *settle_cycles >= 1,
                    Tracked::Classifying { request, .. } => reqs.insert(request.0.get()),
                    _ => true,
                })
                && self.classifier.pending.keys().all(|t| self.tokens.issued(*t)),
            S,
            "coordinator"
        );
        if let Some(a) = &self.borders.active {
            let mut cr: SmallUnique<u64, 8> = SmallUnique::new(0);
            let mut hs: UniqueBuf<BorderHandle, 64> = UniqueBuf::new(BorderHandle(0));
            let mut es: UniqueBuf<WindowId, 256> = UniqueBuf::new(WindowId::MAX);
            let borders_entries_ok = a.config == self.look()
                && a.pending.is_empty()
                && a.borders.iter().all(|(&id, b)| {
                    table.contains(id)
                        && match *b {
                            BorderWindow::Uncreated => true,
                            BorderWindow::Shown { scale, drawn, border, .. } => {
                                hs.push(border.handle);
                                es.push(border.window);
                                scale > 0.0
                                    && drawn.width > 0.0
                                    && table.get(id).is_some_and(|w| {
                                        w.document
                                            && self
                                                .virtual_ws
                                                .workspace_of(id)
                                                .is_some_and(|ws| a.visible.contains(&ws))
                                            && !self.park_table.is_parked_or_settling(id)
                                            && !self.coordinator.overview_active()
                                            && !self.close_watch.is_border_suppressed(id)
                                    })
                            }
                            BorderWindow::Hidden { scale, border, .. } => {
                                hs.push(border.handle);
                                es.push(border.window);
                                scale > 0.0
                            }
                            BorderWindow::Creating { scale, request } => {
                                scale > 0.0 && cr.insert(request.0.get()) && !self.borders.orphans.contains(&request)
                            }
                            BorderWindow::Failed { scale } => scale > 0.0,
                        }
                });
            chk!(borders_entries_ok && hs.all_unique() && es.all_unique(), S, "borders");
        }
        self.follower.check_invariants(self.now, &self.tokens)?;
        self.direct.check_invariants(self.now)?;
        let bad_depth = self
            .chain
            .requests
            .values()
            .chain(self.chain.timers.values())
            .chain(self.chain.focus.iter().map(|(_, d)| d))
            .any(|&d| d == 0 || d > TRIGGER_CHAIN_LIMIT);
        chk!(
            self.focus.refocus.as_ref().is_none_or(|(r, c)| {
                r.leaving.id.is_some()
                    && r.leaving.workspace.is_some()
                    && !matches!(c, Check::Release(w, _) if r.leaving.id != Some(*w))
            }) && match &self.drag.state {
                DragState::Idle => true,
                DragState::Active { window, placeholders, polls, .. } => {
                    !polls.is_empty()
                        && self.tiling().is_on()
                        && !self.coordinator.overview_active()
                        && !self.sleep_wake.is_layout_suspended()
                        && self.coordinator.workspace_of(*window).is_some()
                        && self.virtual_ws.is_window_visible(*window)
                        && !self.park_table.is_parked_or_settling(*window)
                        && !matches!(placeholders, PlaceholderView::Shown { below, .. } if below != window)
                }
            } && (self.ui.started() || self.ui.scan.is_none())
                && self.ui.started() == self.ui.shown.is_some()
                && (self.ui.other_tilers.is_empty() || tilers_named(&self.ui.other_tilers) == self.ui.other_tilers)
                && self.ui.actions.as_ref().is_none_or(|a| a.keys().all(|id| id.0 <= self.ui.last_item))
                && self.ui.timers.is_none_or(|(a, b)| a != b)
                && self.hooks.0.as_ref().is_none_or(|s| !(s.focus.is_some() && s.focus == s.display_focus))
                && self.chain.runs <= TRIGGER_STEP_LIMIT
                && !bad_depth,
            S,
            "subsystems"
        );
        let reload_id = match &self.phase {
            Phase::Busy { blocker: Blocker::Reload { request, .. }, .. } => Some(*request),
            _ => None,
        };
        let title_query = match &self.phase {
            Phase::Busy { blocker: Blocker::CommandRun { titles, .. }, .. } => Some(titles),
            _ => None,
        };
        chk!(
            title_query.is_none_or(|titles| {
                titles.check_invariants() && titles.pending.keys().all(|id| !self.commands.spawns.contains(id))
            }),
            S,
            "cmds"
        );
        let started = matches!(self.lifecycle, Lifecycle::Running | Lifecycle::Quitting(Started::Yes));
        let pre = matches!(self.lifecycle, Lifecycle::Launching | Lifecycle::AwaitingTrust { .. });
        chk!(self.frames.latest.newest().keys().all(|&id| table.contains(id)), S, "root: frames_known.latest");
        chk!(self.frames.recovery.keys().all(|&id| table.contains(id)), S, "root: frames_known.recovery");
        chk!(self.frames.unreadable.iter().all(|&id| table.contains(id)), S, "root: frames_known.unreadable");
        chk!(self.frames.skipped.iter().all(|&id| table.contains(id)), S, "root: frames_known.skipped");
        chk!(self.frames.learned.keys().all(|&id| table.contains(id)), S, "root: frames_known.learned");
        chk!(self.frames.landed.keys().all(|&id| table.contains(id)), S, "root: frames_known.landed");
        chk!(
            self.frames.running.as_ref().is_none_or(|r| r.entries.keys().all(|&id| table.contains(id))),
            S,
            "root: frames_known.running_entries"
        );
        chk!(
            self.frames.running.as_ref().is_none_or(|r| {
                r.finishes.values().all(|f| {
                    f.layout.order.iter().all(|&id| table.contains(id)) && f.pids.keys().all(|&id| table.contains(id))
                })
            }),
            S,
            "root: frames_known.running_finishes"
        );
        let displays_match = self.displays.displays().iter().all(|d| self.virtual_ws.displays().contains_key(&d.uuid))
            && self.virtual_ws.displays().keys().all(|u| self.displays.displays().iter().any(|d| d.uuid == *u));
        chk!(
            matches!(self.phase, Phase::Busy { blocker: Blocker::Restore { .. }, .. }) == r.is_restoring(),
            S,
            "root: restore_phase"
        );
        chk!(self.outbox.is_empty(), S, "root: outbox_empty");
        chk!(!self.in_command, S, "root: not_in_command");
        chk!(self.lines.is_empty() || self.phase.is_busy() || !self.lifecycle.takes_commands(), S, "root: lines");
        chk!(self.focus.minimized.iter().all(|id| table.contains(*id)), S, "root: focus_minimized");
        chk!(self.close_watch.windows().all(|id| table.contains(id)), S, "root: close_watch_known");
        chk!(
            self.close_watch.is_idle()
                || (matches!(self.lifecycle, Lifecycle::Running)
                    && self.enablement.is_enabled()
                    && !self.layout_paused()),
            S,
            "root: close_watch_running"
        );
        chk!(
            r.mode() != Some(Mode::Recording)
                || self.logout_guard.is_burst_active(self.now)
                || r.entries.keys().all(|id| table.contains(*id)),
            S,
            "root: recovery_entries"
        );
        chk!(self.chain.requests.keys().all(|id| self.requests.contains_key(id)), S, "root: chain_requests");
        chk!(
            self.chain.focus.is_none_or(|(w, _)| self.focus.claimed(self.now) == Some(w) && table.contains(w)),
            S,
            "root: chain_focus"
        );
        chk!(self.wake_poll.is_none_or(|t| self.tokens.issued(t)), S, "root: wake_poll_token");
        chk!(
            self.swipe_timeout.is_none_or(|t| self.tokens.issued(t) && !self.swipe.is_idle()),
            S,
            "root: swipe_timeout"
        );
        chk!(
            self.swipe_transition_timeout.is_none_or(|t| self.tokens.issued(t) && !self.swipe_transition.is_idle()),
            S,
            "root: swipe_transition_timeout"
        );
        chk!(
            (matches!(self.lifecycle, Lifecycle::Running)
                && self.wake_poll.is_some() == matches!(self.sleep_wake.phase(), SleepWakePhase::SettlingWake { .. }))
                || (!matches!(self.lifecycle, Lifecycle::Running) && self.wake_poll.is_none()),
            S,
            "root: wake_poll_phase"
        );
        chk!(self.enablement.is_enabled() || self.frames.running.is_none(), S, "root: running_when_disabled");
        chk!(
            r.restore_pass().and_then(|p| self.frames.in_flight.get(&p)).is_none_or(|p| {
                self.frames.gate.permit() == Some(p.permit) && self.frames.gate.state() == WriteState::Restoration
            }),
            S,
            "root: restore_gate"
        );
        chk!(
            !matches!(self.lifecycle, Lifecycle::Quitting(_) | Lifecycle::Gone)
                && self.tiling().is_on()
                && !self.coordinator.overview_active()
                && !self.sleep_wake.is_layout_suspended()
                || self.covers.is_empty(),
            S,
            "root: covers_paused"
        );
        chk!(!started || (self.ui.started() && displays_match), S, "root: started_displays");
        chk!(
            !pre || (!self.ui.started()
                && table.is_empty()
                && self.coordinator.workspaces.is_empty()
                && r.mode().is_none()
                && !r.is_restoring()),
            S,
            "root: pre_launch"
        );
        chk!(
            match self.lifecycle {
                Lifecycle::Launching =>
                    self.onboarding == Onboarding::Closed
                        && self.enablement == Enablement::Enabled(Since::Launch)
                        && !self.phase.is_busy(),
                Lifecycle::Gone =>
                    !self.phase.is_busy()
                        && !self.enablement.is_enabled()
                        && self.onboarding == Onboarding::Closed
                        && !r.is_restoring(),
                Lifecycle::Quitting(_) => !self.enablement.is_enabled(),
                Lifecycle::AwaitingTrust { .. } =>
                    matches!(self.enablement, Enablement::Enabled(Since::Launch) | Enablement::Disabled),
                Lifecycle::Starting => false,
                Lifecycle::Running => true,
            },
            S,
            "root"
        );
        chk!(
            self.requests.iter().all(|(&id, &owner)| {
                let live = match owner {
                    Owner::Reload => reload_id == Some(id),
                    _ => true,
                };
                let cmd_owns = self.commands.owns_spawn(id) || title_query.is_some_and(|t| t.owns_request(id));
                self.tokens.issued(id.0)
                    && live
                    && (!self.coordinator.owns_request(id) || owner == Owner::Coordinator)
                    && (!self.focus.owns_request(id) || owner == Owner::Focus)
                    && (!cmd_owns || owner == Owner::Commands)
            }) && reload_id.is_none_or(|id| self.requests.get(&id) == Some(&Owner::Reload))
                && self.frames.in_flight.keys().all(|id| self.requests.get(id) == Some(&Owner::Frames))
                && self.focus.requests.iter().all(|id| self.requests.get(id) == Some(&Owner::Focus)),
            S,
            "requests"
        );
        if let Phase::Busy { blocker, queued, replies } = &self.phase {
            let cmd = |to: &ReplyTo| match to {
                ReplyTo::Command(id) => Some(*id),
                _ => None,
            };
            let mut ids: Vec<_> = blocker
                .reply_to()
                .into_iter()
                .filter_map(cmd)
                .chain(
                    queued.iter().filter_map(|i| if let Event::Command { id, .. } = i.event { Some(id) } else { None }),
                )
                .chain(replies.iter().filter_map(|(to, _)| cmd(to)))
                .collect();
            let all = ids.len();
            ids.sort_unstable();
            ids.dedup();
            chk!(
                ids.len() == all
                    && (ids.is_empty() || !matches!(self.lifecycle, Lifecycle::Launching | Lifecycle::Gone)),
                S,
                "replies"
            );
        }
        Ok(())
    }
}
