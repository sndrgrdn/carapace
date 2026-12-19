#![allow(unsafe_code)]

use gary_wm_types::Rect;
use objc2::encode::{Encode, Encoding};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly, class, msg_send};
use objc2_app_kit::{
    NSColor, NSView, NSWindowAnimationBehavior, NSWindowCollectionBehavior, NSWindowSharingType,
};
use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGColor;
use objc2_foundation::{NSPoint, NSRect, NSSize, ns_string};

use super::border_panel::{OverlayPanel as UnconstrainedPanel, ca_transaction_no_actions};
use super::ui::appkit_frame;
use crate::appkit::workspace::primary_screen_height;
use crate::capture::CapturedImage;
use crate::spi::covers::COVER_WINDOW_LEVEL;

/// ABI-compatible layout of QuartzCore's `CATransform3D` (4x4 `CGFloat` column-major matrix).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
struct CaTransform3D {
    m11: CGFloat,
    m12: CGFloat,
    m13: CGFloat,
    m14: CGFloat,
    m21: CGFloat,
    m22: CGFloat,
    m23: CGFloat,
    m24: CGFloat,
    m31: CGFloat,
    m32: CGFloat,
    m33: CGFloat,
    m34: CGFloat,
    m41: CGFloat,
    m42: CGFloat,
    m43: CGFloat,
    m44: CGFloat,
}

impl CaTransform3D {
    const fn translation_x(tx: f64) -> Self {
        Self {
            m11: 1.0,
            m12: 0.0,
            m13: 0.0,
            m14: 0.0,
            m21: 0.0,
            m22: 1.0,
            m23: 0.0,
            m24: 0.0,
            m31: 0.0,
            m32: 0.0,
            m33: 1.0,
            m34: 0.0,
            m41: tx,
            m42: 0.0,
            m43: 0.0,
            m44: 1.0,
        }
    }
}

// SAFETY: `CaTransform3D` is `#[repr(C)]` with 16 `CGFloat` fields matching `CATransform3D`.
unsafe impl Encode for CaTransform3D {
    const ENCODING: Encoding = Encoding::Struct("CATransform3D", &[CGFloat::ENCODING; 16]);
}

/// Computes the horizontal GPU translation (`m41`) applied to the strip container for `offset`
/// (`0.0` = centered on `curr`, `+1.0` = `next`, `-1.0` = `prev`).
#[must_use]
pub fn strip_translation_x(width: f64, offset: f64) -> f64 {
    let w = if width.is_finite() && width > 0.0 {
        width
    } else {
        1.0
    };
    let off = if offset.is_finite() { offset } else { 0.0 };
    -off * w
}

/// Computes `[prev, curr, next]` sublayer rectangles in local panel coordinates for `offset`
/// (`0.0` = centered on `curr`, `+1.0` = `next`, `-1.0` = `prev`), seamless edge-to-edge.
#[must_use]
pub fn slide_layer_frames(width: f64, height: f64, offset: f64) -> [Rect; 3] {
    let w = if width.is_finite() && width > 0.0 {
        width
    } else {
        1.0
    };
    let h = if height.is_finite() && height > 0.0 {
        height
    } else {
        1.0
    };
    let tx = strip_translation_x(w, offset);
    [
        Rect::new(-w + tx, 0.0, w, h),
        Rect::new(tx, 0.0, w, h),
        Rect::new(w + tx, 0.0, w, h),
    ]
}

fn ns_rect(rect: Rect) -> NSRect {
    NSRect::new(
        NSPoint::new(rect.origin.x, rect.origin.y),
        NSSize::new(rect.size.width, rect.size.height),
    )
}

fn cg_rect(rect: Rect) -> CGRect {
    CGRect::new(
        CGPoint::new(rect.origin.x, rect.origin.y),
        CGSize::new(rect.size.width, rect.size.height),
    )
}

fn new_sublayer(backdrop: &CGColor) -> Option<Retained<AnyObject>> {
    // SAFETY: `+[CALayer layer]` returns an autoreleased `CALayer`.
    let layer: Option<Retained<AnyObject>> = unsafe { msg_send![class!(CALayer), layer] };
    let layer = layer?;
    let gravity = ns_string!("resize");
    // SAFETY: `CALayer` property setters match `QuartzCore/CALayer.h`.
    unsafe {
        let _: () = msg_send![&*layer, setContentsGravity: gravity];
        let _: () = msg_send![&*layer, setBackgroundColor: backdrop];
        let _: () = msg_send![&*layer, setOpaque: true];
    }
    Some(layer)
}

fn set_layer_image(layer: &AnyObject, image: Option<&CapturedImage>, scale: f64, visible: bool) {
    let ptr: *const AnyObject = image.map_or(std::ptr::null(), |img| {
        let raw: *const _ = img.as_cg_image();
        raw.cast::<AnyObject>()
    });
    let cg_scale: CGFloat = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    // SAFETY: `CALayer.contents` accepts `CGImageRef` or `nil`; `contentsScale` and `hidden` match `CALayer.h`.
    unsafe {
        let _: () = msg_send![layer, setContents: ptr];
        let _: () = msg_send![layer, setContentsScale: cg_scale];
        let _: () = msg_send![layer, setHidden: !visible];
    }
}

