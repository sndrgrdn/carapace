use super::borders::{
    UpdateGuard, commit_transaction, create_overlay_window, draw_window_context, region,
};
use super::connection::{Connection, as_ref};
use super::ffi::{
    SLSReleaseWindow, SLSSetWindowResolution, SLSSetWindowShape, SLSTransactionMoveWindowWithGroup,
    SLSTransactionOrderWindow, SLSTransactionSetWindowLevel,
};
use gary_wm_types::{Rect, Size, WindowId};
use objc2_core_foundation::CGPoint;
use objc2_core_graphics::{CGContext, kCGUtilityWindowLevel};
use std::collections::BTreeMap;
use std::ffi::c_int;

pub use super::connection::FLOATING_TAG;

/// `kCGSDisableShadowTagBit`: disables the WindowServer drop shadow on the window.
/// Shadow density is also forced to `0` via `SLSWindowSetShadowProperties`.
pub const DISABLE_SHADOW_TAG: u64 = 1 << 3;

/// `kCGSIgnoreForExposeTagBit`: excludes the window from Mission Control / Exposé animations.
pub const IGNORE_FOR_EXPOSE_TAG: u64 = 1 << 7;

/// `kCGSIgnoreForEventsTagBit`: makes the window click-through for pointer events.
pub const IGNORES_MOUSE_TAG: u64 = super::connection::IGNORES_MOUSE_TAG;

/// `kCGSOnAllWorkspacesTagBit` (sticky): keeps the window visible across all Spaces.
pub const ON_ALL_WORKSPACES_TAG: u64 = 1 << 11;

/// `kCGSPreventsActivationTagBit`: prevents the window from activating its owning process.
pub const PREVENTS_ACTIVATION_TAG: u64 = 1 << 16;

/// `kCGSIgnoresCycleTagBit`: excludes the window from window cycling (`Cmd+\``).
pub const IGNORES_CYCLE_TAG: u64 = 1 << 18;

/// Window level for corner sliver covers (`kCGUtilityWindowLevel - 1 == 18`), placing them above
/// normal and floating windows without covering utility panels, Dock (`20`), or menu bar (`24`).
pub const COVER_WINDOW_LEVEL: i32 = kCGUtilityWindowLevel - 1;

/// Returns the combined SkyLight window tag bitmask applied to corner sliver cover windows.
#[must_use]
pub const fn cover_window_tags() -> u64 {
    FLOATING_TAG
        | DISABLE_SHADOW_TAG
        | IGNORE_FOR_EXPOSE_TAG
        | IGNORES_MOUSE_TAG
        | ON_ALL_WORKSPACES_TAG
        | PREVENTS_ACTIVATION_TAG
        | IGNORES_CYCLE_TAG
}

/// Solid RGBA fill colour for a corner sliver cover.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CoverColor {
    pub red: f64,
    pub green: f64,
    pub blue: f64,
    pub alpha: f64,
}

/// Error returned when SkyLight refuses to allocate a corner cover window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoverError;

err_impl! { CoverError => |_s, f| f.write_str("covers: could not create cover window"); }

/// Validates and standardizes a cover rectangle, rejecting null, non-finite, or empty rects.
#[must_use]
pub fn sanitize_cover_frame(frame: Rect) -> Option<Rect> {
    if frame.is_null() {
        return None;
    }
    let s = frame.standardized();
    let finite = s.origin.x.is_finite()
        && s.origin.y.is_finite()
        && s.size.width.is_finite()
        && s.size.height.is_finite()
        && s.max_x().is_finite()
        && s.max_y().is_finite();
    (finite && s.size.width > 0.0 && s.size.height > 0.0).then_some(s)
}

/// Sanitizes a backing scale factor, falling back to `1.0` for non-finite or non-positive values.
#[must_use]
pub fn sanitize_cover_scale(scale: f64) -> f64 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum CoverState {
    Hidden {
        shape: Size,
        scale: f64,
    },
    Shown {
        frame: Rect,
        color: CoverColor,
        scale: f64,
    },
}

