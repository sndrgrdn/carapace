#![allow(unsafe_code)]
use crate::support::{self, cf_array_items};
use gary_wm_types::{Pid, Rect, WindowId};
use objc2_core_foundation::{CFDictionary, CFNumber, CFString, CFType, CGRect};
use objc2_core_graphics::{
    CGRectMakeWithDictionaryRepresentation, CGWindowListCopyWindowInfo, CGWindowListOption,
    kCGWindowAlpha, kCGWindowBounds, kCGWindowLayer, kCGWindowNumber, kCGWindowOwnerName,
    kCGWindowOwnerPID,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct ListOptions(u32);
impl ListOptions {
    pub const ALL: Self = Self(0);
    pub const ON_SCREEN_ONLY: Self = Self(1 << 0);
    pub const ON_SCREEN_ABOVE_WINDOW: Self = Self(1 << 1);
    pub const ON_SCREEN_BELOW_WINDOW: Self = Self(1 << 2);
    pub const INCLUDING_WINDOW: Self = Self(1 << 3);
    pub const EXCLUDE_DESKTOP_ELEMENTS: Self = Self(1 << 4);
    #[must_use]
    pub const fn union(self, o: Self) -> Self {
        Self(self.0 | o.0)
    }
    #[must_use]
    pub const fn bits(self) -> u32 {
        self.0
    }
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SlimWindowInfo {
    pub id: Option<WindowId>,
    pub pid: Option<Pid>,
    pub layer: Option<i64>,
    pub alpha: Option<f64>,
    pub bounds: Option<Rect>,
}
#[derive(Debug, Clone, PartialEq)]
pub struct WindowInfo {
    pub id: Option<WindowId>,
    pub pid: Option<Pid>,
    pub layer: Option<i64>,
    pub alpha: Option<f64>,
    pub bounds: Option<Rect>,
    pub owner_name: Option<String>,
}

fn parse_slim(d: &CFDictionary<CFString, CFType>) -> SlimWindowInfo {
    let i64_k = |k| d.get(k).as_deref().and_then(support::cf_as_i64);
    // SAFETY: CoreGraphics window-list dictionary keys are immutable framework constants;
    // `r` is a valid local out-pointer for `CGRectMakeWithDictionaryRepresentation`.
    unsafe {
        SlimWindowInfo {
            id: i64_k(kCGWindowNumber)
                .and_then(|v| u32::try_from(v).ok())
                .and_then(WindowId::new),
            pid: i64_k(kCGWindowOwnerPID)
                .and_then(|v| i32::try_from(v).ok())
                .and_then(Pid::new),
            layer: i64_k(kCGWindowLayer),
            alpha: d
                .get(kCGWindowAlpha)
                .and_then(|v| v.downcast_ref::<CFNumber>()?.as_f64()),
            bounds: d.get(kCGWindowBounds).and_then(|v| {
                let mut r = CGRect::default();
                CGRectMakeWithDictionaryRepresentation(
                    Some(v.downcast_ref::<CFDictionary>()?),
                    &raw mut r,
                )
                .then(|| Rect::new(r.origin.x, r.origin.y, r.size.width, r.size.height))
            }),
        }
    }
}

/// Queries `CGWindowListCopyWindowInfo` without decoding `kCGWindowOwnerName`.
#[must_use]
pub fn windows_slim(options: ListOptions, window: Option<WindowId>) -> Vec<SlimWindowInfo> {
    let opt = CGWindowListOption(options.bits());
    let Some(list) = CGWindowListCopyWindowInfo(opt, WindowId::raw(window)) else {
        return Vec::new();
    };
    // SAFETY: `CGWindowListCopyWindowInfo` returns a CFArray of CFDictionaries with CFString keys.
    unsafe {
        cf_array_items(&list)
            .iter()
            .filter_map(|i| {
                let d = i
                    .downcast_ref::<CFDictionary>()?
                    .cast_unchecked::<CFString, CFType>();
                Some(parse_slim(d))
            })
            .collect()
    }
}

#[must_use]
pub fn windows(options: ListOptions, window: Option<WindowId>) -> Vec<WindowInfo> {
    let opt = CGWindowListOption(options.bits());
    let Some(list) = CGWindowListCopyWindowInfo(opt, WindowId::raw(window)) else {
        return Vec::new();
    };
    // SAFETY: `CGWindowListCopyWindowInfo` returns a CFArray of CFDictionaries with CFString keys.
    unsafe {
        cf_array_items(&list)
            .iter()
            .filter_map(|i| {
                let d = i
                    .downcast_ref::<CFDictionary>()?
                    .cast_unchecked::<CFString, CFType>();
                let slim = parse_slim(d);
                Some(WindowInfo {
                    id: slim.id,
                    pid: slim.pid,
                    layer: slim.layer,
                    alpha: slim.alpha,
                    bounds: slim.bounds,
                    owner_name: d
                        .get(kCGWindowOwnerName)
                        .as_deref()
                        .and_then(support::cf_as_str),
                })
            })
            .collect()
    }
}
