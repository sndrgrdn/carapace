use std::ffi::CStr;

use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate,
    NSApplicationTerminateReply, NSBeep, NSEventMask, NSWorkspace,
};
use objc2_foundation::{
    NSBundle, NSDate, NSDefaultRunLoopMode, NSError, NSNotification, NSObject, NSString, NSURL,
    NSUserDefaults,
};

use super::guarded;

pub use crate::spi::ax_private::os_version;

/// AppKit activation policy for `NSApplication`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivationPolicy {
    Regular,
    Accessory,
    Prohibited,
}

/// Reply returned from `applicationShouldTerminate:`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminateReply {
    Now,
    Later,
}

/// Callbacks installed on the `NSApplicationDelegate`.
#[derive(Clone, Copy)]
pub struct DelegateCallbacks {
    pub did_finish_launching: fn(),
    pub should_terminate: fn() -> TerminateReply,
}

define_class!(
    // SAFETY: `NSObject` has no subclassing requirements and this class has no `Drop`.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[name = "GaryWmAppDelegate"]
    #[ivars = DelegateCallbacks]
    struct AppDelegate;
    // SAFETY: `NSObjectProtocol` has no safety requirements.
    unsafe impl NSObjectProtocol for AppDelegate {}
    // SAFETY: method signatures match `NSApplicationDelegate`.
    unsafe impl NSApplicationDelegate for AppDelegate {
        // SAFETY: takes notification and returns nothing.
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn did_finish_launching(&self, _: &NSNotification) {
            let _keep = self.retain();
            let _ = guarded(self.ivars().did_finish_launching);
        }
        // SAFETY: takes application and returns `NSApplicationTerminateReply`.
        #[unsafe(method(applicationShouldTerminate:))]
        fn should_terminate(&self, _: &NSApplication) -> NSApplicationTerminateReply {
            let _keep = self.retain();
            match guarded(self.ivars().should_terminate) {
                Some(TerminateReply::Later) => NSApplicationTerminateReply::TerminateLater,
                _ => NSApplicationTerminateReply::TerminateNow,
            }
        }
    }
);

/// Keeps the installed `NSApplicationDelegate` alive and clears it on drop.
pub struct AppDelegateGuard {
    app: Retained<NSApplication>,
    _delegate: Retained<AppDelegate>,
}

impl Drop for AppDelegateGuard {
    fn drop(&mut self) {
        self.app.setDelegate(None);
    }
}

/// Sets the shared `NSApplication` activation policy.
pub fn set_activation_policy(mtm: MainThreadMarker, policy: ActivationPolicy) -> bool {
    let raw = match policy {
        ActivationPolicy::Regular => NSApplicationActivationPolicy::Regular,
        ActivationPolicy::Accessory => NSApplicationActivationPolicy::Accessory,
        ActivationPolicy::Prohibited => NSApplicationActivationPolicy::Prohibited,
    };
    NSApplication::sharedApplication(mtm).setActivationPolicy(raw)
}

/// Installs an `NSApplicationDelegate` on the shared `NSApplication`.
#[must_use = "dropping the guard releases the application delegate"]
pub fn install_delegate(mtm: MainThreadMarker, callbacks: DelegateCallbacks) -> AppDelegateGuard {
    let app = NSApplication::sharedApplication(mtm);
    let this = AppDelegate::alloc(mtm).set_ivars(callbacks);
    // SAFETY: `NSObject`'s `-init` returns an initialized object.
    let delegate: Retained<AppDelegate> = unsafe { msg_send![super(this), init] };
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    AppDelegateGuard {
        app,
        _delegate: delegate,
    }
}

/// Runs the shared `NSApplication` event loop.
pub fn run(mtm: MainThreadMarker) {
    NSApplication::sharedApplication(mtm).run();
}

/// Completes application launch for non-`run` AppKit event pumps.
pub fn finish_launching(mtm: MainThreadMarker) {
    NSApplication::sharedApplication(mtm).finishLaunching();
}

