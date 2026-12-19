#![allow(unsafe_code)]

pub mod machine;

use std::collections::BTreeMap;

use gary_wm_types::{Rect, WindowId};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol};
use objc2::{MainThreadMarker, MainThreadOnly, class, define_class, msg_send};
use objc2_app_kit::{
    NSBackingStoreType, NSColor, NSPanel, NSResponder, NSScreen, NSView, NSWindow,
    NSWindowAnimationBehavior, NSWindowCollectionBehavior, NSWindowOrderingMode,
    NSWindowSharingType, NSWindowStyleMask,
};
use objc2_core_foundation::CGFloat;
use objc2_core_graphics::CGColor;
use objc2_foundation::{NSObject, NSPoint, NSRect, NSSize, ns_string};

pub use self::machine::{
    BorderPanelEffect, BorderPanelEffects, BorderPanelEvent, BorderPanelMachine, BorderPanelState,
    PanelSnapshot, PanelStyle, outer_frame,
};
use super::ui::appkit_frame;
use super::workspace::primary_screen_height;
use crate::spi::Connection;
use crate::spi::borders::{BorderColor, BorderOrder, move_overlay_window};
use crate::spi::covers::{
    COVER_WINDOW_LEVEL, CoverColor, CoverKey, CoverSpec, sanitize_cover_frame,
};

fn ns_rect(rect: Rect) -> NSRect {
    NSRect::new(
        NSPoint::new(rect.origin.x, rect.origin.y),
        NSSize::new(rect.size.width, rect.size.height),
    )
}

pub(crate) fn ca_transaction_no_actions(body: impl FnOnce()) {
    // SAFETY: `CATransaction` `+begin`, `+setDisableActions:`, `+commit` are standard QuartzCore APIs.
    unsafe {
        let _: () = msg_send![class!(CATransaction), begin];
        let _: () = msg_send![class!(CATransaction), setDisableActions: true];
    }
    body();
    // SAFETY: pairs with `+begin` above on the same thread.
    unsafe {
        let _: () = msg_send![class!(CATransaction), commit];
    }
}

define_class!(
    // SAFETY: `NSPanel` may be subclassed on the main thread; overriding `constrainFrameRect:toScreen:`
    // returns the requested frame verbatim so AppKit never clamps border/cover overlays below the menu bar.
    #[unsafe(super(NSPanel, NSWindow, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "GaryWmOverlayPanel"]
    pub(crate) struct OverlayPanel;

    // SAFETY: `NSObjectProtocol` has no additional requirements.
    unsafe impl NSObjectProtocol for OverlayPanel {}

    impl OverlayPanel {
        // SAFETY: signature matches `-[NSWindow constrainFrameRect:toScreen:]`.
        #[unsafe(method(constrainFrameRect:toScreen:))]
        fn constrain_frame_rect(&self, frame_rect: NSRect, _screen: Option<&NSScreen>) -> NSRect {
            frame_rect
        }
    }
);

impl OverlayPanel {
    pub(crate) fn new(mtm: MainThreadMarker, rect: NSRect) -> Retained<Self> {
        let style = NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel;
        // SAFETY: standard `NSWindow` designated initializer on an allocated `OverlayPanel`.
        unsafe {
            msg_send![
                Self::alloc(mtm),
                initWithContentRect: rect,
                styleMask: style,
                backing: NSBackingStoreType::Buffered,
                defer: false
            ]
        }
    }
}

/// GPU-composited border overlay backed by a single transparent, non-activating `NSPanel`
/// whose `CALayer` draws the continuous rounded border directly in WindowServer's Metal pipeline.
///
/// Transitions are governed by [`BorderPanelMachine`]: Z-order and visibility go through AppKit
/// (`orderWindow:relativeTo:` / `orderOut:`) so macOS 27's window coordinator honors both `Above`
/// and `Below`, while 120 Hz follow moves use async `SLSTransactionMoveWindowWithGroup`.
pub struct BorderPanel {
    panel: Retained<OverlayPanel>,
    layer: Retained<AnyObject>,
    window: WindowId,
    cid: i32,
    machine: BorderPanelMachine,
}

