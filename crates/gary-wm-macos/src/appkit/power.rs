use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::Arc;

use block2::RcBlock;
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject};
use objc2_app_kit::{
    NSWorkspace, NSWorkspaceDidWakeNotification, NSWorkspaceScreensDidSleepNotification,
    NSWorkspaceScreensDidWakeNotification, NSWorkspaceSessionDidBecomeActiveNotification,
    NSWorkspaceSessionDidResignActiveNotification, NSWorkspaceWillSleepNotification,
};
use objc2_core_foundation::{CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_foundation::{
    NSDistributedNotificationCenter, NSNotification, NSNotificationCenter, NSNotificationName,
    NSOperationQueue, ns_string,
};

use super::guarded;

/// System power, display sleep, session activity, and screen-lock events.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PowerEvent {
    WillSleep,
    DidWake,
    ScreensDidSleep,
    ScreensDidWake,
    SessionResigned,
    SessionBecameActive,
    ScreenLocked,
    ScreenUnlocked,
}

impl PowerEvent {
    /// Every power and screen-lock event variant observed by [`PowerObserver`].
    pub const ALL: [Self; 8] = [
        Self::WillSleep,
        Self::DidWake,
        Self::ScreensDidSleep,
        Self::ScreensDidWake,
        Self::SessionResigned,
        Self::SessionBecameActive,
        Self::ScreenLocked,
        Self::ScreenUnlocked,
    ];
}

type RegisteredObserver = (
    Retained<NSNotificationCenter>,
    Retained<ProtocolObject<dyn NSObjectProtocol>>,
);

/// RAII handle subscribed to all `NSWorkspace` power/session notifications and
/// `NSDistributedNotificationCenter` screen-lock notifications on the main queue.
///
/// Dropping `PowerObserver` cleanly unregisters every observer from its notification center.
pub struct PowerObserver {
    observers: Vec<RegisteredObserver>,
}

impl PowerObserver {
    /// Registers all 8 power, display-sleep, session, and screen-lock observers on the main queue.
    #[must_use = "dropping the observer unregisters power and screen-lock notifications"]
    pub fn new(
        _mtm: MainThreadMarker,
        handler: impl Fn(PowerEvent) + Send + Sync + 'static,
    ) -> Self {
        let handler: Arc<dyn Fn(PowerEvent) + Send + Sync> = Arc::new(handler);
        let ws_center = NSWorkspace::sharedWorkspace().notificationCenter();
        let dist_center: Retained<NSNotificationCenter> =
            Retained::into_super(NSDistributedNotificationCenter::defaultCenter());
        let queue = NSOperationQueue::mainQueue();

        // SAFETY: reading immutable AppKit notification name constants.
        let workspace_events: [(&NSNotificationName, PowerEvent); 6] = unsafe {
            [
                (NSWorkspaceWillSleepNotification, PowerEvent::WillSleep),
                (NSWorkspaceDidWakeNotification, PowerEvent::DidWake),
                (
                    NSWorkspaceScreensDidSleepNotification,
                    PowerEvent::ScreensDidSleep,
                ),
                (
                    NSWorkspaceScreensDidWakeNotification,
                    PowerEvent::ScreensDidWake,
                ),
                (
                    NSWorkspaceSessionDidResignActiveNotification,
                    PowerEvent::SessionResigned,
                ),
                (
                    NSWorkspaceSessionDidBecomeActiveNotification,
                    PowerEvent::SessionBecameActive,
                ),
            ]
        };
        let distributed_events: [(&NSNotificationName, PowerEvent); 2] = [
            (
                ns_string!("com.apple.screenIsLocked"),
                PowerEvent::ScreenLocked,
            ),
            (
                ns_string!("com.apple.screenIsUnlocked"),
                PowerEvent::ScreenUnlocked,
            ),
        ];

        let mut observers = Vec::with_capacity(workspace_events.len() + distributed_events.len());
        let mut register = |center: &Retained<NSNotificationCenter>,
                            name: &NSNotificationName,
                            event: PowerEvent| {
            let cb = Arc::clone(&handler);
            let block = RcBlock::new(move |_note: NonNull<NSNotification>| {
                let _ = guarded(|| cb(event));
            });
            // SAFETY: block signature matches `addObserverForName:object:queue:usingBlock:`.
            let token = unsafe {
                center.addObserverForName_object_queue_usingBlock(
                    Some(name),
                    None,
                    Some(&queue),
                    &block,
                )
            };
            observers.push((Retained::clone(center), token));
        };

        for (name, event) in workspace_events {
            register(&ws_center, name, event);
        }
        for (name, event) in distributed_events {
            register(&dist_center, name, event);
        }
        Self { observers }
    }
}

