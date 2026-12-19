use gary_wm_types::{Rect, WindowId};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly, class, msg_send};
use objc2_app_kit::{
    NSColor, NSView, NSWindowAnimationBehavior, NSWindowCollectionBehavior, NSWindowOrderingMode,
};
use objc2_core_foundation::CGFloat;
use objc2_foundation::{NSPoint, NSRect, NSSize, ns_string};

use crate::appkit::border_panel::{OverlayPanel, ca_transaction_no_actions};
use crate::appkit::workspace::primary_screen_height;

const PLACEHOLDER_LINE_WIDTH: f64 = 3.0;

/// Converts a top-left CoreGraphics rectangle into AppKit bottom-left screen coordinates.
#[must_use]
pub fn appkit_frame(rect: Rect, primary_height: f64) -> Rect {
    Rect::new(
        rect.min_x(),
        primary_height - rect.max_y(),
        rect.width(),
        rect.height(),
    )
}

/// Plain-data specification of drag placeholder overlays.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PlaceholderSpec {
    Hidden,
    Shown {
        home: Rect,
        target: Option<Rect>,
        below: WindowId,
        radius: f64,
    },
}

fn ns_rect(rect: Rect) -> NSRect {
    NSRect::new(
        NSPoint::new(rect.origin.x, rect.origin.y),
        NSSize::new(rect.size.width, rect.size.height),
    )
}

#[derive(Clone, Copy)]
enum PlaceholderTint {
    SecondaryLabel,
    ControlAccent,
}

#[derive(Clone, Copy)]
struct PlaceholderLook {
    tint: PlaceholderTint,
    fill: f64,
    stroke: f64,
}

impl PlaceholderLook {
    const HOME: Self = Self {
        tint: PlaceholderTint::SecondaryLabel,
        fill: 0.06,
        stroke: 0.45,
    };
    const TARGET: Self = Self {
        tint: PlaceholderTint::ControlAccent,
        fill: 0.2,
        stroke: 0.9,
    };
}

struct PlaceholderPanel {
    panel: Retained<OverlayPanel>,
    layer: Retained<AnyObject>,
    look: PlaceholderLook,
    frame: Rect,
    radius: f64,
}

impl PlaceholderPanel {
    fn new(mtm: MainThreadMarker, look: PlaceholderLook) -> Option<Self> {
        let panel = OverlayPanel::new(mtm, NSRect::ZERO);
        // SAFETY: Rust owns the panel through `Retained`; a panel released by `close` as well would be released twice.
        unsafe { panel.setReleasedWhenClosed(false) };
        panel.setOpaque(false);
        panel.setBackgroundColor(Some(&NSColor::clearColor()));
        panel.setHasShadow(false);
        panel.setIgnoresMouseEvents(true);
        panel.setAnimationBehavior(NSWindowAnimationBehavior::None);
        panel.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::IgnoresCycle
                | NSWindowCollectionBehavior::Transient,
        );

        let view = NSView::initWithFrame(
            NSView::alloc(mtm),
            NSRect::new(NSPoint::ZERO, NSSize::new(1.0, 1.0)),
        );
        // SAFETY: `+[CALayer layer]` returns an autoreleased `CALayer`.
        let layer: Option<Retained<AnyObject>> = unsafe { msg_send![class!(CALayer), layer] };
        let layer = layer?;
        let curve = ns_string!("continuous");
        let stroke_w: CGFloat = PLACEHOLDER_LINE_WIDTH;
        // SAFETY: `CALayer` property setters match `QuartzCore/CALayer.h`; `NSView.layer` takes `CALayer`.
        unsafe {
            let _: () = msg_send![&*layer, setCornerCurve: curve];
            let _: () = msg_send![&*layer, setBorderWidth: stroke_w];
            let _: () = msg_send![&*layer, setMasksToBounds: true];
            let _: () = msg_send![&*view, setLayer: &*layer];
        }
        view.setWantsLayer(true);
        panel.setContentView(Some(&view));
        panel.orderOut(None);

