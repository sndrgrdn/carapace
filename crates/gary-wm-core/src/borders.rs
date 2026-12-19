use crate::effect::{Effect, arm_timer, cancel_timer};
use crate::event::{CreatedBorder, SkyKind};
use crate::model::DisplayInfo;
use crate::ports::{BorderRequest, Observe, Request, RequestId};
use crate::root::{Owner, Wm};
use crate::timer::{TimerId, TimerKind, Token};
use crate::virtual_ws::VirtualWorkspaces;
use crate::windows::{Change, Window, WindowEvent};
use gary_wm_config::{Borders as BorderConfig, Color, Focus, WorkspaceNumber};
use gary_wm_types::{Rect, Size, WindowId};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

const REFOCUS_DELAY: Duration = Duration::from_millis(20);

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Look {
    pub size: Size,
    pub corner_radius: i32,
    pub color: Color,
    pub width: f64,
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BorderWindow {
    Uncreated,
    Creating { request: RequestId, scale: f64 },
    Failed { scale: f64 },
    Hidden { border: CreatedBorder, scale: f64, drawn: Option<Look> },
    Shown { border: CreatedBorder, scale: f64, drawn: Look },
}
impl BorderWindow {
    const fn scale(&self) -> f64 {
        match *self {
            Self::Uncreated => 0.0,
            Self::Creating { scale, .. }
            | Self::Failed { scale }
            | Self::Hidden { scale, .. }
            | Self::Shown { scale, .. } => scale,
        }
    }
    fn hide(&mut self, fx: &mut Vec<Effect>) {
        if let Self::Shown { border, scale, drawn } = *self {
            *self = Self::Hidden { border, scale, drawn: Some(drawn) };
            fx.push(Effect::Request(Request::Border(BorderRequest::Hide(border.handle))));
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Pending {
    pub(crate) refocus: bool,
    pub(crate) all: bool,
    pub(crate) ids: BTreeSet<WindowId>,
    pub(crate) moved: BTreeSet<WindowId>,
}
impl Pending {
    pub(crate) fn is_empty(&self) -> bool {
        !self.refocus && !self.all && self.ids.is_empty() && self.moved.is_empty()
    }
}
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Active {
    pub(crate) config: BorderConfig,
    pub(crate) borders: BTreeMap<WindowId, BorderWindow>,
    pub(crate) focused: Option<WindowId>,
    pub(crate) visible: BTreeSet<WorkspaceNumber>,
    pub(crate) pending: Pending,
    pub(crate) refocus: Option<Token>,
}
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Borders {
    pub(crate) active: Option<Box<Active>>,
    pub(crate) orphans: BTreeSet<RequestId>,
}
struct BorderSync<'a> {
    borders: &'a mut Borders,
    tokens: &'a mut crate::timer::Tokens,
    requests: &'a mut BTreeMap<RequestId, Owner>,
    overview: bool,
    animate_defer: bool,
    frames: &'a crate::frames::Frames,
    virtual_ws: &'a VirtualWorkspaces,
    park_table: &'a crate::parking::ParkTable,
    close_watch: &'a crate::close_watch::CloseWatch,
    displays: &'a [DisplayInfo],
}

macro_rules! sync_border {
    ($wm:ident, $os:expr, $fx:expr, $w:expr) => {
        sync_border!($wm, $os, $fx, $w, true)
    };
    ($wm:ident, $os:expr, $fx:expr, $w:expr, $reorder:expr) => {
        BorderSync {
            borders: &mut $wm.borders,
            tokens: &mut $wm.tokens,
            requests: &mut $wm.requests,
            overview: $wm.coordinator.overview_active(),
            animate_defer: $wm.config.animations.enabled,
            frames: &$wm.frames,
            virtual_ws: &$wm.virtual_ws,
            park_table: &$wm.park_table,
            close_watch: &$wm.close_watch,
            displays: $wm.displays.displays(),
        }
        .sync($os, $fx, $w, $reorder)
    };
}

impl Wm {
    pub(crate) fn update_borders(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) {
        let (on, look) = (self.lifecycle.started() && self.enablement.is_enabled(), self.look());
        match (on && look.enabled, &mut self.borders.active) {
            (true, None) => {
                self.borders.active = Some(Box::new(Active {
                    config: look,
                    borders: BTreeMap::new(),
                    focused: os.focused_window(),
                    visible: visible_workspaces(&self.virtual_ws),
                    pending: Pending::default(),
                    refocus: None,
                }));
                self.borders_sync_all(os, fx);
            }
            (true, Some(a)) if a.config != look => {
                a.config = look;
                self.borders_sync_all(os, fx);
            }
            (false, Some(a)) => {
                for b in std::mem::take(&mut a.borders).into_values() {
                    destroy_border(b, &mut self.borders.orphans, fx);
                }
                if let Some(t) = a.refocus.take() {
                    cancel_timer(fx, TimerKind::BorderRefocus, t);
                }
                self.borders.active = None;
            }
            (true, Some(_)) | (false, None) => {}
        }
    }
    pub(crate) fn borders_redraw(&mut self, look: BorderConfig, os: &dyn Observe, fx: &mut Vec<Effect>) {
        let Some(a) = &mut self.borders.active else { return };
        if a.config == look {
            return;
        }
        let (old, focused) = (std::mem::replace(&mut a.config, look), a.focused);
        let key = |c: &BorderConfig, w: &Window, f: bool| {
            (c.enabled && w.document).then(|| c.style(w.bundle_id.as_deref())).flatten().map(|s| {
                (
                    if f { c.active_color } else { c.inactive_color },
                    s.width(if f { Focus::Focused } else { Focus::Unfocused }),
                    c.order,
                )
            })
        };
        let order_changed = old.order != a.config.order;
        for w in self.coordinator.windows().iter() {
            let is_focused = Some(w.id) == focused;
            let changed =
                self.borders.active.as_ref().is_some_and(|a| key(&old, w, is_focused) != key(&a.config, w, is_focused));
            if changed {
                sync_border!(self, os, fx, w, order_changed);
            }
        }
    }
    pub(crate) fn borders_created(
        &mut self,
        id: RequestId,
        border: Option<CreatedBorder>,
        os: &dyn Observe,
        fx: &mut Vec<Effect>,
    ) {
        if !self.borders.orphans.remove(&id)
            && let Some(a) = &mut self.borders.active
            && let Some(&w) = a
                .borders
                .iter()
                .find(|(_, b)| matches!(b, BorderWindow::Creating { request, .. } if *request == id))
                .map(|(w, _)| w)
        {
            if let Some(b) = a.borders.get_mut(&w)
                && let BorderWindow::Creating { scale, .. } = *b
            {
                *b = border.map_or(BorderWindow::Failed { scale }, |border| BorderWindow::Hidden {
                    border,
                    scale,
                    drawn: None,
                });
            }
            match self.coordinator.windows().get(w) {
                Some(win) => sync_border!(self, os, fx, win),
                None => self.borders_drop(fx, w),
            }
        } else if let Some(b) = border {
            fx.push(Effect::Request(Request::Border(BorderRequest::Destroy(b.handle))));
        }
    }
    pub(crate) fn borders_workspaces_changed(&mut self, fx: &mut Vec<Effect>) {
        let fresh = visible_workspaces(&self.virtual_ws);
        if let Some(a) = &mut self.borders.active {
            a.visible = fresh;
            a.refocus.get_or_insert_with(|| arm_timer(&mut self.tokens, fx, TimerKind::BorderRefocus, REFOCUS_DELAY));
            self.borders_pend(|p| (p.refocus, p.all) = (true, true));
        }
    }
    pub(crate) fn borders_mark_window(&mut self, id: WindowId) {
        self.borders_pend(|p| {
            p.ids.insert(id);
        });
    }
    pub(crate) fn borders_window(&mut self, e: &WindowEvent, fx: &mut Vec<Effect>) {
        let Some(a) = &mut self.borders.active else { return };
        let (mut refocus, mut all) = (false, false);
        match e.cause {
            SkyKind::SpaceChange | SkyKind::SpaceCreated | SkyKind::SpaceDestroyed => (refocus, all) = (true, true),
            SkyKind::FrontApp | SkyKind::WindowReorder => {
                refocus = true;
                a.refocus
                    .get_or_insert_with(|| arm_timer(&mut self.tokens, fx, TimerKind::BorderRefocus, REFOCUS_DELAY));
            }
            SkyKind::WindowUpdate | SkyKind::WindowCreate | SkyKind::WindowDestroy => refocus = true,
            SkyKind::WindowTitle => {
                if !e.is_removal() {
                    return;
                }
            }
            SkyKind::WindowClose
            | SkyKind::WindowMove
            | SkyKind::WindowResize
            | SkyKind::WindowLevel
            | SkyKind::WindowUnhide
            | SkyKind::WindowHide => {}
        }
        let (mut id, mut moved, mut extra) = (None, None, Vec::new());
        match &e.change {
            Change::Removed(w) => self.borders_drop(fx, w.id),
            Change::Added(w) | Change::Updated(w) => match e.cause {
                SkyKind::WindowMove => moved = Some(w.id),
                SkyKind::WindowReorder => {
                    id = Some(w.id);
                    if let Some(a) = &self.borders.active {
                        let w_pad = (a.config.enabled && w.document)
                            .then(|| a.config.style(w.bundle_id.as_deref()))
                            .flatten()
                            .map_or(0.0, |s| s.width(Focus::Focused).max(s.width(Focus::Unfocused)));
                        let w_rect = expanded_border_rect(w.frame, w_pad);
                        for (&other_id, &b) in &a.borders {
                            if other_id != w.id
                                && let BorderWindow::Shown { drawn, .. } = b
                                && let Some(other) = self.coordinator.windows().get(other_id)
                                && !w_rect.intersection(expanded_border_rect(other.frame, drawn.width)).is_empty()
                            {
                                extra.push(other_id);
                            }
                        }
                    }
                }
                SkyKind::WindowUpdate
                | SkyKind::WindowClose
                | SkyKind::WindowResize
                | SkyKind::WindowLevel
                | SkyKind::WindowUnhide
                | SkyKind::WindowHide
                | SkyKind::WindowTitle
                | SkyKind::WindowCreate
                | SkyKind::WindowDestroy
                | SkyKind::SpaceCreated
                | SkyKind::SpaceDestroyed
                | SkyKind::SpaceChange
                | SkyKind::FrontApp => id = Some(w.id),
            },
            Change::None => {}
        }
        self.borders_pend(|p| {
            p.refocus |= refocus;
            p.all |= all;
            p.ids.extend(id);
            p.ids.extend(extra);
            p.moved.extend(moved);
        });
    }
    pub(crate) fn borders_arrived(&mut self, ids: &[WindowId], os: &dyn Observe, fx: &mut Vec<Effect>) {
        if self.borders.active.is_some() {
            for &wid in ids {
                if let Some(w) = self.coordinator.windows().get(wid) {
                    sync_border!(self, os, fx, w);
                }
            }
        }
    }
    pub(crate) fn borders_overview(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) {
        if self.borders.active.is_some() {
            self.borders_sync_all(os, fx);
        }
    }
    pub(crate) fn borders_flush(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) {
        let Some(a) = &mut self.borders.active else { return };
        if a.pending.is_empty() {
            return;
        }
        let work = std::mem::take(&mut a.pending);
        if work.refocus {
            self.borders_refocus(os, fx);
        }
        if work.all {
            return self.borders_sync_all(os, fx);
        }
        for &wid in &work.ids {
            if let Some(w) = self.coordinator.windows().get(wid) {
                sync_border!(self, os, fx, w);
            }
        }
        for &wid in work.moved.difference(&work.ids) {
            let Some(w) = self.coordinator.windows().get(wid) else { continue };
            let visible = self.virtual_ws.is_window_visible(wid)
                && !self.park_table.is_parked_or_settling(wid)
                && !self.close_watch.is_border_suppressed(wid);
            if !visible {
                sync_border!(self, os, fx, w);
                continue;
            }
            let followed = self.borders.active.as_ref().and_then(|a| a.borders.get(&wid)).and_then(|b| {
                let BorderWindow::Shown { border, scale, drawn } = *b else { return None };
                #[expect(clippy::float_cmp, reason = "exact scale comparison")]
                (drawn.size == w.frame.size && backing_scale(self.displays.displays(), os, w.frame) == scale)
                    .then_some(BorderRequest::Follow { border: border.handle, frame: w.frame, width: drawn.width })
            });
            match followed {
                Some(r) => fx.push(Effect::Request(Request::Border(r))),
                None => sync_border!(self, os, fx, w),
            }
        }
    }
    pub(crate) fn borders_timer(&mut self, id: TimerId, os: &dyn Observe, fx: &mut Vec<Effect>) {
        let Some(a) = &mut self.borders.active else { return };
        if id.kind == TimerKind::BorderRefocus && a.refocus == Some(id.token) {
            a.refocus = None;
            self.borders_refocus(os, fx);
        }
    }
    fn borders_pend(&mut self, add: impl FnOnce(&mut Pending)) {
        if let Some(a) = &mut self.borders.active {
            add(&mut a.pending);
        }
    }
    fn borders_sync_all(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) {
        let Some(a) = &self.borders.active else { return };
        let gone: Vec<_> = a.borders.keys().copied().filter(|id| !self.coordinator.windows().contains(*id)).collect();
        for id in gone {
            self.borders_drop(fx, id);
        }
        for w in self.coordinator.windows().iter() {
            sync_border!(self, os, fx, w);
        }
    }
    fn borders_refocus(&mut self, os: &dyn Observe, fx: &mut Vec<Effect>) {
        let id = os.focused_window();
        let Some(a) = &mut self.borders.active else { return };
        if id != a.focused {
            let old = std::mem::replace(&mut a.focused, id);
            if let Some(wid) = old
                && let Some(w) = self.coordinator.windows().get(wid)
            {
                sync_border!(self, os, fx, w, false);
            }
            if let Some(wid) = id
                && let Some(w) = self.coordinator.windows().get(wid)
            {
                sync_border!(self, os, fx, w, true);
            }
        }
    }
    fn borders_drop(&mut self, fx: &mut Vec<Effect>, id: WindowId) {
        drop_border(&mut self.borders, fx, id);
    }
}
impl BorderSync<'_> {
    fn sync(self, os: &dyn Observe, fx: &mut Vec<Effect>, w: &Window, reorder: bool) {
        let animating =
            self.frames.is_animating(w.id) || (self.animate_defer && self.frames.has_in_flight_workspace_job(w.id));
        let ws_visible = self
            .virtual_ws
            .workspace_of(w.id)
            .is_some_and(|ws| self.borders.active.as_ref().is_some_and(|a| a.visible.contains(&ws)));
        let parked = self.park_table.is_parked_or_settling(w.id);
        let suppressed = self.close_watch.is_border_suppressed(w.id);
        let Some(a) = &mut self.borders.active else { return };
        let Some(style) = (a.config.enabled && w.document).then(|| a.config.style(w.bundle_id.as_deref())).flatten()
        else {
            return drop_border(self.borders, fx, w.id);
        };
        let focused = Some(w.id) == a.focused;
        let width = style.width(if focused { Focus::Focused } else { Focus::Unfocused });
        if !(width > 0.0
            && w.ordered_in
            && w.visible
            && !w.minimized
            && ws_visible
            && !parked
            && !self.overview
            && !suppressed)
        {
            if let Some(b) = a.borders.get_mut(&w.id) {
                b.hide(fx);
            }
            return;
        }
        let color = if focused { a.config.active_color } else { a.config.inactive_color };
        #[expect(clippy::cast_possible_truncation, reason = "clamped to i32 range")]
        let corner_radius = if w.corner_radius.is_nan() {
            0
        } else {
            w.corner_radius.clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
        };
        let look = Look { size: w.frame.size, corner_radius, color, width };
        let b = a.borders.entry(w.id).or_insert(BorderWindow::Uncreated);
        let drawn = match *b {
            BorderWindow::Hidden { drawn, .. } => drawn,
            BorderWindow::Shown { drawn, .. } => Some(drawn),
            BorderWindow::Uncreated | BorderWindow::Creating { .. } | BorderWindow::Failed { .. } => None,
        };
        if animating && drawn.map(|d| Look { color, ..d }) != Some(look) {
            return b.hide(fx);
        }
        let scale = backing_scale(self.displays, os, w.frame);
        #[expect(clippy::float_cmp, reason = "exact scale comparison")]
        if scale != b.scale() {
            destroy_border(*b, &mut self.borders.orphans, fx);
            let id = RequestId(self.tokens.issue());
            *b = BorderWindow::Creating { request: id, scale };
            self.requests.entry(id).or_insert(Owner::Borders);
            fx.push(Effect::Request(Request::Border(BorderRequest::Create { id, window: w.id, scale })));
            return;
        }
        let was_shown = matches!(*b, BorderWindow::Shown { .. });
        let (BorderWindow::Hidden { border, scale, .. } | BorderWindow::Shown { border, scale, .. }) = *b else {
            return;
        };
        let r = if drawn == Some(look) {
            BorderRequest::Place { border: border.handle, target: w.id, frame: w.frame, width, order: a.config.order }
        } else if !reorder && was_shown {
            BorderRequest::Restyle { border: border.handle, frame: w.frame, corner_radius, color, width }
        } else {
            BorderRequest::Draw {
                border: border.handle,
                target: w.id,
                frame: w.frame,
                corner_radius,
                color,
                width,
                order: a.config.order,
            }
        };
        fx.push(Effect::Request(Request::Border(r)));
        *b = BorderWindow::Shown { border, scale, drawn: look };
    }
}
fn expanded_border_rect(frame: Rect, width: f64) -> Rect {
    let pad = width.max(0.0);
    Rect::new(frame.min_x() - pad, frame.min_y() - pad, frame.width() + 2.0 * pad, frame.height() + 2.0 * pad)
}
fn drop_border(borders: &mut Borders, fx: &mut Vec<Effect>, id: WindowId) {
    if let Some(b) = borders.active.as_mut().and_then(|a| a.borders.remove(&id)) {
        destroy_border(b, &mut borders.orphans, fx);
    }
}
fn destroy_border(b: BorderWindow, orphans: &mut BTreeSet<RequestId>, fx: &mut Vec<Effect>) {
    match b {
        BorderWindow::Hidden { border, .. } | BorderWindow::Shown { border, .. } => {
            fx.push(Effect::Request(Request::Border(BorderRequest::Destroy(border.handle))));
        }
        BorderWindow::Creating { request, .. } => {
            orphans.insert(request);
        }
        BorderWindow::Uncreated | BorderWindow::Failed { .. } => {}
    }
}
pub(crate) fn visible_workspaces(virtual_ws: &VirtualWorkspaces) -> BTreeSet<WorkspaceNumber> {
    virtual_ws
        .displays()
        .values()
        .filter(|state| !state.is_suspended())
        .filter_map(crate::virtual_ws::DisplayWorkspaceState::active)
        .collect()
}
fn backing_scale(cached: &[DisplayInfo], os: &dyn Observe, frame: Rect) -> f64 {
    let owned;
    let ds = if cached.is_empty() {
        owned = os.displays().unwrap_or_default();
        &owned[..]
    } else {
        cached
    };
    let Some(primary) = crate::displays::main_or_first_display(ds) else { return 2.0 };
    let (x, y) = (frame.mid_x(), frame.mid_y());
    ds.iter()
        .find(|d| d.frame.min_x() <= x && x < d.frame.max_x() && d.frame.min_y() < y && y <= d.frame.max_y())
        .unwrap_or(primary)
        .backing_scale
}

#[cfg(test)]
#[cfg(feature = "sim")]
mod tests {
    use crate::effect::Effect;
    use crate::event::{Event, SkyEvent, SkyKind};
    use crate::ports::{BorderRequest, Request};
    use crate::sim::{Driver, Op, WorldConfig};
    use gary_wm_types::Rect;
    use std::time::Duration;

    fn settle_for(d: &mut Driver, ms: u64) {
        let until = d.world.now.saturating_add(Duration::from_millis(ms));
        while d.world.now < until && d.deliver() {
            assert_eq!(d.wm.check_invariants(), Ok(()));
        }
    }

    #[test]
    fn borders_flush_synchronously_in_settle_on_reorder_and_switch() {
        let mut d = Driver::new(WorldConfig::default());
        d.world.apply(Op::WriteConfig("workspaces = 2\n[borders]\nwidth = 3\n[animations]\nenabled = false\n".into()));
        d.world.apply(Op::GrantAccessibility);
        d.world.apply(Op::LaunchApp(Some("com.example.a".into())));
        d.world.apply(Op::OpenWindow(0, Rect::new(50.0, 50.0, 500.0, 400.0)));
        d.launch();
        settle_for(&mut d, 600);
        let wid = d.world.window_ids_sorted()[0];

        // WindowReorder flushes the border immediately in the same Wm::step (no BorderFlush timer bounce).
        let fx = d.input(Event::WindowServer(SkyEvent {
            kind: SkyKind::WindowReorder,
            window: Some(wid),
            pid: None,
            space: None,
        }));
        assert!(
            fx.iter().any(
                |e| matches!(e, Effect::Request(Request::Border(BorderRequest::Place { target, .. })) if *target == wid)
            ),
            "expected immediate BorderRequest::Place during Wm::settle, got {fx:?}"
        );
        assert!(d.wm.borders.active.as_ref().is_some_and(|a| a.pending.is_empty()));
        assert_eq!(d.wm.check_invariants(), Ok(()));
    }
}