impl BorderPanel {
    /// Creates an initially hidden border panel on the main thread.
    #[must_use]
    pub fn create(mtm: MainThreadMarker) -> Option<Self> {
        let panel = OverlayPanel::new(
            mtm,
            NSRect::new(NSPoint::new(-9999.0, -9999.0), NSSize::new(1.0, 1.0)),
        );
        panel.setOpaque(false);
        panel.setBackgroundColor(Some(&NSColor::clearColor()));
        panel.setHasShadow(false);
        panel.setIgnoresMouseEvents(true);
        // SAFETY: `BorderPanel` retains `panel` and closes it cleanly in `Drop`.
        unsafe { panel.setReleasedWhenClosed(false) };
        panel.setAnimationBehavior(NSWindowAnimationBehavior::None);
        panel.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::Stationary
                | NSWindowCollectionBehavior::IgnoresCycle,
        );

        let view = NSView::initWithFrame(
            NSView::alloc(mtm),
            NSRect::new(NSPoint::ZERO, NSSize::new(1.0, 1.0)),
        );
        // SAFETY: `+[CALayer layer]` returns an autoreleased `CALayer`.
        let layer: Option<Retained<AnyObject>> = unsafe { msg_send![class!(CALayer), layer] };
        let layer = layer?;
        let curve = ns_string!("continuous");
        // SAFETY: `CALayer` property setters match `QuartzCore/CALayer.h`; `NSView.layer` takes `CALayer`.
        unsafe {
            let _: () = msg_send![&*layer, setCornerCurve: curve];
            let _: () = msg_send![&*layer, setMasksToBounds: false];
            let _: () = msg_send![&*view, setLayer: &*layer];
        }
        view.setWantsLayer(true);
        panel.setContentView(Some(&view));
        panel.orderOut(None);

