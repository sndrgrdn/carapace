#![cfg(target_os = "macos")]
#![allow(unsafe_code)]

macro_rules! err_impl {
    ($($t:ty => |$s:ident, $f:ident| $body:expr;)+) => {
        $(impl std::fmt::Display for $t {
            fn fmt(&self, $f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                let $s = self;
                $body
            }
        }
        impl std::error::Error for $t {})+
    };
}

pub mod appkit;
pub mod ax;
pub mod capture;
pub mod event_tap;
pub mod fs_watch;
mod kqueue;
pub mod process;
pub mod run_loop;
pub mod signals;
pub mod spi;
pub mod time;
pub mod window_list;

pub use objc2::MainThreadMarker as MainThread;
pub use support::CallbackPanic;

/// Rule broken inside a stateful machine in `gary-wm-macos`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvariantViolation(pub &'static str);

err_impl! { InvariantViolation => |s, f| f.write_str(s.0); }

pub(crate) mod support {
    use objc2_core_foundation::{CFArray, CFNumber, CFRetained, CFString, CFType};
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::{Mutex, MutexGuard, PoisonError};

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct CallbackPanic {
        pub callback: &'static str,
        pub message: String,
    }
    err_impl! { CallbackPanic => |s, f| write!(f, "{} handler panicked: {}", s.callback, s.message); }

    pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
        m.lock().unwrap_or_else(PoisonError::into_inner)
    }
    pub(crate) fn catch<T>(
        callback: &'static str,
        f: impl FnOnce() -> T,
    ) -> Result<T, CallbackPanic> {
        catch_unwind(AssertUnwindSafe(f)).map_err(|p| {
            let message = p
                .downcast_ref::<&str>()
                .map(|s| (*s).to_owned())
                .or_else(|| p.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "non-string panic payload".to_owned());
            CallbackPanic { callback, message }
        })
    }
    #[derive(Debug, Default)]
    pub(crate) struct PanicLog(Mutex<Vec<CallbackPanic>>);
    impl PanicLog {
        pub(crate) fn record(&self, p: CallbackPanic) {
            lock(&self.0).push(p);
        }
        pub(crate) fn take(&self) -> Vec<CallbackPanic> {
            std::mem::take(&mut *lock(&self.0))
        }
    }
    pub(crate) fn exact_bool(n: f64) -> Option<bool> {
        (n == 0.0)
            .then_some(false)
            .or_else(|| (n == 1.0).then_some(true))
    }
    pub(crate) fn cf_as_str(v: &CFType) -> Option<String> {
        v.downcast_ref::<CFString>().map(ToString::to_string)
    }
    pub(crate) fn cf_as_i64(v: &CFType) -> Option<i64> {
        let n = v.downcast_ref::<CFNumber>()?;
        if !n.is_float_type() {
            return n.as_i64();
        }
        let f = n.as_f64()?;
        #[expect(clippy::cast_possible_truncation, reason = "integral in i64 range")]
        ((-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0).contains(&f)
            && f.fract() == 0.0)
            .then_some(f as i64)
    }
    pub(crate) unsafe fn cf_array_items(a: &CFArray) -> Vec<CFRetained<CFType>> {
        // SAFETY: caller guarantees CFArray elements are CF objects.
        unsafe { a.cast_unchecked::<CFType>() }.to_vec()
    }
}

pub mod cursor {
    use gary_wm_types::Point;
    use objc2_core_graphics::CGEvent;
    #[must_use]
    pub fn location() -> Option<Point> {
        let ev = CGEvent::new(None)?;
        let p = CGEvent::location(Some(&ev));
        Some(Point::new(p.x, p.y))
    }
}

pub mod display {
    use gary_wm_types::Rect;
    use objc2_core_graphics::{
        CGDirectDisplayID, CGDisplayBounds, CGDisplayIsActive, CGDisplayIsAsleep, CGDisplayIsMain,
        CGDisplayIsOnline, CGGetOnlineDisplayList,
    };
    use std::num::NonZeroU32;
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
    pub struct DisplayId(NonZeroU32);
    impl DisplayId {
        #[must_use]
        pub const fn new(raw: u32) -> Option<Self> {
            match NonZeroU32::new(raw) {
                Some(id) => Some(Self(id)),
                None => None,
            }
        }
        #[must_use]
        pub const fn get(self) -> u32 {
            self.0.get()
        }
    }
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct CgError(pub i32);
    err_impl! { CgError => |s, f| write!(f, "CoreGraphics error {}", s.0); }
    pub fn online_displays() -> Result<Vec<DisplayId>, CgError> {
        let (mut ids, mut n) = ([0 as CGDirectDisplayID; 64], 0_u32);
        // SAFETY: `ids` holds 64 entries and `n` is a valid out-pointer.
        let err = unsafe { CGGetOnlineDisplayList(64, ids.as_mut_ptr(), &raw mut n) };
        if err.0 != 0 {
            return Err(CgError(err.0));
        }
        let len = usize::try_from(n).unwrap_or(64).min(64);
        Ok(ids[..len]
            .iter()
            .filter_map(|&r| DisplayId::new(r))
            .collect())
    }
    #[must_use]
    pub fn bounds(d: DisplayId) -> Rect {
        let r = CGDisplayBounds(d.get());
        Rect::new(r.origin.x, r.origin.y, r.size.width, r.size.height)
    }
    #[must_use]
    pub fn is_online(d: DisplayId) -> bool {
        CGDisplayIsOnline(d.get())
    }
    #[must_use]
    pub fn is_main(d: DisplayId) -> bool {
        CGDisplayIsMain(d.get())
    }
    #[must_use]
    pub fn is_active(d: DisplayId) -> bool {
        CGDisplayIsActive(d.get())
    }
    #[must_use]
    pub fn is_asleep(d: DisplayId) -> bool {
        CGDisplayIsAsleep(d.get())
    }
}

pub mod events {
    use objc2_core_graphics::CGMouseButton;
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub enum MouseButton {
        Left,
        Right,
        Center,
    }
    pub mod input {
        use super::{CGMouseButton, MouseButton};
        use crate::event_tap::EventKind;
        use objc2_core_graphics::{CGEventSource, CGEventSourceStateID, CGEventType};
        const S: CGEventSourceStateID = CGEventSourceStateID::CombinedSessionState;
        #[must_use]
        pub fn button_down(b: MouseButton) -> bool {
            let c = match b {
                MouseButton::Left => CGMouseButton::Left,
                MouseButton::Right => CGMouseButton::Right,
                MouseButton::Center => CGMouseButton::Center,
            };
            CGEventSource::button_state(S, c)
        }
        #[must_use]
        pub fn seconds_since_last(k: EventKind) -> f64 {
            CGEventSource::seconds_since_last_event_type(S, CGEventType(k.code()))
        }
        #[must_use]
        pub fn counter(k: EventKind) -> u32 {
            CGEventSource::counter_for_event_type(S, CGEventType(k.code()))
        }
    }
}
