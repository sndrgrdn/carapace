#![forbid(unsafe_code)]

use gary_wm_types::Rect;
use objc2_core_graphics::kCGUtilityWindowLevel;

/// Window level for corner sliver covers (`kCGUtilityWindowLevel - 1 == 18`), placing them above
/// normal and floating windows without covering utility panels, Dock (`20`), or menu bar (`24`).
pub const COVER_WINDOW_LEVEL: i32 = kCGUtilityWindowLevel - 1;

/// Solid RGBA fill colour for a corner sliver cover.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CoverColor {
    pub red: f64,
    pub green: f64,
    pub blue: f64,
    pub alpha: f64,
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

/// Desired placement for a single managed corner sliver cover.
#[derive(Debug, Clone, PartialEq)]
pub struct CoverSpec {
    pub key: CoverKey,
    pub frame: Rect,
    pub scale: f64,
    pub color: CoverColor,
}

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