impl Drop for PowerObserver {
    fn drop(&mut self) {
        for (center, token) in self.observers.drain(..) {
            // SAFETY: `token` was returned by `addObserverForName:object:queue:usingBlock:` on `center`.
            unsafe { center.removeObserver(AsRef::<AnyObject>::as_ref(&*token)) };
        }
    }
}

/// Pure predicate for [`displays_asleep`]: returns `true` iff at least one online display exists
/// and every online display reports asleep.
#[must_use]
pub fn all_displays_asleep(asleep_flags: &[bool]) -> bool {
    !asleep_flags.is_empty() && asleep_flags.iter().all(|&asleep| asleep)
}

/// Returns `true` if online displays exist and every online display currently reports asleep
/// via `CGGetOnlineDisplayList` + `CGDisplayIsAsleep`.
#[must_use]
pub fn displays_asleep() -> bool {
    let Ok(displays) = crate::display::online_displays() else {
        return false;
    };
    let flags: Vec<bool> = displays
        .into_iter()
        .map(crate::display::is_asleep)
        .collect();
    all_displays_asleep(&flags)
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGSessionCopyCurrentDictionary() -> *const c_void;
}

pub(crate) fn copy_session_dictionary() -> Option<CFRetained<CFDictionary>> {
    // SAFETY: `CGSessionCopyCurrentDictionary` takes no arguments and returns a +1 `CFDictionary`
    // or NULL.
    let raw = unsafe { CGSessionCopyCurrentDictionary() };
    let ptr = NonNull::new(raw.cast_mut().cast::<CFDictionary>())?;
    // SAFETY: +1 retained `CFDictionary` transferred from `CGSessionCopyCurrentDictionary`.
    Some(unsafe { CFRetained::from_raw(ptr) })
}

pub(crate) fn session_dict_value(dict: &CFDictionary, key: &str) -> Option<CFRetained<CFType>> {
    // SAFETY: `CGSessionCopyCurrentDictionary` entries have `CFString` keys and `CFType` values.
    unsafe { dict.cast_unchecked::<CFString, CFType>() }.get(&CFString::from_str(key))
}

/// Returns `true` when `com.apple.loginwindow` is currently the frontmost application.
#[must_use]
pub fn is_loginwindow_frontmost() -> bool {
    NSWorkspace::sharedWorkspace()
        .frontmostApplication()
        .and_then(|app| app.bundleIdentifier())
        .is_some_and(|bid| bid.to_string() == "com.apple.loginwindow")
}

/// Returns `true` when the macOS session screen is locked according to
/// `CGSessionCopyCurrentDictionary` (`"CGSSessionScreenIsLocked"`), falling back to
/// [`is_loginwindow_frontmost`] if the key or dictionary is absent.
#[must_use]
pub fn is_screen_locked() -> bool {
    if let Some(dict) = copy_session_dictionary()
        && let Some(val) = session_dict_value(&dict, "CGSSessionScreenIsLocked")
    {
        if let Some(flag) = val.downcast_ref::<CFBoolean>() {
            return flag.as_bool();
        }
        if let Some(num) = val.downcast_ref::<CFNumber>()
            && let Some(n) = num.as_i64()
        {
            return n != 0;
        }
    }
    is_loginwindow_frontmost()
}
