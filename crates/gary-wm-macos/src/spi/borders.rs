use super::connection::{as_ref, owned};
use super::ffi::{SLSTransactionCommit, SLSTransactionCreate, SLSTransactionMoveWindowWithGroup};
use gary_wm_types::{Point, Rect, WindowId};
use objc2_core_foundation::CGPoint;
use std::ffi::c_int;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BorderOrder {
    Below,
    Above,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BorderColor {
    pub red: f64,
    pub green: f64,
    pub blue: f64,
    pub alpha: f64,
}

#[must_use]
pub fn fitted_radius(r: Rect, radius: f64) -> f64 {
    radius.min(r.size.width.min(r.size.height) / 2.0).max(0.0)
}

pub(crate) fn move_overlay_window(cid: c_int, window: WindowId, origin: Point) {
    // SAFETY: `cid` is the live SkyLight connection ID; transaction is released by `owned`.
    let Some(tx) = (unsafe { owned(SLSTransactionCreate(cid)) }) else {
        return;
    };
    let raw = as_ref(&*tx);
    // SAFETY: live transaction and owned overlay window ID.
    unsafe {
        SLSTransactionMoveWindowWithGroup(raw, window.get(), CGPoint::new(origin.x, origin.y));
        SLSTransactionCommit(raw, 0);
    }
}