/// RAII wrapper around a single non-activating, click-through SkyLight corner cover window.
///
/// Dropping a `Cover` immediately releases the backing window via `SLSReleaseWindow`.
#[derive(Debug)]
pub struct Cover {
    window: WindowId,
    cid: c_int,
    scale: f64,
    state: CoverState,
}

impl Cover {
    /// Creates an initially hidden cover window configured at `scale`.
    pub fn create(scale: f64) -> Result<Self, CoverError> {
        let cid = Connection::main().id();
        let scale = sanitize_cover_scale(scale);
        let window = create_overlay_window(cid, scale, cover_window_tags()).ok_or(CoverError)?;
        Ok(Self {
            window,
            cid,
            scale,
            state: CoverState::Hidden {
                shape: Size::new(1.0, 1.0),
                scale,
            },
        })
    }

    /// Returns the SkyLight `WindowId` of this cover window.
    #[must_use]
    pub const fn window_id(&self) -> WindowId {
        self.window
    }

    /// Returns the backing scale factor currently configured on this cover window.
    #[must_use]
    pub const fn scale(&self) -> f64 {
        self.scale
    }

    /// Updates the backing scale factor if it changed; the next [`Self::place`] call will
    /// reshape and redraw at the new resolution without dropping visibility state.
    pub fn set_scale(&mut self, scale: f64) {
        let scale = sanitize_cover_scale(scale);
        if scale == self.scale {
            return;
        }
        self.scale = scale;
        // SAFETY: `self.window` is an owned live SkyLight window and `scale` is finite and > 0.
        unsafe { SLSSetWindowResolution(self.cid, self.window.get(), scale) };
    }

    /// Moves, resizes, fills, and orders the cover window at `frame` with `color`.
    ///
    /// Empty or non-finite rectangles hide the cover instead of drawing degenerate geometry.
    pub fn place(&mut self, frame: Rect, color: CoverColor) {
        let Some(frame) = sanitize_cover_frame(frame) else {
            self.hide();
            return;
        };
        if self.state
            == (CoverState::Shown {
                frame,
                color,
                scale: self.scale,
            })
        {
            return;
        }
        let (needs_reshape, needs_redraw) = match self.state {
            CoverState::Hidden {
                shape,
                scale: prev_scale,
            } => (shape != frame.size || prev_scale != self.scale, true),
            CoverState::Shown {
                frame: prev,
                color: prev_color,
                scale: prev_scale,
            } => {
                let reshape = prev.size != frame.size || prev_scale != self.scale;
                (reshape, reshape || prev_color != color)
            }
        };
        let _update = UpdateGuard::disable(self.cid);
        if needs_reshape {
            let local = Rect::new(0.0, 0.0, frame.size.width, frame.size.height);
            let Some(reg) = region(local) else { return };
            // SAFETY: owned window and live CGS region.
            unsafe { SLSSetWindowShape(self.cid, self.window.get(), 0.0, 0.0, as_ref(&*reg)) };
        }
        if needs_redraw {
            draw_solid(self.cid, self.window, frame.size, color);
        }
        commit_transaction(self.cid, |tx| {
            let pt = CGPoint::new(frame.origin.x, frame.origin.y);
            // SAFETY: live transaction and owned cover window.
            unsafe {
                SLSTransactionMoveWindowWithGroup(tx, self.window.get(), pt);
                SLSTransactionSetWindowLevel(tx, self.window.get(), COVER_WINDOW_LEVEL);
                SLSTransactionOrderWindow(tx, self.window.get(), 1, 0);
            }
        });
        self.state = CoverState::Shown {
            frame,
            color,
            scale: self.scale,
        };
    }

    /// Orders the cover window out without releasing it.
    pub fn hide(&mut self) {
        let CoverState::Shown { frame, scale, .. } = self.state else {
            return;
        };
        commit_transaction(self.cid, |tx| {
            // SAFETY: live transaction and owned cover window; order 0 orders out.
            unsafe { SLSTransactionOrderWindow(tx, self.window.get(), 0, 0) };
        });
        self.state = CoverState::Hidden {
            shape: frame.size,
            scale,
        };
    }
}

