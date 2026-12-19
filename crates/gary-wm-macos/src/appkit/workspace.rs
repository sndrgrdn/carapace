use std::ffi::{CStr, c_void};
use std::ptr::{NonNull, null};
use std::sync::OnceLock;
use std::time::Duration;

use block2::RcBlock;
use gary_wm_types::{Pid, Rect};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, MainThreadMarker};
use objc2_app_kit::{
    NSApplicationActivationOptions, NSApplicationDidChangeScreenParametersNotification,
    NSRunningApplication, NSScreen, NSWorkspace, NSWorkspaceActiveSpaceDidChangeNotification,
    NSWorkspaceApplicationKey, NSWorkspaceDidActivateApplicationNotification,
    NSWorkspaceDidHideApplicationNotification, NSWorkspaceDidLaunchApplicationNotification,
    NSWorkspaceDidTerminateApplicationNotification, NSWorkspaceDidUnhideApplicationNotification,
};
use objc2_core_foundation::{CFArray, CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_foundation::{
    NSNotification, NSNotificationCenter, NSNotificationName, NSNumber, NSOperationQueue, NSRect,
    NSString, NSUserDefaults,
};

use super::application::ActivationPolicy;
use super::guarded;
use super::power::{copy_session_dictionary, session_dict_value};

/// Screen geometry and metadata read from `NSScreen`.
#[derive(Debug, Clone, PartialEq)]
pub struct ScreenInfo {
    pub display_number: Option<u32>,
    pub frame: Rect,
    pub visible_frame: Rect,
    pub name: String,
    pub backing_scale: f64,
}

/// Process metadata read from `NSRunningApplication`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningAppInfo {
    pub pid: Pid,
    pub bundle_id: Option<String>,
    pub name: Option<String>,
    pub hidden: bool,
    pub terminated: bool,
    pub launch_epoch_micros: Option<i64>,
    pub policy: ActivationPolicy,
}

/// AppKit / `NSWorkspace` notifications observed by the daemon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceNotification {
    AppActivated,
    AppHidden,
    AppUnhidden,
    AppLaunched,
    AppTerminated,
    ActiveSpaceChanged,
    ScreenParametersChanged,
}

fn rect(f: NSRect) -> Rect {
    Rect::new(f.origin.x, f.origin.y, f.size.width, f.size.height)
}

/// Returns the frontmost application's PID from `NSWorkspace.sharedWorkspace`.
#[must_use]
pub fn frontmost_pid() -> Option<Pid> {
    let app = NSWorkspace::sharedWorkspace().frontmostApplication()?;
    Pid::new(app.processIdentifier())
}

/// Activates the application owning `pid`.
pub fn activate_app(_: MainThreadMarker, pid: Pid) -> bool {
    NSRunningApplication::runningApplicationWithProcessIdentifier(pid.get())
        .is_some_and(|app| app.activateWithOptions(NSApplicationActivationOptions::empty()))
}

/// Reads metadata for the running application with `pid`.
#[must_use]
#[expect(clippy::cast_possible_truncation, reason = "microseconds fit in i64")]
pub fn running_app(pid: Pid) -> Option<RunningAppInfo> {
    let app = NSRunningApplication::runningApplicationWithProcessIdentifier(pid.get())?;
    let policy = match app.activationPolicy().0 {
        0 => ActivationPolicy::Regular,
        1 => ActivationPolicy::Accessory,
        _ => ActivationPolicy::Prohibited,
    };
    Some(RunningAppInfo {
        pid: Pid::new(app.processIdentifier())?,
        bundle_id: app.bundleIdentifier().map(|s| s.to_string()),
        name: app.localizedName().map(|s| s.to_string()),
        hidden: app.isHidden(),
        terminated: app.isTerminated(),
        launch_epoch_micros: app.launchDate().map(|d| {
            let m = (d.timeIntervalSince1970() * 1_000_000.0).round();
            if m.is_nan() { 0 } else { m as i64 }
        }),
        policy,
    })
}

/// Lists PIDs of running applications matching `bundle_id`.
#[must_use]
pub fn running_apps_by_bundle_id(bundle_id: &str) -> Vec<Pid> {
    NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(bundle_id))
        .iter()
        .filter_map(|a| Pid::new(a.processIdentifier()))
        .collect()
}

/// Reads `(bundle_id, launch_date_unix_secs)` for `pid` via `NSRunningApplication`, or `None` if
/// no running application matches `pid`.
#[must_use]
pub fn process_bundle_and_launch_date(pid: Pid) -> Option<(Option<String>, Option<f64>)> {
    let app = NSRunningApplication::runningApplicationWithProcessIdentifier(pid.get())?;
    let bundle_id = app.bundleIdentifier().map(|s| s.to_string());
    let launch_date = app
        .launchDate()
        .map(|d| d.timeIntervalSince1970())
        .filter(|t| t.is_finite());
    Some((bundle_id, launch_date))
}

