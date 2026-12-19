use super::connection::{Connection, FLOATING_TAG, IGNORES_MOUSE_TAG, as_ref, owned};
use super::ffi::*;
use super::symbols;
use gary_wm_types::{Point, Rect, Size, WindowId};
use objc2_core_foundation::{
    CFDictionary, CFNumber, CFRetained, CFString, CGPoint, CGRect, CGSize,
};
use objc2_core_graphics::{CGContext as C, CGMutablePath as P};
use std::f64::consts::PI;
use std::ffi::c_int;
use std::ptr::{self, NonNull};

pub const EDGES: usize = 4;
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BorderError;
err_impl! { BorderError => |_s, f| f.write_str("borders: could not create border windows"); }

pub fn fitted_radius(r: Rect, radius: f64) -> f64 {
    radius.min(r.size.width.min(r.size.height) / 2.0).max(0.0)
}
pub fn layout_edges(s: Size, outer_r: f64, w: f64) -> [Rect; EDGES] {
    let cap = w.max(outer_r).ceil();
    if 2.0 * cap >= s.height {
        return [
            Rect::new(0.0, 0.0, s.width, s.height),
            Rect::ZERO,
            Rect::ZERO,
            Rect::ZERO,
        ];
    }
    let side = s.height - 2.0 * cap;
    [
        Rect::new(0.0, 0.0, s.width, cap),
        Rect::new(0.0, s.height - cap, s.width, cap),
        Rect::new(0.0, cap, w, side),
        Rect::new(s.width - w, cap, w, side),
    ]
}

pub(crate) fn order_overlay_window(
    cid: c_int,
    window: WindowId,
    target: WindowId,
    order: BorderOrder,
) {
    let mut level = 0i32;
    // SAFETY: local out-pointer.
    unsafe { SLSGetWindowLevel(cid, target.get(), &raw mut level) };
    let set_sub = symbols::transaction_set_sub_level().ok();
    let sub = symbols::window_sub_level()
        .ok()
        .filter(|_| set_sub.is_some())
        .map(|g| {
            // SAFETY: resolved SkyLight symbol; plain values in.
            unsafe { g(cid, target.get()) }
        });
    let ord = match order {
        BorderOrder::Below => -1,
        BorderOrder::Above => 1,
    };
    commit_transaction(cid, |tx| {
        // SAFETY: live transaction, owned overlay window, and target window ID.
        unsafe {
            SLSTransactionSetWindowLevel(tx, window.get(), level);
            if let Some((set, s)) = set_sub.zip(sub) {
                set(tx, window.get(), s);
            }
            SLSTransactionOrderWindow(tx, window.get(), ord, target.get());
        }
    });
}

pub(crate) fn hide_overlay_window(cid: c_int, window: WindowId) {
    commit_transaction(cid, |tx| {
        // SAFETY: live transaction and owned overlay window.
        unsafe {
            SLSTransactionOrderWindow(tx, window.get(), 0, 0);
        }
    });
}

pub(crate) fn move_overlay_window(cid: c_int, window: WindowId, origin: Point) {
    commit_transaction(cid, |tx| {
        // SAFETY: live transaction and owned overlay window.
        unsafe {
            SLSTransactionMoveWindowWithGroup(tx, window.get(), CGPoint::new(origin.x, origin.y));
        }
    });
}