fn set_layer_frame(layer: &AnyObject, rect: Rect) {
    let frame = cg_rect(rect);
    // SAFETY: `CALayer.frame` takes `CGRect`.
    unsafe {
        let _: () = msg_send![layer, setFrame: frame];
    }
}

fn set_strip_translation(strip_layer: &AnyObject, width: f64, offset: f64) {
    let tx = strip_translation_x(width, offset);
    let xform = CaTransform3D::translation_x(tx);
    // SAFETY: `CALayer.transform` takes `CATransform3D`.
    unsafe {
        let _: () = msg_send![strip_layer, setTransform: xform];
    }
}

struct CurtainPanel {
    panel: Retained<UnconstrainedPanel>,
    root_layer: Retained<AnyObject>,
    strip_layer: Retained<AnyObject>,
    prev_layer: Retained<AnyObject>,
    curr_layer: Retained<AnyObject>,
    next_layer: Retained<AnyObject>,
    width: f64,
    height: f64,
}

impl CurtainPanel {
    fn create(mtm: MainThreadMarker) -> Option<Self> {
        let panel = UnconstrainedPanel::new(mtm, NSRect::ZERO);
        panel.setOpaque(true);
        panel.setHasShadow(false);
        panel.setIgnoresMouseEvents(true);
        // SAFETY: we retain `panel` inside `CurtainPanel` and release it on `Drop`.
        unsafe { panel.setReleasedWhenClosed(false) };
        // `NSWindowSharingNone` prevents ScreenCaptureKit from ever capturing this curtain.
        panel.setSharingType(NSWindowSharingType(0));
        panel.setBackgroundColor(Some(&NSColor::blackColor()));
        panel.setLevel(COVER_WINDOW_LEVEL as isize);
        panel.setAnimationBehavior(NSWindowAnimationBehavior::None);
        panel.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::Stationary
                | NSWindowCollectionBehavior::IgnoresCycle
                | NSWindowCollectionBehavior::FullScreenAuxiliary,
        );

        let view = NSView::initWithFrame(NSView::alloc(mtm), NSRect::ZERO);
        view.setWantsLayer(true);
        panel.setContentView(Some(&view));

        // SAFETY: `view` has `wantsLayer = true`, so `-[NSView layer]` returns its backing `CALayer`.
        let root_layer: Option<Retained<AnyObject>> = unsafe { msg_send![&*view, layer] };
        let root_layer = root_layer?;
        let black = CGColor::new_generic_rgb(0.0, 0.0, 0.0, 1.0);
        let backdrop = CGColor::new_generic_rgb(0.07, 0.07, 0.085, 1.0);
        // SAFETY: `+[CALayer layer]` returns an autoreleased `CALayer`.
        let strip_layer: Option<Retained<AnyObject>> = unsafe { msg_send![class!(CALayer), layer] };
        let strip_layer = strip_layer?;
        // SAFETY: `CALayer` property setters match `QuartzCore/CALayer.h`.
        unsafe {
            let _: () = msg_send![&*root_layer, setMasksToBounds: true];
            let _: () = msg_send![&*root_layer, setBackgroundColor: &*black];
            let _: () = msg_send![&*strip_layer, setMasksToBounds: false];
            let _: () = msg_send![&*root_layer, addSublayer: &*strip_layer];
        }

        let prev_layer = new_sublayer(&backdrop)?;
        let curr_layer = new_sublayer(&backdrop)?;
        let next_layer = new_sublayer(&backdrop)?;
        // SAFETY: `addSublayer:` takes a valid `CALayer *`.
        unsafe {
            let _: () = msg_send![&*strip_layer, addSublayer: &*prev_layer];
            let _: () = msg_send![&*strip_layer, addSublayer: &*curr_layer];
            let _: () = msg_send![&*strip_layer, addSublayer: &*next_layer];
        }

        Some(Self {
            panel,
            root_layer,
            strip_layer,
            prev_layer,
            curr_layer,
            next_layer,
            width: 1.0,
            height: 1.0,
        })
    }
}

/// Visual content for one workspace slot (`prev`, `curr`, or `next`) on the swipe curtain.
#[derive(Debug, Clone, Copy)]
pub enum SwipeSlot<'a> {
    /// No neighboring workspace in this direction (reveals pure black gutter during rubber-banding).
    Absent,
    /// Neighbor workspace exists, rendered with a neutral dark backdrop until captured.
    Backdrop,
    /// Workspace snapshot or desktop wallpaper texture.
    Image(&'a CapturedImage),
}

/// Texture slots for a swipe curtain presentation.
#[derive(Debug, Clone, Copy)]
pub struct SwipeSlots<'a> {
    pub prev: SwipeSlot<'a>,
    pub curr: SwipeSlot<'a>,
    pub next: SwipeSlot<'a>,
}