fn suite_bool_default(suite: &str, key: &str) -> Option<bool> {
    let defaults = NSUserDefaults::initWithSuiteName(
        NSUserDefaults::alloc(),
        Some(&NSString::from_str(suite)),
    )?;
    let obj = defaults.objectForKey(&NSString::from_str(key))?;
    obj.downcast::<NSNumber>().ok().map(|n| n.boolValue())
}

/// Returns whether Stage Manager (`com.apple.WindowManager` `GloballyEnabled`) is enabled, or
/// `None` if the preference key is unset.
#[must_use]
pub fn stage_manager_enabled() -> Option<bool> {
    suite_bool_default("com.apple.WindowManager", "GloballyEnabled")
}

/// Returns whether Mission Control groups windows by application (`com.apple.dock`
/// `expose-group-apps`), or `None` if the preference key is unset.
#[must_use]
pub fn expose_group_apps() -> Option<bool> {
    suite_bool_default("com.apple.dock", "expose-group-apps")
}

fn suite_int_default(suite: &str, key: &str) -> Option<isize> {
    let defaults = NSUserDefaults::initWithSuiteName(
        NSUserDefaults::alloc(),
        Some(&NSString::from_str(suite)),
    )?;
    let obj = defaults.objectForKey(&NSString::from_str(key))?;
    obj.downcast::<NSNumber>().ok().map(|n| n.integerValue())
}

/// Returns whether macOS's native horizontal trackpad swipe gesture is enabled for `fingers`
/// (3 or 4) on either the built-in or Bluetooth Magic Trackpad defaults domain, or `None` when
/// neither preference key is present.
#[must_use]
pub fn native_horiz_swipe_enabled(fingers: u8) -> Option<bool> {
    let key = match fingers {
        3 => "TrackpadThreeFingerHorizSwipeGesture",
        4 => "TrackpadFourFingerHorizSwipeGesture",
        _ => return None,
    };
    let domains = [
        "com.apple.AppleMultitouchTrackpad",
        "com.apple.driver.AppleBluetoothMultitouch.trackpad",
    ];
    let mut seen = false;
    for domain in domains {
        if let Some(val) = suite_int_default(domain, key) {
            seen = true;
            if val > 0 {
                return Some(true);
            }
        }
    }
    seen.then_some(false)
}

/// Status of macOS Secure Event Input (which blocks global hotkey event taps while held).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecureInputStatus {
    /// Secure Event Input is not active.
    Inactive,
    /// Secure Event Input is active, optionally naming the holding process PID.
    Active { pid: Option<Pid> },
}

const HITOOLBOX_PATH: &CStr =
    c"/System/Library/Frameworks/Carbon.framework/Versions/A/Frameworks/HIToolbox.framework/HIToolbox";
const IOKIT_PATH: &CStr = c"/System/Library/Frameworks/IOKit.framework/IOKit";

fn resolve_is_secure_event_input_enabled() -> Option<unsafe extern "C" fn() -> u8> {
    static CELL: OnceLock<Option<usize>> = OnceLock::new();
    let addr = (*CELL.get_or_init(|| {
        // SAFETY: `RTLD_DEFAULT` searches loaded images; symbol name is NUL-terminated.
        let mut p =
            unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"IsSecureEventInputEnabled".as_ptr()) };
        if p.is_null() {
            // SAFETY: static system framework path loaded lazily for process lifetime.
            let h = unsafe { libc::dlopen(HITOOLBOX_PATH.as_ptr(), libc::RTLD_LAZY) };
            if !h.is_null() {
                // SAFETY: live handle and NUL-terminated symbol name.
                p = unsafe { libc::dlsym(h, c"IsSecureEventInputEnabled".as_ptr()) };
            }
        }
        (!p.is_null()).then_some(p as usize)
    }))?;
    // SAFETY: resolved `Boolean IsSecureEventInputEnabled(void)` entry point in HIToolbox.
    Some(unsafe { std::mem::transmute::<usize, unsafe extern "C" fn() -> u8>(addr) })
}

fn cf_pid(val: &CFType) -> Option<Pid> {
    val.downcast_ref::<CFNumber>()
        .and_then(CFNumber::as_i32)
        .and_then(Pid::new)
}