/// Pumps at most one AppKit event within `timeout_secs` in the default run-loop mode.
pub fn pump_events_once(mtm: MainThreadMarker, timeout_secs: f64) {
    let app = NSApplication::sharedApplication(mtm);
    let until = NSDate::dateWithTimeIntervalSinceNow(timeout_secs);
    // SAFETY: immutable Foundation constant.
    let mode = unsafe { NSDefaultRunLoopMode };
    if let Some(ev) = app.nextEventMatchingMask_untilDate_inMode_dequeue(
        NSEventMask::Any,
        Some(&until),
        mode,
        true,
    ) {
        app.sendEvent(&ev);
    }
}

/// Replies to a deferred `applicationShouldTerminate:` request.
pub fn reply_should_terminate(mtm: MainThreadMarker, should_terminate: bool) {
    NSApplication::sharedApplication(mtm).replyToApplicationShouldTerminate(should_terminate);
}

/// Requests application termination via `-[NSApplication terminate:nil]`.
pub fn terminate(mtm: MainThreadMarker) {
    NSApplication::sharedApplication(mtm).terminate(None);
}

/// Activates the application ignoring other apps (used when showing onboarding windows).
#[expect(
    deprecated,
    reason = "brings onboarding window forward for accessory app"
)]
pub(crate) fn activate_ignoring_other_apps(mtm: MainThreadMarker) {
    NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
}

/// Plays the system alert sound.
pub fn beep() {
    NSBeep();
}

/// Opens a file path (when starting with `/`) or URL via `NSWorkspace.sharedWorkspace.openURL:`.
pub fn open_url_or_path(target: &str) {
    let s = NSString::from_str(target);
    let url = if target.starts_with('/') {
        Some(NSURL::fileURLWithPath(&s))
    } else {
        NSURL::URLWithString(&s)
    };
    if let Some(url) = url {
        let _ = NSWorkspace::sharedWorkspace().openURL(&url);
    }
}

/// Reads a boolean from `NSUserDefaults.standardUserDefaults`.
#[must_use]
pub fn default_bool(key: &str) -> bool {
    let k = NSString::from_str(key);
    NSUserDefaults::standardUserDefaults().boolForKey(&k)
}

/// Writes a boolean to `NSUserDefaults.standardUserDefaults`.
pub fn set_default_bool(key: &str, value: bool) {
    NSUserDefaults::standardUserDefaults().setBool_forKey(value, &NSString::from_str(key));
}

const SM_PATH: &CStr = c"/System/Library/Frameworks/ServiceManagement.framework/ServiceManagement";

fn main_app_service() -> Option<Retained<AnyObject>> {
    // SAFETY: `dlopen` of a system framework by absolute path; kept for process lifetime.
    if unsafe { libc::dlopen(SM_PATH.as_ptr(), libc::RTLD_LAZY) }.is_null() {
        return None;
    }
    let cls = AnyClass::get(c"SMAppService")?;
    // SAFETY: `+[SMAppService mainAppService]` takes no arguments and returns the service.
    cls.metaclass()
        .responds_to(sel!(mainAppService))
        .then(|| unsafe { msg_send![cls, mainAppService] })
        .flatten()
}

/// Registers or unregisters the bundled app as a login item via `SMAppService.mainAppService`.
pub fn set_login_item(wanted: bool) -> Result<(), String> {
    if NSBundle::mainBundle().bundleIdentifier().is_none() {
        return Ok(());
    }
    let Some(svc) = main_app_service() else {
        return Ok(());
    };
    // SAFETY: `-[SMAppService status]` takes no arguments and returns `NSInteger`.
    let status: isize = unsafe { msg_send![&*svc, status] };
    if wanted == (status == 1) {
        return Ok(());
    }
    let res: Result<(), Retained<NSError>> = if wanted {
        // SAFETY: `-[SMAppService registerAndReturnError:]` takes an error out-pointer.
        unsafe { msg_send![&*svc, registerAndReturnError: _] }
    } else {
        // SAFETY: `-[SMAppService unregisterAndReturnError:]` takes an error out-pointer.
        unsafe { msg_send![&*svc, unregisterAndReturnError: _] }
    };
    res.map_err(|e| e.localizedDescription().to_string())
}
