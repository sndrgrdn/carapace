use std::collections::{BTreeMap, BTreeSet};

use gary_wm_commands::{EventName, NonEmpty, Subscribed};
use gary_wm_config::BorderOrder as CfgOrder;
#[cfg(target_os = "macos")]
use gary_wm_config::Color;
use gary_wm_core::effect::{Effect, PlaceholderView};
use gary_wm_core::notice::NOTICE_LINE_LIMIT;
use gary_wm_core::ports::{Apps, BorderHandle, BorderRequest, Displays, WindowServer};
use gary_wm_core::sim::Driver;
use gary_wm_types::{Rect, WindowId};
use tear_host::Failure;

#[cfg(target_os = "macos")]
use gary_wm_macos::appkit::border_panel::{
    BorderPanelEffect, BorderPanelEvent, BorderPanelMachine,
};
#[cfg(target_os = "macos")]
use gary_wm_macos::spi::borders::{BorderColor, BorderOrder as SpiOrder};

use super::APP_B_BUNDLE;

/// Simulated macOS 27.3 AppKit + WindowServer state for one border handle.
#[derive(Debug, Clone)]
pub(super) struct SimPanel {
    #[cfg(target_os = "macos")]
    machine: BorderPanelMachine,
    pub(super) target: Option<WindowId>,
    pub(super) appkit_frame: Rect,
    pub(super) ws_frame: Rect,
    pub(super) visible: bool,
    pub(super) order: CfgOrder,
    pub(super) width: f64,
}

impl SimPanel {
    pub(super) fn new() -> Self {
        Self {
            #[cfg(target_os = "macos")]
            machine: BorderPanelMachine::new(),
            target: None,
            appkit_frame: Rect::new(-9999.0, -9999.0, 1.0, 1.0),
            ws_frame: Rect::new(-9999.0, -9999.0, 1.0, 1.0),
            visible: false,
            order: CfgOrder::Above,
            width: 0.0,
        }
    }