        let raw = u32::try_from(panel.windowNumber()).ok()?;
        let window = WindowId::new(raw)?;
        let cid = Connection::main().id();
        Some(Self {
            panel,
            layer,
            window,
            cid,
            machine: BorderPanelMachine::new(),
        })
    }

    /// SkyLight `WindowId` of the backing border panel.
    #[must_use]
    pub const fn window(&self) -> WindowId {
        self.window
    }

    /// Updates frame, corner radius, border stroke, color, and Z-order relative to `target`.
    #[expect(
        clippy::too_many_arguments,
        reason = "explicit panel update parameters"
    )]
    pub fn update(
        &mut self,
        mtm: MainThreadMarker,
        target: WindowId,
        frame: Rect,
        corner_radius: i32,
        color: BorderColor,
        width: f64,
        order: BorderOrder,
    ) {
        let target_level = Connection::query().window_level(target).unwrap_or(0);
        let fx = self.machine.step(BorderPanelEvent::Update {
            target,
            target_level,
            frame,
            corner_radius,
            color,
            width,
            order,
        });
        debug_assert!(self.machine.check_invariants().is_ok());
        self.apply_effects(mtm, &fx);
    }

    /// Updates stroke style and geometry of an already-shown border panel without re-ordering it
    /// in AppKit's window coordinator.
    pub fn restyle(
        &mut self,
        mtm: MainThreadMarker,
        frame: Rect,
        corner_radius: i32,
        color: BorderColor,
        width: f64,
    ) {
        let fx = self.machine.step(BorderPanelEvent::Restyle {
            frame,
            corner_radius,
            color,
            width,
        });
        debug_assert!(self.machine.check_invariants().is_ok());
        self.apply_effects(mtm, &fx);
    }

    /// Repositions and reorders the border relative to `target` without changing stroke style.
    pub fn place(
        &mut self,
        mtm: MainThreadMarker,
        target: WindowId,
        frame: Rect,
        width: f64,
        order: BorderOrder,
    ) {
        let target_level = Connection::query().window_level(target).unwrap_or(0);
        let fx = self.machine.step(BorderPanelEvent::Place {
            target,
            target_level,
            frame,
            width,
            order,
        });
        debug_assert!(self.machine.check_invariants().is_ok());
        self.apply_effects(mtm, &fx);
    }

    /// Tracks `frame`'s origin during window movement via an async SkyLight transaction with zero
    /// `CATransaction` or AppKit window-coordinator overhead.
    pub fn follow(&mut self, mtm: MainThreadMarker, frame: Rect, width: f64) {
        let fx = self.machine.step(BorderPanelEvent::Follow { frame, width });
        debug_assert!(self.machine.check_invariants().is_ok());
        self.apply_effects(mtm, &fx);
    }

    /// Orders the border panel off-screen.
    pub fn hide(&mut self) {
        let fx = self.machine.step(BorderPanelEvent::Hide);
        debug_assert!(self.machine.check_invariants().is_ok());
        for &effect in &fx {
            if matches!(effect, BorderPanelEffect::OrderOut) {
                self.panel.orderOut(None);
            }
        }
    }

    fn apply_effects(&self, mtm: MainThreadMarker, effects: &[BorderPanelEffect]) {
        if effects.is_empty() {
            return;
        }
        let needs_ca = effects.iter().any(|e| {
            matches!(
                e,
                BorderPanelEffect::SetFrame { .. }
                    | BorderPanelEffect::SetBorderWidth(_)
                    | BorderPanelEffect::SetCornerRadius(_)
                    | BorderPanelEffect::SetBorderColor(_)
            )
        });
        let apply_all = || {
            for &effect in effects {
                match effect {
                    BorderPanelEffect::SetFrame { outer } => {
                        let appkit = appkit_frame(outer, primary_screen_height(mtm));
                        self.panel.setFrame_display(ns_rect(appkit), false);
                    }
                    BorderPanelEffect::SetBorderWidth(w) => {
                        let w: CGFloat = w;
                        // SAFETY: `CALayer.borderWidth` accepts `CGFloat`.
                        unsafe {
                            let _: () = msg_send![&*self.layer, setBorderWidth: w];
                        }
                    }
                    BorderPanelEffect::SetCornerRadius(r) => {
                        let r: CGFloat = r;
                        // SAFETY: `CALayer.cornerRadius` accepts `CGFloat`.
                        unsafe {
                            let _: () = msg_send![&*self.layer, setCornerRadius: r];
                        }
                    }
                    BorderPanelEffect::SetBorderColor(color) => {
                        let cg = CGColor::new_srgb(color.red, color.green, color.blue, color.alpha);
                        // SAFETY: `CALayer.borderColor` takes `CGColorRef` and retains it.
                        unsafe {
                            let _: () = msg_send![&*self.layer, setBorderColor: &*cg];
                        }
                    }
                    BorderPanelEffect::SetLevel(level) => {
                        self.panel.setLevel(isize::try_from(level).unwrap_or(0));
                    }
                    BorderPanelEffect::OrderRelative { mode, target } => {
                        let ns_mode = match mode {
                            BorderOrder::Below => NSWindowOrderingMode::Below,
                            BorderOrder::Above => NSWindowOrderingMode::Above,
                        };
                        let target_num = isize::try_from(target.get()).unwrap_or(0);
                        self.panel.orderWindow_relativeTo(ns_mode, target_num);
                    }
                    BorderPanelEffect::OrderOut => {
                        self.panel.orderOut(None);
                    }
                    BorderPanelEffect::MoveOverlay { .. } => {}
                }
            }
        };
        if needs_ca {
            ca_transaction_no_actions(apply_all);
        } else {
            apply_all();
        }
        for &effect in effects {
            if let BorderPanelEffect::MoveOverlay { origin } = effect {
                move_overlay_window(self.cid, self.window, origin);
            }
        }
    }
}

impl Drop for BorderPanel {
    fn drop(&mut self) {
        self.panel.orderOut(None);
        self.panel.close();
    }
}

struct CoverPanel {
    panel: Retained<OverlayPanel>,
    frame: Rect,
    color: CoverColor,
}

