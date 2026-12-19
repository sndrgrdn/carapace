use gary_wm_config::WorkspaceNumber;
use gary_wm_types::Rect;

use super::{
    COMMIT_OFFSET_THRESHOLD, COMMIT_PROJECTED_THRESHOLD, RUBBER_BAND_MAX, RUBBER_BAND_STIFFNESS, SPRING_OMEGA,
    SWIPE_GAIN, SwipeSession, VELOCITY_LOOKAHEAD_S,
};
use crate::swipe::SwipeDir;

pub(super) fn scale_kinematics(dx: f64, velocity_x: f64, natural: bool) -> (f64, f64) {
    (sanitize(signed_delta(dx, natural) * SWIPE_GAIN), sanitize(signed_delta(velocity_x, natural) * SWIPE_GAIN))
}

#[must_use]
pub fn signed_delta(dx: f64, natural: bool) -> f64 {
    if natural { -dx } else { dx }
}

#[must_use]
pub fn rubber_band(x: f64) -> f64 {
    if !x.is_finite() || x == 0.0 {
        return 0.0;
    }
    x.signum() * (1.0 - (-x.abs() * RUBBER_BAND_STIFFNESS).exp()) * RUBBER_BAND_MAX
}

#[must_use]
pub fn apply_bounds(raw: f64, has_prev: bool, has_next: bool) -> f64 {
    if !raw.is_finite() {
        return 0.0;
    }
    if raw > 0.0 {
        if has_next { if raw <= 1.0 { raw } else { 1.0 + rubber_band(raw - 1.0) } } else { rubber_band(raw) }
    } else if raw < 0.0 {
        if has_prev { if raw >= -1.0 { raw } else { -1.0 + rubber_band(raw + 1.0) } } else { rubber_band(raw) }
    } else {
        0.0
    }
}

#[must_use]
pub fn decide_commit(offset: f64, velocity: f64, session: &SwipeSession) -> Option<(SwipeDir, WorkspaceNumber)> {
    let projected = offset + velocity * VELOCITY_LOOKAHEAD_S;
    if (projected >= COMMIT_PROJECTED_THRESHOLD || offset >= COMMIT_OFFSET_THRESHOLD)
        && let Some(ws) = session.next
    {
        return Some((SwipeDir::Next, ws));
    }
    if (projected <= -COMMIT_PROJECTED_THRESHOLD || offset <= -COMMIT_OFFSET_THRESHOLD)
        && let Some(ws) = session.prev
    {
        return Some((SwipeDir::Prev, ws));
    }
    None
}

#[must_use]
pub fn step_spring(offset: f64, velocity: f64, target: f64, dt: f64) -> (f64, f64) {
    let dt = if dt.is_finite() && dt > 0.0 { dt } else { 0.0 };
    if dt == 0.0 {
        return (offset, velocity);
    }
    let x0 = offset - target;
    let v0 = velocity;
    let decay = (-SPRING_OMEGA * dt).exp();
    let a = v0 + SPRING_OMEGA * x0;
    let new_x = (x0 + a * dt) * decay;
    let new_v = (v0 - SPRING_OMEGA * a * dt) * decay;
    (target + new_x, new_v)
}

pub(super) const fn target_offset(dir: SwipeDir) -> f64 {
    match dir {
        SwipeDir::Prev => -1.0,
        SwipeDir::Next => 1.0,
    }
}

fn sanitize(v: f64) -> f64 {
    if v.is_finite() { v.clamp(-25.0, 25.0) } else { 0.0 }
}

/// Computes the display viewport below the menu bar (preserving full display width and Dock area)
/// so the menu bar stays fixed above the sliding curtain while wallpaper slides edge-to-edge.
#[must_use]
pub fn swipe_viewport(display_frame: Rect, visible_area: Rect) -> Rect {
    let top = visible_area.min_y().max(display_frame.min_y());
    let bottom = display_frame.max_y();
    let height = (bottom - top).max(0.0);
    if height > 0.0 && display_frame.width() > 0.0 {
        Rect::new(display_frame.min_x(), top, display_frame.width(), height)
    } else {
        visible_area
    }
}
