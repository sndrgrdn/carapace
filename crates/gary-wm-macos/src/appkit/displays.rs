use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use objc2_core_graphics::{
    CGDirectDisplayID, CGDisplayChangeSummaryFlags, CGDisplayRegisterReconfigurationCallback,
    CGDisplayRemoveReconfigurationCallback,
};

use super::guarded;
use crate::display::{CgError, DisplayId};
use crate::support;

/// `kCGDisplayBeginConfigurationFlag` (`1 << 0`): pre-transition notification fired before a
/// display reconfiguration finishes.
pub const DISPLAY_BEGIN_CONFIGURATION_FLAG: u32 =
    CGDisplayChangeSummaryFlags::BeginConfigurationFlag.0;

/// Display reconfiguration event delivered after reconfiguration completes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DisplayReconfigEvent {
    pub display: Option<DisplayId>,
    pub flags: u32,
}

/// Returns `true` when `flags` represent a post-configuration display change (i.e.
/// `kCGDisplayBeginConfigurationFlag` is clear).
#[must_use]
pub const fn should_notify_display_reconfig(flags: u32) -> bool {
    flags & DISPLAY_BEGIN_CONFIGURATION_FLAG == 0
}

type ReconfigHandler = Arc<dyn Fn(DisplayReconfigEvent) + Send + Sync>;

fn handlers() -> &'static Mutex<BTreeMap<usize, ReconfigHandler>> {
    static MAP: OnceLock<Mutex<BTreeMap<usize, ReconfigHandler>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn next_token() -> usize {
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    loop {
        let token = NEXT.fetch_add(1, Ordering::Relaxed);
        if token != 0 {
            return token;
        }
    }
}

unsafe extern "C-unwind" fn reconfig_trampoline(
    display: CGDirectDisplayID,
    flags: CGDisplayChangeSummaryFlags,
    user_info: *mut c_void,
) {
    if !should_notify_display_reconfig(flags.0) {
        return;
    }
    let token = user_info as usize;
    let handler = {
        let map = support::lock(handlers());
        map.get(&token).cloned()
    };
    if let Some(cb) = handler {
        let event = DisplayReconfigEvent {
            display: DisplayId::new(display),
            flags: flags.0,
        };
        let _ = guarded(move || {
            let cb = cb;
            cb(event);
        });
    }
}

/// RAII handle wrapping `CGDisplayRegisterReconfigurationCallback`.
///
/// Fires its callback only on non-`kCGDisplayBeginConfigurationFlag` reconfiguration events.
/// Callbacks are stored behind `Arc` in a token-indexed registry so dropping the observer never
/// leaves a dangling pointer even if a CoreGraphics callback is already in flight.
#[must_use = "dropping the observer unregisters the display reconfiguration callback"]
pub struct DisplayReconfigObserver {
    token: usize,
}

impl DisplayReconfigObserver {
    /// Registers a CoreGraphics display reconfiguration callback.
    pub fn new(
        handler: impl Fn(DisplayReconfigEvent) + Send + Sync + 'static,
    ) -> Result<Self, CgError> {
        let token = next_token();
        let cb: ReconfigHandler = Arc::new(handler);
        support::lock(handlers()).insert(token, cb);
        // SAFETY: `reconfig_trampoline` matches `CGDisplayReconfigurationCallBack`; `token` is an
        // opaque integer key into `handlers()` and is never dereferenced as a pointer.
        let err = unsafe {
            CGDisplayRegisterReconfigurationCallback(
                Some(reconfig_trampoline),
                token as *mut c_void,
            )
        };
        if err.0 != 0 {
            let removed = support::lock(handlers()).remove(&token);
            drop(removed);
            return Err(CgError(err.0));
        }
        Ok(Self { token })
    }
}

impl Drop for DisplayReconfigObserver {
    fn drop(&mut self) {
        let removed = support::lock(handlers()).remove(&self.token);
        // SAFETY: unregisters the exact `(reconfig_trampoline, token)` pair registered in `new`.
        unsafe {
            CGDisplayRemoveReconfigurationCallback(
                Some(reconfig_trampoline),
                self.token as *mut c_void,
            );
        }
        drop(removed);
    }
}