fn secure_input_pid_from_iokit() -> Option<Pid> {
    type GetRootEntryFn = unsafe extern "C" fn(u32) -> u32;
    type CreatePropertyFn =
        unsafe extern "C" fn(u32, *const c_void, *const c_void, u32) -> *const c_void;
    type ReleaseFn = unsafe extern "C" fn(u32) -> i32;

    static SYMS: OnceLock<Option<(usize, usize, usize)>> = OnceLock::new();
    let (get_root, create_prop, release) = (*SYMS.get_or_init(|| {
        // SAFETY: static system framework path loaded lazily for process lifetime.
        let h = unsafe { libc::dlopen(IOKIT_PATH.as_ptr(), libc::RTLD_LAZY) };
        if h.is_null() {
            return None;
        }
        // SAFETY: live handle and NUL-terminated IOKit symbol names.
        let (a, b, c) = unsafe {
            (
                libc::dlsym(h, c"IORegistryGetRootEntry".as_ptr()),
                libc::dlsym(h, c"IORegistryEntryCreateCFProperty".as_ptr()),
                libc::dlsym(h, c"IOObjectRelease".as_ptr()),
            )
        };
        (!a.is_null() && !b.is_null() && !c.is_null())
            .then_some((a as usize, b as usize, c as usize))
    }))?;

    // SAFETY: resolved IOKit C entry points matching their system framework signatures.
    let (get_root, create_prop, release) = unsafe {
        (
            std::mem::transmute::<usize, GetRootEntryFn>(get_root),
            std::mem::transmute::<usize, CreatePropertyFn>(create_prop),
            std::mem::transmute::<usize, ReleaseFn>(release),
        )
    };
    // SAFETY: port 0 (`kIOMainPortDefault`) returns the root IORegistry entry.
    let root = unsafe { get_root(0) };
    if root == 0 {
        return None;
    }
    let key = CFString::from_static_str("IOConsoleUsers");
    // SAFETY: live root entry and `CFString` key; returns +1 CFType or NULL.
    let raw = unsafe { create_prop(root, (&*key as *const CFString).cast::<c_void>(), null(), 0) };
    // SAFETY: releases the root IORegistry entry handle obtained from `IORegistryGetRootEntry`.
    unsafe { release(root) };
    let ptr = NonNull::new(raw.cast_mut().cast::<CFType>())?;
    // SAFETY: +1 retained CFType transferred from `IORegistryEntryCreateCFProperty`.
    let prop = unsafe { CFRetained::from_raw(ptr) };
    let arr = prop.downcast_ref::<CFArray>()?;
    // SAFETY: `IOConsoleUsers` is a `CFArray` of `CFDictionary` entries.
    let items = unsafe { crate::support::cf_array_items(arr) };
    for item in items {
        let Some(dict) = item.downcast_ref::<CFDictionary>() else {
            continue;
        };
        if let Some(val) = session_dict_value(dict, "kCGSSessionSecureInputPID")
            && let Some(pid) = cf_pid(&val)
        {
            return Some(pid);
        }
    }
    None
}

fn secure_input_pid() -> Option<Pid> {
    copy_session_dictionary()
        .and_then(|dict| session_dict_value(&dict, "kCGSSessionSecureInputPID"))
        .and_then(|val| cf_pid(&val))
        .or_else(secure_input_pid_from_iokit)
}

/// Queries macOS Secure Event Input via `IsSecureEventInputEnabled()` and, when active, attempts
/// to identify the holding process PID from `CGSessionCopyCurrentDictionary` or IORegistry.
#[must_use]
pub fn secure_event_input() -> SecureInputStatus {
    let Some(is_enabled) = resolve_is_secure_event_input_enabled() else {
        return SecureInputStatus::Inactive;
    };
    // SAFETY: `IsSecureEventInputEnabled` takes no arguments and returns a `Boolean` (`0` or `1`).
    if unsafe { is_enabled() } == 0 {
        SecureInputStatus::Inactive
    } else {
        SecureInputStatus::Active {
            pid: secure_input_pid(),
        }
    }
}

/// Returns `(voice_over_enabled, switch_control_enabled)`.
#[must_use]
pub fn assistive_technology() -> (bool, bool) {
    let ws = NSWorkspace::sharedWorkspace();
    (ws.isVoiceOverEnabled(), ws.isSwitchControlEnabled())
}

/// Returns whether macOS Reduce Motion is enabled.
#[must_use]
pub fn reduce_motion() -> bool {
    NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
}

/// Returns whether macOS Increase Contrast is enabled.
#[must_use]
pub fn increase_contrast() -> bool {
    NSWorkspace::sharedWorkspace().accessibilityDisplayShouldIncreaseContrast()
}

