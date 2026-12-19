use std::cell::Cell;

use gary_wm_types::{Rect, WindowId};
use objc2::rc::Retained;
use objc2::runtime::NSObjectProtocol;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSBackingStoreType, NSBezierPath, NSColor, NSPanel, NSResponder, NSView,
    NSWindowAnimationBehavior, NSWindowCollectionBehavior, NSWindowOrderingMode, NSWindowStyleMask,
};
use objc2_foundation::{NSObject, NSPoint, NSRect, NSSize};

use crate::appkit::guarded;
use crate::appkit::workspace::primary_screen_height;

const PLACEHOLDER_DEFAULT_RADIUS: f64 = 10.0;
const PLACEHOLDER_INSET: f64 = 1.5;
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

fn rect_from_ns(frame: NSRect) -> Rect {
    Rect::new(
        frame.origin.x,
        frame.origin.y,
        frame.size.width,
        frame.size.height,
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

struct PlaceholderViewIvars {
    look: PlaceholderLook,
    radius: Cell<f64>,
}

define_class!(
    // SAFETY: `NSView` may be subclassed to draw; this class overrides only `drawRect:` and has no `Drop`.
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "GaryWmUiPlaceholderView"]
    #[ivars = PlaceholderViewIvars]
    struct PlaceholderOutlineView;

    // SAFETY: `NSObjectProtocol` has no safety requirements.
    unsafe impl NSObjectProtocol for PlaceholderOutlineView {}

    impl PlaceholderOutlineView {
        // SAFETY: `drawRect:` takes the dirty rect and returns nothing, as `NSView` declares it.
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let _ = guarded(|| self.draw());
        }
    }
);

impl PlaceholderOutlineView {
    fn new(mtm: MainThreadMarker, look: PlaceholderLook) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(PlaceholderViewIvars {
            look,
            radius: Cell::new(PLACEHOLDER_DEFAULT_RADIUS),
        });
        // SAFETY: `-[NSView initWithFrame:]` takes a rect and returns an initialized view.
        unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] }
    }

    fn draw(&self) {
        let iv = self.ivars();
        let radius = iv.radius.get();
        let inset = rect_from_ns(self.bounds()).inset_by(PLACEHOLDER_INSET, PLACEHOLDER_INSET);
        let path =
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(ns_rect(inset), radius, radius);
        let tint = match iv.look.tint {
            PlaceholderTint::SecondaryLabel => NSColor::secondaryLabelColor(),
            PlaceholderTint::ControlAccent => NSColor::controlAccentColor(),
        };
        tint.colorWithAlphaComponent(iv.look.fill).setFill();
        path.fill();
        path.setLineWidth(PLACEHOLDER_LINE_WIDTH);
        tint.colorWithAlphaComponent(iv.look.stroke).setStroke();
        path.stroke();
    }

    fn set_radius(&self, radius: f64) {
        let cell = &self.ivars().radius;
        if cell.get() != radius {
            cell.set(radius);
            self.setNeedsDisplay(true);
        }
    }
}

struct PlaceholderPanel {
    panel: Retained<NSPanel>,
    view: Retained<PlaceholderOutlineView>,
    frame: Rect,
}

impl PlaceholderPanel {
    fn new(mtm: MainThreadMarker, look: PlaceholderLook) -> Self {
        let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
            NSPanel::alloc(mtm),
            NSRect::ZERO,
            NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
            NSBackingStoreType::Buffered,
            true,
        );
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
        let view = PlaceholderOutlineView::new(mtm, look);
        panel.setContentView(Some(&view));
        Self {
            panel,
            view,
            frame: Rect::ZERO,
        }
    }

    fn place(&mut self, rect: Rect, primary_height: f64, below: WindowId, radius: f64) {
        self.view.set_radius(radius);
        let wanted = appkit_frame(rect, primary_height);
        if self.panel.isVisible() && self.frame == wanted {
            return;
        }
        self.panel.setFrame_display(ns_rect(wanted), true);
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

/// Manages the non-activating home and target drag placeholder panels.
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
                self.home
                    .get_or_insert_with(|| PlaceholderPanel::new(mtm, PlaceholderLook::HOME))
                    .place(home, primary_height, below, radius);
                match target {
                    Some(rect) => self
                        .target
                        .get_or_insert_with(|| PlaceholderPanel::new(mtm, PlaceholderLook::TARGET))
                        .place(rect, primary_height, below, radius),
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
