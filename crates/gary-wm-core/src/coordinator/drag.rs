use super::FlushMode;
use crate::effect::{Effect, PlaceholderView, arm_timer, cancel_timer};
use crate::ports::Observe;
use crate::root::Wm;
use crate::timer::{TimerId, TimerKind, Token};
use gary_wm_layout::Layout;
use gary_wm_types::{Direction, Point, Rect, WindowId};
use std::collections::BTreeSet;
use std::time::Duration;

const DRAG_POLL: Duration = Duration::from_millis(50);

/// Drag tracking state machine.
/// Transitions: `Idle` -> `Active` (on pointer-down frame change while enabled and out of Overview) -> `Idle` (on drop, cancel, remove, float, or disable).
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) enum DragState {
    #[default]
    Idle,
    Active {
        window: WindowId,
        start: Rect,
        placeholders: PlaceholderView,
        polls: BTreeSet<Token>,
    },
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Drag {
    pub(crate) state: DragState,
}
impl Drag {
    pub const fn dragging(&self) -> Option<WindowId> {
        match self.state {
            DragState::Idle => None,
            DragState::Active { window, .. } => Some(window),
        }
    }
    pub const fn placeholders(&self) -> PlaceholderView {
        match self.state {
            DragState::Idle => PlaceholderView::Hidden,
            DragState::Active { placeholders, .. } => placeholders,
        }
    }
    pub fn poll_count(&self) -> usize {
        match &self.state {
            DragState::Idle => 0,
            DragState::Active { polls, .. } => polls.len(),
        }
    }
}

impl Wm {
    pub(crate) fn drag_frame_changed(&mut self, id: WindowId, os: &dyn Observe, fx: &mut Vec<Effect>) {
        if self.layout_paused() || self.park_table.is_parked_or_settling(id) || !self.virtual_ws.is_window_visible(id) {
            return;
        }
        match &self.drag.state {
            DragState::Active { window, .. } if *window == id => self.drag_follow(os, fx),
            DragState::Idle
                if self.enablement.is_enabled() && !self.frames.is_animating(id) && os.left_button_down() =>
            {
                let Some(tile) = self
                    .coordinator
                    .workspace_of(id)
                    .and_then(|k| self.coordinator.workspace(k))
                    .and_then(|w| w.layout_arc().frames.get(&id).copied())
                else {
                    return;
                };
                self.drag.state = DragState::Active {
                    window: id,
                    start: tile,
                    placeholders: PlaceholderView::Hidden,
                    polls: BTreeSet::new(),
                };
                self.drag_follow(os, fx);
                let t = arm_timer(&mut self.tokens, fx, TimerKind::DragPoll, DRAG_POLL);
                if let DragState::Active { polls, .. } = &mut self.drag.state {
                    polls.insert(t);
                }
            }
            DragState::Active { .. } | DragState::Idle => {}
        }
    }
    pub(crate) fn drag_timer(&mut self, id: TimerId, os: &dyn Observe, fx: &mut Vec<Effect>) {
        if id.kind != TimerKind::DragPoll {
            return;
        }
        let DragState::Active { polls, .. } = &mut self.drag.state else {
            return;
        };
        if !polls.remove(&id.token) {
            return;
        }
        if os.left_button_down() {
            self.drag_follow(os, fx);
            let t = arm_timer(&mut self.tokens, fx, TimerKind::DragPoll, DRAG_POLL);
            if let DragState::Active { polls, .. } = &mut self.drag.state {
                polls.insert(t);
            }
            return;
        }
        let Some((w, start)) = self.drag_stop(fx) else {
            return;
        };
        let Some(key) = self.coordinator.workspace_of(w) else { return };
        let (Some(ws), Some(win)) = (self.coordinator.workspace(key), self.coordinator.windows().get(w)) else {
            return;
        };
        let (frame, layout) = (win.frame, ws.layout_arc());
        let Some(&expected) = layout.frames.get(&w) else { return };
        if frame.is_close(start, 2.0) {
            if frame.is_close(expected, 2.0) {
                return;
            }
        } else if let Some(edges) = moved_edges(start, frame) {
            let _ = self.coordinator.edit(key, |ws| ws.resize_to(w, frame.size, &edges));
        } else if let Some(target) = drop_target(w, &layout, os.cursor()) {
            let _ = self.coordinator.edit(key, |ws| ws.swap(w, target));
        }
        self.coordinator.mark_flush(key, FlushMode::Animate);
    }
    pub(crate) fn drag_cancel(&mut self, fx: &mut Vec<Effect>) {
        let _ = self.drag_stop(fx);
    }
    fn drag_stop(&mut self, fx: &mut Vec<Effect>) -> Option<(WindowId, Rect)> {
        let DragState::Active { window, start, placeholders, polls } = std::mem::take(&mut self.drag.state) else {
            return None;
        };
        if placeholders != PlaceholderView::Hidden {
            fx.push(Effect::Placeholders(PlaceholderView::Hidden));
        }
        for token in polls {
            cancel_timer(fx, TimerKind::DragPoll, token);
        }
        Some((window, start))
    }
    fn drag_follow(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) {
        let DragState::Active { window: id, start, .. } = self.drag.state else {
            return;
        };
        let view = (|| {
            let ws = self.coordinator.workspace(self.coordinator.workspace_of(id)?)?;
            let win = self.coordinator.windows().get(id)?;
            let layout = ws.layout_arc();
            let home = *layout.frames.get(&id)?;
            if win.frame.is_close(start, 2.0)
                || moved_edges(start, win.frame).is_some()
                || !self.config.drag.placeholders
            {
                return None;
            }
            let target = drop_target(id, &layout, os.cursor()).and_then(|t| layout.frames.get(&t).copied());
            Some(PlaceholderView::Shown { home, target, below: id, radius: win.corner_radius })
        })()
        .unwrap_or(PlaceholderView::Hidden);
        if let DragState::Active { placeholders, .. } = &mut self.drag.state
            && *placeholders != view
        {
            *placeholders = view;
            fx.push(Effect::Placeholders(view));
        }
    }
}

fn drop_target(id: WindowId, layout: &Layout, pt: Point) -> Option<WindowId> {
    layout.order.iter().copied().find(|w| *w != id && layout.frames.get(w).is_some_and(|f| f.contains_point(pt)))
}

fn moved_edges(t: Rect, f: Rect) -> Option<BTreeSet<Direction>> {
    let mut edges = BTreeSet::new();
    for pair in [
        [(Direction::Left, t.min_x(), f.min_x()), (Direction::Right, t.max_x(), f.max_x())],
        [(Direction::Up, t.min_y(), f.min_y()), (Direction::Down, t.max_y(), f.max_y())],
    ] {
        let moved: Vec<_> = pair.into_iter().filter(|(_, a, b)| (b - a).abs() > 2.0).map(|(e, _, _)| e).collect();
        if moved.len() == 2 {
            return None;
        }
        edges.extend(moved);
    }
    (!edges.is_empty()).then_some(edges)
}