    pub(super) fn apply_request(
        &mut self,
        req: BorderRequest,
        bug_enabled: bool,
    ) -> Result<(), Failure> {
        #[cfg(target_os = "macos")]
        {
            let to_spi_order = |o: CfgOrder| match o {
                CfgOrder::Below => SpiOrder::Below,
                CfgOrder::Above => SpiOrder::Above,
            };
            let to_spi_color = |c: Color| BorderColor {
                red: c.red,
                green: c.green,
                blue: c.blue,
                alpha: c.alpha,
            };
            let event = match req {
                BorderRequest::Draw {
                    target,
                    frame,
                    corner_radius,
                    color,
                    width,
                    order,
                    ..
                } => {
                    self.target = Some(target);
                    self.order = order;
                    self.width = width;
                    BorderPanelEvent::Update {
                        target,
                        target_level: 0,
                        frame,
                        corner_radius,
                        color: to_spi_color(color),
                        width,
                        order: to_spi_order(order),
                    }
                }
                BorderRequest::Restyle {
                    frame,
                    corner_radius,
                    color,
                    width,
                    ..
                } => {
                    self.width = width;
                    BorderPanelEvent::Restyle {
                        frame,
                        corner_radius,
                        color: to_spi_color(color),
                        width,
                    }
                }
                BorderRequest::Place {
                    target,
                    frame,
                    width,
                    order,
                    ..
                } => {
                    self.target = Some(target);
                    self.order = order;
                    self.width = width;
                    BorderPanelEvent::Place {
                        target,
                        target_level: 0,
                        frame,
                        width,
                        order: to_spi_order(order),
                    }
                }
                BorderRequest::Follow { frame, width, .. } => {
                    self.width = width;
                    BorderPanelEvent::Follow { frame, width }
                }
                BorderRequest::Hide(_) => BorderPanelEvent::Hide,
                BorderRequest::Create { .. } | BorderRequest::Destroy(_) => return Ok(()),
            };
            let mut fx = self.machine.step(event).as_slice().to_vec();
            if bug_enabled
                && matches!(event, BorderPanelEvent::Place { .. })
                && self.appkit_frame != self.ws_frame
            {
                fx.retain(|e| !matches!(e, BorderPanelEffect::SetFrame { .. }));
            }
            self.machine
                .check_invariants()
                .map_err(|e| Failure::assert("border-panel-machine-invariants", e.0))?;
            for effect in fx {
                match effect {
                    BorderPanelEffect::SetFrame { outer } => {
                        self.appkit_frame = outer;
                        self.ws_frame = outer;
                    }
                    BorderPanelEffect::MoveOverlay { origin } => {
                        self.ws_frame.origin = origin;
                    }
                    BorderPanelEffect::OrderRelative { mode, target } => {
                        // macOS 27.3 AppKit snaps ws_frame back to appkit_frame if unsynced!
                        self.ws_frame = self.appkit_frame;
                        self.target = Some(target);
                        self.order = match mode {
                            SpiOrder::Below => CfgOrder::Below,
                            SpiOrder::Above => CfgOrder::Above,
                        };
                        self.visible = true;
                    }
                    BorderPanelEffect::OrderOut => {
                        self.visible = false;
                    }
                    BorderPanelEffect::SetBorderWidth(_)
                    | BorderPanelEffect::SetCornerRadius(_)
                    | BorderPanelEffect::SetBorderColor(_)
                    | BorderPanelEffect::SetLevel(_) => {}
                }
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = bug_enabled;
            match req {
                BorderRequest::Draw {
                    target,
                    frame,
                    width,
                    order,
                    ..
                }
                | BorderRequest::Place {
                    target,
                    frame,
                    width,
                    order,
                    ..
                } => {
                    let outer = frame.inset_by(-width, -width);
                    self.target = Some(target);
                    self.appkit_frame = outer;
                    self.ws_frame = outer;
                    self.visible = true;
                    self.order = order;
                    self.width = width;
                }
                BorderRequest::Restyle { frame, width, .. } => {
                    let outer = frame.inset_by(-width, -width);
                    self.appkit_frame = outer;
                    self.ws_frame = outer;
                    self.width = width;
                }
                BorderRequest::Follow { frame, width, .. } => {
                    let outer = frame.inset_by(-width, -width);
                    self.ws_frame = outer;
                    self.width = width;
                }
                BorderRequest::Hide(_) => {
                    self.visible = false;
                }
                BorderRequest::Create { .. } | BorderRequest::Destroy(_) => {}
            }
        }
        Ok(())
    }
}

pub(super) fn verify_settled(
    driver: &Driver,
    panels: &BTreeMap<BorderHandle, SimPanel>,
    overview: bool,
    borders_enabled: bool,
    border_order: CfgOrder,
    exclude_beta: bool,
    expected_mode: &str,
) -> Result<(), Failure> {
    driver
        .wm
        .check_invariants()
        .map_err(|e| Failure::assert("wm-invariants", format!("{e}")))?;

    // 1. Placeholders must NEVER leak once drag has ended and Wm is settled!
    if driver.wm.drag().dragging().is_none() && driver.world.placeholders != PlaceholderView::Hidden
    {
        return Err(Failure::assert(
            "no-leaked-placeholders",
            format!(
                "placeholders still shown after drag ended: {:?}",
                driver.world.placeholders
            ),
        ));
    }

    // 2. When Mission Control overview is open or borders are disabled, ZERO borders may be visible!
    let visible_panels: Vec<_> = panels.iter().filter(|(_, p)| p.visible).collect();
    if overview || !borders_enabled {
        if !visible_panels.is_empty() {
            return Err(Failure::assert(
                "borders-hidden-when-suppressed",
                format!(
                    "expected 0 visible borders (overview={overview}, enabled={borders_enabled}), got {}",
                    visible_panels.len()
                ),
            ));
        }
        return Ok(());
    }

    // 3. Every visible border panel must belong to a live, visible, unparked, non-minimized,
    //    non-excluded window, with exact outer frame and configured Above/Below order!
    let parked: BTreeSet<WindowId> = driver
        .wm
        .park_table()
        .active_placements()
        .map(|(w, _)| w)
        .collect();
    let mut seen_targets = BTreeSet::new();
    for &(handle, panel) in &visible_panels {
        let Some(target) = panel.target else {
            return Err(Failure::assert(
                "visible-border-has-target",
                format!("visible border {handle:?} has no target"),
            ));
        };
        if !seen_targets.insert(target) {
            return Err(Failure::assert(
                "no-duplicate-visible-borders",
                format!("window {target:?} has multiple visible borders"),
            ));
        }
        if parked.contains(&target) {
            return Err(Failure::assert(
                "no-border-on-parked-window",
                format!("parked window {target:?} still has visible border {handle:?}"),
            ));
        }
        if panel.order != border_order {
            return Err(Failure::assert(
                "border-order-matches-config",
                format!(
                    "border for {target:?} has order {:?}, expected {border_order:?}",
                    panel.order
                ),
            ));
        }
        let Ok(Some(win)) = driver.world.window(target) else {
            return Err(Failure::assert(
                "no-border-on-dead-window",
                format!("border {handle:?} visible for vanished window {target:?}"),
            ));
        };
        let app_info = driver.world.app(win.pid);
        let app_hidden = app_info.as_ref().is_some_and(|a| a.hidden);
        let is_beta = app_info.as_ref().and_then(|a| a.bundle_id.as_deref()) == Some(APP_B_BUNDLE);
        if exclude_beta && is_beta {
            return Err(Failure::assert(
                "no-border-on-excluded-app",
                format!("border {handle:?} visible for excluded app window {target:?}"),
            ));
        }
        if win.minimized || !win.visible || app_hidden {
            return Err(Failure::assert(
                "no-border-on-hidden-or-minimized",
                format!(
                    "border {handle:?} visible for hidden/minimized window {target:?} (vis={}, min={}, app_hidden={app_hidden})",
                    win.visible, win.minimized
                ),
            ));
        }
        let expected_outer = win.frame.inset_by(-panel.width, -panel.width);
        let dx = (panel.ws_frame.origin.x - expected_outer.origin.x).abs();
        let dy = (panel.ws_frame.origin.y - expected_outer.origin.y).abs();
        let dw = (panel.ws_frame.size.width - expected_outer.size.width).abs();
        let dh = (panel.ws_frame.size.height - expected_outer.size.height).abs();
        if dx > 1.0 || dy > 1.0 || dw > 1.0 || dh > 1.0 {
            return Err(Failure::assert(
                "border-frame-aligned",
                format!(
                    "border for {target:?} ws_frame={:?} (appkit={:?}) does not match expected outer {:?} for window frame {:?}",
                    panel.ws_frame, panel.appkit_frame, expected_outer, win.frame
                ),
            ));
        }
    }

    // 4. Converse check: EVERY eligible visible, non-parked, non-minimized, non-excluded window
    //    on a visible workspace MUST have a visible border!
    let vws = driver.wm.virtual_workspaces();
    for wid in driver.world.window_ids_sorted() {
        let Ok(Some(win)) = driver.world.window(wid) else {
            continue;
        };
        let app_info = driver.world.app(win.pid);
        let app_hidden = app_info.as_ref().is_some_and(|a| a.hidden);
        let is_beta = app_info.as_ref().and_then(|a| a.bundle_id.as_deref()) == Some(APP_B_BUNDLE);
        if !win.is_normal()
            || !win.visible
            || win.minimized
            || app_hidden
            || (exclude_beta && is_beta)
            || parked.contains(&wid)
        {
            continue;
        }
        let Some(ws) = vws.workspace_of(wid) else {
            continue;
        };
        if !vws.is_workspace_visible(ws) {
            continue;
        }
        if !seen_targets.contains(&wid) {
            return Err(Failure::assert(
                "eligible-window-has-border",
                format!(
                    "eligible visible window {wid:?} on ws {} has no visible border (panels={})",
                    ws.get(),
                    panels.len()
                ),
            ));
        }
    }

    // 5. Every live panel handle in our map must still exist in `world.borders` (no leaked handles!).
    for &handle in panels.keys() {
        if !driver.world.borders.contains_key(&handle) {
            return Err(Failure::assert(
                "no-orphaned-border-handles",
                format!("border handle {handle:?} missing from world.borders without Destroy"),
            ));
        }
    }

    // 6. Verify `subscribe workspaces` initial snapshot matches live Wm state in one JSON parse.
    verify_workspaces_snapshot_matches(driver, expected_mode)?;

    Ok(())
}

pub(crate) fn verify_workspaces_notice_stream(
    driver: &Driver,
    checked_effects: &mut usize,
    last_line: &mut Option<String>,
) -> Result<(), Failure> {
    for eff in &driver.effects[*checked_effects..] {
        let Effect::Notice(n) = eff else { continue };
        if n.event != EventName::Workspaces {
            continue;
        }
        let line = n.line();
        if line.len() > NOTICE_LINE_LIMIT {
            return Err(Failure::assert(
                "workspaces-notice-size",
                format!("workspaces notice exceeded limit: {} bytes", line.len()),
            ));
        }
        let parsed: serde_json::Value = serde_json::from_str(&line).map_err(|e| {
            Failure::assert(
                "workspaces-notice-valid-json",
                format!("invalid JSON: {e}: {line}"),
            )
        })?;
        if parsed["_event"] != "workspaces" || parsed.get("_initial").is_some() {
            return Err(Failure::assert(
                "workspaces-live-notice-shape",
                format!("unexpected live workspaces notice: {line}"),
            ));
        }
        if last_line.as_deref() == Some(line.as_str()) {
            return Err(Failure::assert(
                "workspaces-notice-dedup",
                format!("duplicate consecutive workspaces notice emitted: {line}"),
            ));
        }
        *last_line = Some(line);
    }
    *checked_effects = driver.effects.len();

    // If any live notice has been emitted, it must agree with the current settled snapshot.
    if let Some(last) = last_line.as_deref() {
        let sub = Subscribed::Named(NonEmpty::one(EventName::Workspaces));
        let snaps = driver.wm.snapshot(&sub);
        if snaps.len() == 1 {
            let mut snap_val: serde_json::Value =
                serde_json::from_str(&snaps[0].line()).map_err(|e| {
                    Failure::assert(
                        "workspaces-snapshot-valid-json",
                        format!("invalid JSON: {e}"),
                    )
                })?;
            if let Some(obj) = snap_val.as_object_mut() {
                obj.remove("_initial");
            }
            let last_val: serde_json::Value = serde_json::from_str(last).map_err(|e| {
                Failure::assert("workspaces-last-valid-json", format!("invalid JSON: {e}"))
            })?;
            if last_val != snap_val {
                return Err(Failure::assert(
                    "workspaces-stream-matches-snapshot",
                    format!(
                        "last emitted workspaces notice {last_val} != settled snapshot {snap_val}"
                    ),
                ));
            }
        }
    }
    Ok(())
}

pub(crate) fn verify_workspaces_snapshot_matches(
    driver: &Driver,
    expected_mode: &str,
) -> Result<(), Failure> {
    let sub = Subscribed::Named(NonEmpty::one(EventName::Workspaces));
    let snaps = driver.wm.snapshot(&sub);
    if snaps.len() != 1 {
        return Err(Failure::assert(
            "workspaces-snapshot-count",
            format!("expected 1 initial workspaces notice, got {}", snaps.len()),
        ));
    }
    let line = snaps[0].line();
    if line.len() > NOTICE_LINE_LIMIT {
        return Err(Failure::assert(
            "workspaces-snapshot-size",
            format!("snapshot exceeded limit: {} bytes", line.len()),
        ));
    }
    let val: serde_json::Value = serde_json::from_str(&line).map_err(|e| {
        Failure::assert(
            "workspaces-snapshot-valid-json",
            format!("invalid JSON: {e}: {line}"),
        )
    })?;
    if val["_event"] != "workspaces" || val["_initial"] != "true" {
        return Err(Failure::assert(
            "workspaces-snapshot-header",
            format!("bad workspaces snapshot header: {line}"),
        ));
    }
    if val["mode"] != expected_mode {
        return Err(Failure::assert(
            "workspaces-snapshot-mode",
            format!(
                "snapshot mode {:?} != expected {expected_mode:?}",
                val["mode"]
            ),
        ));
    }
    let arr = val["workspaces"].as_array().ok_or_else(|| {
        Failure::assert(
            "workspaces-snapshot-array",
            format!("missing array: {line}"),
        )
    })?;
    let vws = driver.wm.virtual_workspaces();
    let ds = driver.world.displays().unwrap_or_default();
    let expected_ws: Vec<_> = vws
        .workspaces()
        .iter()
        .filter_map(|(&n, disp_uuid)| {
            let mon = ds.iter().position(|d| d.uuid == *disp_uuid)? + 1;
            let visible = vws.is_workspace_visible(n);
            let occupied = vws.windows_on(n).into_iter().any(|wid| {
                driver.wm.coordinator().windows().get(wid).is_some_and(|w| {
                    let excluded = ds.iter().any(|d| {
                        d.spaces.iter().any(|s| {
                            Some(s.id) == w.space
                                && (s.kind != gary_wm_core::model::SpaceKind::User
                                    || vws.home_space(&d.uuid).is_some_and(|h| h != s.id))
                        })
                    });
                    w.is_normal() && !w.minimized && !excluded
                })
            });
            Some((n.to_string(), visible, occupied, mon.to_string()))
        })
        .collect();
    if arr.len() != expected_ws.len() {
        return Err(Failure::assert(
            "workspaces-snapshot-len",
            format!(
                "snapshot has {} workspaces, expected {}",
                arr.len(),
                expected_ws.len()
            ),
        ));
    }
    let mut focused_count = 0usize;
    for (got, (id, visible, occupied, monitor)) in arr.iter().zip(&expected_ws) {
        let got_focused = got["focused"].as_bool().unwrap_or(false);
        if got_focused {
            focused_count += 1;
            if !*visible {
                return Err(Failure::assert(
                    "workspaces-focused-implies-visible",
                    format!("workspace {id} reported focused=true while visible=false"),
                ));
            }
        }
        if got["id"] != id.as_str()
            || got["visible"] != *visible
            || got["occupied"] != *occupied
            || got["monitor"] != monitor.as_str()
        {
            return Err(Failure::assert(
                "workspaces-snapshot-item-mismatch",
                format!(
                    "workspace {id}: got {got}, expected visible={visible} occupied={occupied} monitor={monitor}"
                ),
            ));
        }
    }
    if focused_count > 1 {
        return Err(Failure::assert(
            "workspaces-at-most-one-focused",
            format!("expected at most 1 focused workspace, got {focused_count}"),
        ));
    }
    Ok(())
}