#[derive(Debug)]
pub struct Border {
    windows: [WindowId; EDGES],
    edges: [Rect; EDGES],
    cid: c_int,
}
impl Border {
    pub fn create(scale: f64) -> Result<Self, BorderError> {
        let (cid, mut ws) = (Connection::main().id(), Vec::with_capacity(EDGES));
        for _ in 0..EDGES {
            let Some(w) = create_overlay_window(cid, scale, FLOATING_TAG | IGNORES_MOUSE_TAG)
            else {
                release(cid, &ws);
                return Err(BorderError);
            };
            ws.push(w);
        }
        let windows = <[WindowId; EDGES]>::try_from(ws).map_err(|_| BorderError)?;
        Ok(Self {
            windows,
            edges: [Rect::ZERO; EDGES],
            cid,
        })
    }
    #[must_use]
    pub const fn windows(&self) -> [WindowId; EDGES] {
        self.windows
    }
    #[must_use]
    pub fn owns(&self, window: WindowId) -> bool {
        self.windows.contains(&window)
    }
    pub fn update(
        &mut self,
        target: WindowId,
        frame: Rect,
        corner_radius: i32,
        color: BorderColor,
        width: f64,
        order: BorderOrder,
    ) {
        let outer = frame.inset_by(-width, -width);
        let bounds = Rect::new(0.0, 0.0, outer.size.width, outer.size.height);
        let r = f64::from(corner_radius);
        let outer_r = fitted_radius(bounds, r + width);
        let old = self.edges;
        self.edges = layout_edges(outer.size, outer_r, width);
        let ring = build_ring(bounds, r, outer_r, width);
        let _update = UpdateGuard::disable(self.cid);
        for i in 0..EDGES {
            let (w, e) = (self.windows[i], self.edges[i]);
            if e.is_empty() {
                continue;
            }
            if old[i].size != e.size {
                let r = Rect::new(0.0, 0.0, e.size.width, e.size.height);
                let Some(reg) = region(r) else { continue };
                // SAFETY: owned window and live region.
                unsafe { SLSSetWindowShape(self.cid, w.get(), 0.0, 0.0, as_ref(&*reg)) };
            }
            draw(self.cid, w, e, &ring, color);
        }
        self.move_edges(outer.origin, Some((target, order)));
    }
    pub fn place(&self, target: WindowId, frame: Rect, width: f64, order: BorderOrder) {
        self.move_edges(frame.inset_by(-width, -width).origin, Some((target, order)));
    }
    pub fn follow(&self, frame: Rect, width: f64) {
        self.move_edges(frame.inset_by(-width, -width).origin, None);
    }
    pub fn hide(&self) {
        self.commit(|tx| {
            // SAFETY: live transaction and owned border windows.
            unsafe {
                for w in self.windows {
                    SLSTransactionOrderWindow(tx, w.get(), 0, 0);
                }
            }
        });
    }
    fn move_edges(&self, o: Point, reorder: Option<(WindowId, BorderOrder)>) {
        let z = reorder.map(|(target, order)| {
            let mut level = 0i32;
            // SAFETY: local out-pointer.
            unsafe { SLSGetWindowLevel(self.cid, target.get(), &raw mut level) };
            let set_sub = symbols::transaction_set_sub_level().ok();
            let sub = symbols::window_sub_level()
                .ok()
                .filter(|_| set_sub.is_some())
                .map(|g| {
                    // SAFETY: resolved SkyLight symbol; plain values in.
                    unsafe { g(self.cid, target.get()) }
                });
            let ord = match order {
                BorderOrder::Below => -1,
                BorderOrder::Above => 1,
            };
            (target.get(), level, set_sub.zip(sub), ord)
        });
        self.commit(|tx| {
            // SAFETY: live transaction and owned windows / target window ID.
            unsafe {
                for (&w, &e) in self.windows.iter().zip(&self.edges) {
                    if e.is_empty() {
                        if z.is_some() {
                            SLSTransactionOrderWindow(tx, w.get(), 0, 0);
                        }
                        continue;
                    }
                    let pt = CGPoint::new(o.x + e.origin.x, o.y + e.origin.y);
                    SLSTransactionMoveWindowWithGroup(tx, w.get(), pt);
                    if let Some((tgt, level, sub, ord)) = z {
                        SLSTransactionSetWindowLevel(tx, w.get(), level);
                        if let Some((set, s)) = sub {
                            set(tx, w.get(), s);
                        }
                        SLSTransactionOrderWindow(tx, w.get(), ord, tgt);
                    }
                }
            }
        });
    }
    fn commit(&self, fill: impl FnOnce(CfRef)) {
        commit_transaction(self.cid, fill);
    }
}

pub(super) fn commit_transaction(cid: c_int, fill: impl FnOnce(CfRef)) {
    // SAFETY: Create call returning +1 transaction object.
    let Some(tx) = (unsafe { owned(SLSTransactionCreate(cid)) }) else {
        return;
    };
    let raw = as_ref(&*tx);
    fill(raw);
    // SAFETY: live transaction; async commit (0) avoids blocking main thread on WindowServer.
    unsafe { SLSTransactionCommit(raw, 0) };
}
pub(super) struct UpdateGuard(c_int);
impl UpdateGuard {
    pub(super) fn disable(cid: c_int) -> Option<Self> {
        // SAFETY: `cid` is a valid SkyLight connection ID; paired with `SLSReenableUpdate` in `Drop`.
        (unsafe { SLSDisableUpdate(cid) } == SUCCESS).then_some(Self(cid))
    }
}
impl Drop for UpdateGuard {
    fn drop(&mut self) {
        // SAFETY: `self.0` had a matching successful `SLSDisableUpdate` call.
        unsafe { SLSReenableUpdate(self.0) };
    }
}

impl Drop for Border {
    fn drop(&mut self) {
        release(self.cid, &self.windows);
    }
}