/// Lists all attached `NSScreen` entries in AppKit order.
#[must_use]
pub fn screens(mtm: MainThreadMarker) -> Vec<ScreenInfo> {
    let key = NSString::from_str("NSScreenNumber");
    NSScreen::screens(mtm)
        .iter()
        .map(|s| {
            let display_number = s
                .deviceDescription()
                .objectForKey(&key)
                .and_then(|v| v.downcast::<NSNumber>().ok())
                .map(|n| n.unsignedIntValue());
            ScreenInfo {
                display_number,
                frame: rect(s.frame()),
                visible_frame: rect(s.visibleFrame()),
                name: s.localizedName().to_string(),
                backing_scale: s.backingScaleFactor(),
            }
        })
        .collect()
}

/// Returns the height of the primary screen (`NSScreen.screens.firstObject`), or `0.0`.
#[must_use]
pub(crate) fn primary_screen_height(mtm: MainThreadMarker) -> f64 {
    NSScreen::screens(mtm)
        .firstObject()
        .map_or(0.0, |screen| screen.frame().size.height)
}

/// Returns the minimum refresh interval of the main (or first) `NSScreen`.
#[must_use]
pub fn screen_refresh_interval(mtm: MainThreadMarker) -> Option<Duration> {
    let screen = NSScreen::mainScreen(mtm).or_else(|| NSScreen::screens(mtm).firstObject())?;
    let secs = screen.minimumRefreshInterval();
    (secs.is_finite() && secs > 0.0)
        .then(|| Duration::try_from_secs_f64(secs).ok())
        .flatten()
}

/// Returns `NSScreen.screensHaveSeparateSpaces`.
#[must_use]
pub fn screens_have_separate_spaces(mtm: MainThreadMarker) -> bool {
    NSScreen::screensHaveSeparateSpaces(mtm)
}

/// RAII handle for an AppKit or `NSWorkspace` notification observer.
pub struct NotificationObserver(
    Retained<NSNotificationCenter>,
    Retained<ProtocolObject<dyn NSObjectProtocol>>,
);

impl NotificationObserver {
    pub(crate) fn new_raw(
        _: MainThreadMarker,
        workspace: bool,
        name: &NSNotificationName,
        handler: impl Fn(Option<Pid>) + 'static,
    ) -> Self {
        let c = if workspace {
            NSWorkspace::sharedWorkspace().notificationCenter()
        } else {
            NSNotificationCenter::defaultCenter()
        };
        let block = RcBlock::new(move |note: NonNull<NSNotification>| {
            // SAFETY: AppKit passes a live notification for the duration of the call.
            let pid = unsafe { note.as_ref() }.userInfo().and_then(|info| {
                // SAFETY: reading immutable AppKit constant.
                let v = info.objectForKey(unsafe { NSWorkspaceApplicationKey })?;
                v.downcast::<NSRunningApplication>()
                    .ok()
                    .and_then(|a| Pid::new(a.processIdentifier()))
            });
            let _ = guarded(|| handler(pid));
        });
        let q = NSOperationQueue::mainQueue();
        // SAFETY: block signature matches `addObserverForName:object:queue:usingBlock:`.
        let tok = unsafe {
            c.addObserverForName_object_queue_usingBlock(Some(name), None, Some(&q), &block)
        };
        Self(c, tok)
    }

    /// Registers a notification observer on the main queue for `kind`.
    #[must_use = "dropping the observer unregisters it"]
    pub fn observe(
        mtm: MainThreadMarker,
        kind: WorkspaceNotification,
        handler: impl Fn(Option<Pid>) + 'static,
    ) -> Self {
        use WorkspaceNotification as N;
        // SAFETY: reading immutable AppKit notification constants.
        let (workspace, name) = unsafe {
            match kind {
                N::AppActivated => (true, NSWorkspaceDidActivateApplicationNotification),
                N::AppHidden => (true, NSWorkspaceDidHideApplicationNotification),
                N::AppUnhidden => (true, NSWorkspaceDidUnhideApplicationNotification),
                N::AppLaunched => (true, NSWorkspaceDidLaunchApplicationNotification),
                N::AppTerminated => (true, NSWorkspaceDidTerminateApplicationNotification),
                N::ActiveSpaceChanged => (true, NSWorkspaceActiveSpaceDidChangeNotification),
                N::ScreenParametersChanged => {
                    (false, NSApplicationDidChangeScreenParametersNotification)
                }
            }
        };
        Self::new_raw(mtm, workspace, name, handler)
    }
}

impl Drop for NotificationObserver {
    fn drop(&mut self) {
        // SAFETY: `self.1` was returned by `addObserverForName:object:queue:usingBlock:`.
        unsafe { self.0.removeObserver(AsRef::<AnyObject>::as_ref(&*self.1)) };
    }
}