impl Drop for Cover {
    fn drop(&mut self) {
        // SAFETY: releases the SkyLight window owned exclusively by `self`.
        unsafe { SLSReleaseWindow(self.cid, self.window.get()) };
    }
}

/// Stable map key identifying a corner cover slot on a display.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CoverKey {
    pub display_uuid: String,
    pub slot: u8,
}

impl CoverKey {
    /// Creates a cover key for `(display_uuid, slot)`.
    #[must_use]
    pub fn new(display_uuid: impl Into<String>, slot: u8) -> Self {
        Self {
            display_uuid: display_uuid.into(),
            slot,
        }
    }
}

/// Desired placement for a single managed cover in [`CoverSet::sync`].
#[derive(Debug, Clone, PartialEq)]
pub struct CoverSpec {
    pub key: CoverKey,
    pub frame: Rect,
    pub scale: f64,
    pub color: CoverColor,
}

/// Owns a deterministic set of SkyLight corner covers keyed by [`CoverKey`].
#[derive(Debug, Default)]
pub struct CoverSet {
    covers: BTreeMap<CoverKey, Cover>,
}

impl CoverSet {
    /// Creates an empty cover set without touching WindowServer.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            covers: BTreeMap::new(),
        }
    }

    /// Reconciles managed covers against `desired`, creating, updating, hiding, and releasing
    /// windows as needed, and returns every active cover `WindowId` in deterministic key order.
    pub fn sync(&mut self, desired: &[CoverSpec]) -> Result<Vec<WindowId>, CoverError> {
        let mut wanted = BTreeMap::new();
        for spec in desired {
            if let Some(frame) = sanitize_cover_frame(spec.frame) {
                wanted.insert(&spec.key, (frame, spec.scale, spec.color));
            } else {
                wanted.remove(&spec.key);
            }
        }
        let stale: Vec<CoverKey> = self
            .covers
            .keys()
            .filter(|k| !wanted.contains_key(k))
            .cloned()
            .collect();
        for key in stale {
            if let Some(mut cover) = self.covers.remove(&key) {
                cover.hide();
            }
        }
        for (key, (frame, scale, color)) in wanted {
            if let Some(cover) = self.covers.get_mut(key) {
                cover.set_scale(scale);
                cover.place(frame, color);
            } else {
                let mut cover = Cover::create(scale)?;
                cover.place(frame, color);
                self.covers.insert(key.clone(), cover);
            }
        }
        Ok(self.window_ids())
    }

    /// Hides all managed covers without destroying their backing windows.
    pub fn hide_all(&mut self) {
        for cover in self.covers.values_mut() {
            cover.hide();
        }
    }

    /// Hides and releases all managed cover windows.
    pub fn clear(&mut self) {
        self.hide_all();
        self.covers.clear();
    }

    /// Returns all currently owned cover window IDs in deterministic key order.
    #[must_use]
    pub fn window_ids(&self) -> Vec<WindowId> {
        self.covers.values().map(Cover::window_id).collect()
    }

    /// Returns whether `window` is one of the covers owned by this set.
    #[must_use]
    pub fn contains(&self, window: WindowId) -> bool {
        self.covers.values().any(|c| c.window_id() == window)
    }

    /// Returns the number of owned cover windows.
    #[must_use]
    pub fn len(&self) -> usize {
        self.covers.len()
    }

    /// Returns whether no cover windows are currently owned.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.covers.is_empty()
    }
}

fn draw_solid(cid: c_int, window: WindowId, size: Size, color: CoverColor) {
    draw_window_context(cid, window, size, |c, bounds| {
        CGContext::set_rgb_fill_color(c, color.red, color.green, color.blue, color.alpha);
        CGContext::fill_rect(c, bounds);
    });
}