fn release(cid: c_int, ws: &[WindowId]) {
    // SAFETY: release owned border windows.
    unsafe {
        for &w in ws {
            SLSReleaseWindow(cid, w.get());
        }
    }
}
pub(super) fn cg_rect(r: Rect) -> CGRect {
    CGRect::new(
        CGPoint::new(r.origin.x, r.origin.y),
        CGSize::new(r.size.width, r.size.height),
    )
}
pub(super) fn region(rect: Rect) -> Option<CFRetained<objc2_core_foundation::CFType>> {
    let (mut f, mut reg) = (cg_rect(rect), ptr::null());
    // SAFETY: local pointers; CGSNewRegionWithRect returns +1 region.
    unsafe {
        CGSNewRegionWithRect(&raw mut f, &raw mut reg);
        owned(reg)
    }
}
pub(super) fn create_overlay_window(cid: c_int, scale: f64, mut tags: u64) -> Option<WindowId> {
    let reg = region(Rect::new(0.0, 0.0, 1.0, 1.0))?;
    let mut raw = 0u32;
    let k = CFString::from_static_str("com.apple.WindowShadowDensity");
    let z = CFNumber::new_i32(0);
    let shadow = CFDictionary::<CFString, CFNumber>::from_slices(&[&*k], &[&*z]);
    // SAFETY: live region, local out-pointers, owned window ID, and live shadow dictionary.
    unsafe {
        if SLSNewWindow(
            cid,
            BACKING_STORE_BUFFERED,
            -9999.0,
            -9999.0,
            as_ref(&*reg),
            &raw mut raw,
        ) != SUCCESS
        {
            return None;
        }
        let w = WindowId::new(raw)?;
        SLSSetWindowResolution(cid, w.get(), scale);
        SLSSetWindowTags(cid, w.get(), &raw mut tags, 64);
        SLSSetWindowOpacity(cid, w.get(), false);
        SLSWindowSetShadowProperties(w.get(), as_ref(&*shadow));
        Some(w)
    }
}
pub(super) fn draw_window_context(
    cid: c_int,
    window: WindowId,
    size: Size,
    draw_body: impl FnOnce(Option<&C>, CGRect),
) {
    // SAFETY: owned window; `SLWindowContextCreate` returns a +1 `CGContext` or NULL.
    let Some(ctx) = (unsafe {
        NonNull::new(
            SLWindowContextCreate(cid, window.get(), ptr::null())
                .cast_mut()
                .cast::<C>(),
        )
        .map(|p| CFRetained::from_raw(p))
    }) else {
        return;
    };
    let c = Some(&*ctx);
    let bounds = cg_rect(Rect::new(0.0, 0.0, size.width, size.height));
    C::clear_rect(c, bounds);
    draw_body(c, bounds);
    C::flush(c);
    drop(ctx);
    // SAFETY: owned window; NULL flushes the entire window content region.
    unsafe { SLSFlushWindowContentRegion(cid, window.get(), ptr::null_mut()) };
}
fn build_ring(b: Rect, radius: f64, outer_r: f64, width: f64) -> CFRetained<P> {
    let path = P::new();
    let (p, n) = (Some(&*path), ptr::null());
    // SAFETY: live CGMutablePath and NULL transform.
    unsafe {
        if outer_r <= width {
            P::add_rounded_rect(p, n, cg_rect(b), outer_r, outer_r);
        } else {
            let (x0, x1, y0, y1) = (
                b.min_x() + outer_r,
                b.max_x() - outer_r,
                b.min_y() + outer_r,
                b.max_y() - outer_r,
            );
            const CORNER_STEPS: u32 = 16;
            for (c, (cx, cy)) in (0u32..).zip([(x1, y1), (x0, y1), (x0, y0), (x1, y0)]) {
                for step in 0..=CORNER_STEPS {
                    let deg =
                        f64::from(c) * 90.0 + f64::from(step) * (90.0 / f64::from(CORNER_STEPS));
                    let a = deg * PI / 180.0;
                    let r = outer_r + 0.05 * width * (2.0 * a).sin().powi(2);
                    let (x, y) = (cx + r * a.cos(), cy + r * a.sin());
                    if c == 0 && step == 0 {
                        P::move_to_point(p, n, x, y);
                    } else {
                        P::add_line_to_point(p, n, x, y);
                    }
                }
            }
            P::close_subpath(p);
        }
        let inner = b.inset_by(width, width);
        let ir = fitted_radius(inner, radius);
        P::add_rounded_rect(p, n, cg_rect(inner), ir, ir);
    }
    path
}
fn draw(cid: c_int, window: WindowId, edge: Rect, ring: &P, col: BorderColor) {
    draw_window_context(cid, window, edge.size, |c, _| {
        C::save_g_state(c);
        C::translate_ctm(c, 0.0, edge.size.height);
        C::scale_ctm(c, 1.0, -1.0);
        C::translate_ctm(c, -edge.origin.x, -edge.origin.y);
        C::set_rgb_fill_color(c, col.red, col.green, col.blue, col.alpha);
        C::add_path(c, Some(ring));
        C::eo_fill_path(c);
        C::restore_g_state(c);
    });
}