fn set_layer_slot(layer: &AnyObject, slot: SwipeSlot<'_>, scale: f64) {
    let (visible, image) = match slot {
        SwipeSlot::Absent => (false, None),
        SwipeSlot::Backdrop => (true, None),
        SwipeSlot::Image(img) => (true, Some(img)),
    };
    set_layer_image(layer, image, scale, visible);
}

/// Main-thread GPU-composited swipe curtain showing `[prev | curr | next]` workspace textures at 120fps.
pub struct SwipeOverlay {
    mtm: MainThreadMarker,
    panel: Option<CurtainPanel>,
    visible: bool,
    last_offset: Option<f64>,
}

impl SwipeOverlay {
    #[must_use]
    pub const fn new(mtm: MainThreadMarker) -> Self {
        Self {
            mtm,
            panel: None,
            visible: false,
            last_offset: None,
        }
    }

    /// Shows the swipe curtain over `viewport` (CoreGraphics global display points) with
    /// `[prev, curr, next]` workspace textures and positions them at `offset`.
    pub fn show(&mut self, viewport: Rect, scale: f64, slots: SwipeSlots<'_>, offset: f64) {
        if viewport.is_null() || viewport.width() <= 0.0 || viewport.height() <= 0.0 {
            return;
        }
        if self.panel.is_none() {
            self.panel = CurtainPanel::create(self.mtm);
        }
        let Some(p) = &mut self.panel else {
            return;
        };
        let frame = appkit_frame(viewport, primary_screen_height(self.mtm));
        p.width = viewport.width();
        p.height = viewport.height();
        p.panel.setFrame_display(ns_rect(frame), false);

        let base = slide_layer_frames(p.width, p.height, 0.0);
        ca_transaction_no_actions(|| {
            let root_rect = Rect::new(0.0, 0.0, p.width, p.height);
            set_layer_frame(&p.root_layer, root_rect);
            // Reset transform before setting strip frame so `strip_layer` bounds match `root_rect`.
            set_strip_translation(&p.strip_layer, p.width, 0.0);
            set_layer_frame(&p.strip_layer, root_rect);
            set_layer_slot(&p.prev_layer, slots.prev, scale);
            set_layer_slot(&p.curr_layer, slots.curr, scale);
            set_layer_slot(&p.next_layer, slots.next, scale);
            set_layer_frame(&p.prev_layer, base[0]);
            set_layer_frame(&p.curr_layer, base[1]);
            set_layer_frame(&p.next_layer, base[2]);
            set_strip_translation(&p.strip_layer, p.width, offset);
        });
        self.last_offset = Some(offset);
        if !self.visible {
            p.panel.orderFrontRegardless();
            self.visible = true;
        }
    }

    /// Updates the horizontal slide position via a single GPU `CATransform3D` uniform update
    /// on the strip container (zero CPU redraw, zero sublayer layout invalidation).
    pub fn update(&mut self, offset: f64) {
        let Some(p) = &self.panel else {
            return;
        };
        if !self.visible || self.last_offset == Some(offset) {
            return;
        }
        self.last_offset = Some(offset);
        ca_transaction_no_actions(|| {
            set_strip_translation(&p.strip_layer, p.width, offset);
        });
    }

    /// Hides the curtain and releases references to GPU workspace textures immediately.
    pub fn hide(&mut self) {
        self.visible = false;
        self.last_offset = None;
        let Some(p) = &self.panel else {
            return;
        };
        p.panel.orderOut(None);
        ca_transaction_no_actions(|| {
            set_layer_image(&p.prev_layer, None, 1.0, false);
            set_layer_image(&p.curr_layer, None, 1.0, false);
            set_layer_image(&p.next_layer, None, 1.0, false);
        });
    }
}

impl Drop for SwipeOverlay {
    fn drop(&mut self) {
        self.hide();
        if let Some(p) = self.panel.take() {
            p.panel.close();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{slide_layer_frames, strip_translation_x};

    #[test]
    fn slide_layer_frames_align_seamlessly_at_rest_and_full_slide() {
        let [prev, curr, next] = slide_layer_frames(1440.0, 868.0, 0.0);
        assert_eq!(prev.max_x(), curr.min_x());
        assert_eq!(curr.max_x(), next.min_x());
        assert_eq!(curr.origin.x, 0.0);
        assert_eq!(curr.size.width, 1440.0);

        let [_, _, next_at_one] = slide_layer_frames(1440.0, 868.0, 1.0);
        assert_eq!(next_at_one.origin.x, 0.0);
        assert_eq!(strip_translation_x(1440.0, 1.0), -1440.0);

        let [prev_at_neg_one, _, _] = slide_layer_frames(1440.0, 868.0, -1.0);
        assert_eq!(prev_at_neg_one.origin.x, 0.0);
        assert_eq!(strip_translation_x(1440.0, -1.0), 1440.0);
    }
}