        Some(Self {
            panel,
            layer,
            look,
            frame: Rect::ZERO,
            radius: -1.0,
        })
    }

    fn apply_colors(&self) {
        let tint = match self.look.tint {
            PlaceholderTint::SecondaryLabel => NSColor::secondaryLabelColor(),
            PlaceholderTint::ControlAccent => NSColor::controlAccentColor(),
        };
        let fill = tint.colorWithAlphaComponent(self.look.fill).CGColor();
        let stroke = tint.colorWithAlphaComponent(self.look.stroke).CGColor();
        // SAFETY: `CALayer.backgroundColor` and `borderColor` retain their `CGColorRef`.
        unsafe {
            let _: () = msg_send![&*self.layer, setBackgroundColor: &*fill];
            let _: () = msg_send![&*self.layer, setBorderColor: &*stroke];
        }
    }

    fn place(&mut self, rect: Rect, primary_height: f64, below: WindowId, radius: f64) {
        let wanted = appkit_frame(rect, primary_height);
        let r = if radius.is_finite() {
            radius.max(0.0)
        } else {
            0.0
        };
        if self.panel.isVisible() && self.frame == wanted && self.radius == r {
            return;
        }
        ca_transaction_no_actions(|| {
            if self.frame != wanted {
                self.panel.setFrame_display(ns_rect(wanted), false);
            }
            if self.radius != r {
                let cg_r: CGFloat = r;
                // SAFETY: `CALayer.cornerRadius` takes `CGFloat`.
                unsafe {
                    let _: () = msg_send![&*self.layer, setCornerRadius: cg_r];
                }
                self.radius = r;
            }
            // Refresh dynamic NSColor CGColors so light/dark and accent changes take effect immediately.
            self.apply_colors();
        });
        let number = isize::try_from(below.get()).unwrap_or(0);
        self.panel
            .orderWindow_relativeTo(NSWindowOrderingMode::Below, number);
        self.frame = wanted;
    }

    fn hide(&self) {
        if self.panel.isVisible() {
            self.panel.orderOut(None);
        }
    }

    fn close(self) {
        self.hide();
        self.panel.close();
    }
}

/// Manages the non-activating GPU `CALayer` home and target drag placeholder panels.
pub struct PlaceholderPanels {
    mtm: MainThreadMarker,
    home: Option<PlaceholderPanel>,
    target: Option<PlaceholderPanel>,
}

impl PlaceholderPanels {
    /// Creates an initially hidden placeholder panel set.
    #[must_use]
    pub fn new(mtm: MainThreadMarker) -> Self {
        Self {
            mtm,
            home: None,
            target: None,
        }
    }

    /// Applies `spec`, creating, positioning, or hiding the panels as needed.
    pub fn apply(&mut self, spec: PlaceholderSpec) {
        let mtm = self.mtm;
        match spec {
            PlaceholderSpec::Hidden => {
                if let Some(panel) = &self.home {
                    panel.hide();
                }
                if let Some(panel) = &self.target {
                    panel.hide();
                }
            }
            PlaceholderSpec::Shown {
                home,
                target,
                below,
                radius,
            } => {
                let primary_height = primary_screen_height(mtm);
                if self.home.is_none() {
                    self.home = PlaceholderPanel::new(mtm, PlaceholderLook::HOME);
                }
                if let Some(panel) = &mut self.home {
                    panel.place(home, primary_height, below, radius);
                }
                match target {
                    Some(rect) => {
                        if self.target.is_none() {
                            self.target = PlaceholderPanel::new(mtm, PlaceholderLook::TARGET);
                        }
                        if let Some(panel) = &mut self.target {
                            panel.place(rect, primary_height, below, radius);
                        }
                    }
                    None => {
                        if let Some(panel) = &self.target {
                            panel.hide();
                        }
                    }
                }
            }
        }
    }

    /// Closes and releases both placeholder panels.
    pub fn close_all(&mut self) {
        if let Some(panel) = self.home.take() {
            panel.close();
        }
        if let Some(panel) = self.target.take() {
            panel.close();
        }
    }
}

impl Drop for PlaceholderPanels {
    fn drop(&mut self) {
        self.close_all();
    }
}