impl CoverPanel {
    fn create(mtm: MainThreadMarker, frame: Rect, color: CoverColor) -> Self {
        let appkit = appkit_frame(frame, primary_screen_height(mtm));
        let panel = OverlayPanel::new(mtm, ns_rect(appkit));
        panel.setOpaque(true);
        panel.setHasShadow(false);
        panel.setIgnoresMouseEvents(true);
        // SAFETY: `CoverPanel` retains `panel` and closes it cleanly in `Drop`.
        unsafe { panel.setReleasedWhenClosed(false) };
        panel.setSharingType(NSWindowSharingType(0));
        panel.setLevel(COVER_WINDOW_LEVEL as isize);
        panel.setAnimationBehavior(NSWindowAnimationBehavior::None);
        panel.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::Stationary
                | NSWindowCollectionBehavior::IgnoresCycle,
        );
        let ns_color = NSColor::colorWithSRGBRed_green_blue_alpha(
            color.red,
            color.green,
            color.blue,
            color.alpha,
        );
        panel.setBackgroundColor(Some(&ns_color));
        panel.orderFrontRegardless();
        Self {
            panel,
            frame,
            color,
        }
    }

    fn update(&mut self, mtm: MainThreadMarker, frame: Rect, color: CoverColor) {
        if self.frame == frame && self.color == color {
            return;
        }
        ca_transaction_no_actions(|| {
            if self.frame != frame {
                let appkit = appkit_frame(frame, primary_screen_height(mtm));
                self.panel.setFrame_display(ns_rect(appkit), false);
                self.frame = frame;
            }
            if self.color != color {
                let ns_color = NSColor::colorWithSRGBRed_green_blue_alpha(
                    color.red,
                    color.green,
                    color.blue,
                    color.alpha,
                );
                self.panel.setBackgroundColor(Some(&ns_color));
                self.color = color;
            }
        });
    }
    fn show(&mut self, mtm: MainThreadMarker, frame: Rect, color: CoverColor) {
        self.update(mtm, frame, color);
        self.panel.orderFrontRegardless();
    }

    fn hide(&self) {
        self.panel.orderOut(None);
    }
}

impl Drop for CoverPanel {
    fn drop(&mut self) {
        self.panel.orderOut(None);
        self.panel.close();
    }
}

const MAX_POOLED_COVERS: usize = 8;

/// GPU-composited corner sliver cover set backed by tiny solid-color `NSPanel`s so parking/unparking
/// never invokes software `SLWindowContextCreate` or `SLSDeviceLock` on the main thread.
#[derive(Default)]
pub struct CoverPanelSet {
    covers: BTreeMap<CoverKey, CoverPanel>,
    hidden: Vec<CoverPanel>,
}

impl CoverPanelSet {
    /// Creates an empty cover panel set.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            covers: BTreeMap::new(),
            hidden: Vec::new(),
        }
    }

    /// Reconciles active corner cover panels against `desired`, pooling hidden panels across
    /// workspace switches to avoid repeated `NSPanel` creation and teardown.
    pub fn sync(&mut self, mtm: MainThreadMarker, desired: &[CoverSpec]) {
        let mut wanted = BTreeMap::new();
        for spec in desired {
            if let Some(frame) = sanitize_cover_frame(spec.frame) {
                wanted.insert(spec.key.clone(), (frame, spec.color));
            }
        }
        let stale: Vec<CoverKey> = self
            .covers
            .keys()
            .filter(|k| !wanted.contains_key(*k))
            .cloned()
            .collect();
        for key in stale {
            if let Some(panel) = self.covers.remove(&key)
                && self.hidden.len() < MAX_POOLED_COVERS
            {
                panel.hide();
                self.hidden.push(panel);
            }
        }
        for (key, (frame, color)) in wanted {
            if let Some(existing) = self.covers.get_mut(&key) {
                existing.update(mtm, frame, color);
            } else if let Some(mut pooled) = self.hidden.pop() {
                pooled.show(mtm, frame, color);
                self.covers.insert(key, pooled);
            } else {
                self.covers
                    .insert(key, CoverPanel::create(mtm, frame, color));
            }
        }
    }

    /// Removes and closes all corner cover panels.
    pub fn clear(&mut self) {
        self.covers.clear();
        self.hidden.clear();
    }
}
