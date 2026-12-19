use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::rc::Rc;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSApplication, NSColor, NSColorSpace,
    NSSystemColorsDidChangeNotification,
    NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification,
};
use objc2_foundation::{
    NSArray, NSDictionary, NSKeyValueChangeKey, NSKeyValueObservingOptions, NSObject,
    NSObjectNSKeyValueObserverRegistration, NSString, ns_string,
};

use super::guarded;
use super::workspace::{NotificationObserver, increase_contrast};

const FALLBACK_ACCENT_RGBA: [f64; 4] = [0.0, 0.478, 1.0, 1.0];

/// Snapshot of system dark mode, accent colour (sRGB RGBA), and Increase Contrast setting.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Appearance {
    pub dark: bool,
    pub accent_rgba: [f64; 4],
    pub increase_contrast: bool,
}

static KVO_CTX: u8 = 0;
fn kvo_ctx() -> *mut c_void {
    (&raw const KVO_CTX).cast_mut().cast()
}

define_class!(
    // SAFETY: `NSObject` has no subclassing requirements and this class has no `Drop`.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[name = "GaryWmAppearanceObserver"]
    #[ivars = Box<dyn Fn()>]
    struct AppearanceKvo;
    // SAFETY: `NSObjectProtocol` has no safety requirements.
    unsafe impl NSObjectProtocol for AppearanceKvo {}
    impl AppearanceKvo {
        // SAFETY: matches `NSObject (NSKeyValueObserving)`.
        #[unsafe(method(observeValueForKeyPath:ofObject:change:context:))]
        fn observe_value(
            &self,
            kp: Option<&NSString>,
            obj: Option<&AnyObject>,
            ch: Option<&NSDictionary<NSKeyValueChangeKey, AnyObject>>,
            ctx: *mut c_void,
        ) {
            if ctx != kvo_ctx() {
                // SAFETY: forwarding the exact KVO call to `super`.
                let () = unsafe { msg_send![super(self), observeValueForKeyPath: kp, ofObject: obj, change: ch, context: ctx] };
                return;
            }
            if MainThreadMarker::new().is_some() {
                let _keep = self.retain();
                let _ = guarded(|| (self.ivars())());
            } else {
                // SAFETY: `garyWmAppearanceChanged` is implemented on this class.
                let () = unsafe { msg_send![self, performSelectorOnMainThread: sel!(garyWmAppearanceChanged), withObject: None::<&AnyObject>, waitUntilDone: false] };
            }
        }
        // SAFETY: takes nothing and returns nothing.
        #[unsafe(method(garyWmAppearanceChanged))]
        fn changed(&self) {
            let _keep = self.retain();
            let _ = guarded(|| (self.ivars())());
        }
    }
);

type Handles = (
    Retained<NSApplication>,
    Retained<AppearanceKvo>,
    NotificationObserver,
    NotificationObserver,
);

/// Observes system appearance, accent colour, and Increase Contrast changes on the main thread.
pub struct AppearanceObserver(Rc<Cell<bool>>, RefCell<Option<Handles>>);

impl AppearanceObserver {
    /// Starts observing system appearance changes and returns `(observer, initial_snapshot)`.
    #[must_use = "dropping the observer stops appearance updates"]
    pub fn start(
        mtm: MainThreadMarker,
        deliver: impl Fn(Appearance) + 'static,
    ) -> (Self, Appearance) {
        let deliver: Rc<dyn Fn(Appearance)> = Rc::new(deliver);
        let started = Rc::new(Cell::new(true));
        let cb = || {
            let (d, on) = (Rc::clone(&deliver), Rc::clone(&started));
            move || {
                if on.get() {
                    d(read_appearance(mtm));
                }
            }
        };
        let app = NSApplication::sharedApplication(mtm);
        let obj = AppearanceKvo::alloc(mtm).set_ivars(Box::new(cb()));
        // SAFETY: `NSObject`'s `-init` returns an initialized object.
        let kvo: Retained<AppearanceKvo> = unsafe { msg_send![super(obj), init] };
        let opts = NSKeyValueObservingOptions::empty();
        // SAFETY: `kvo` handles the callback and is removed in `AppearanceObserver::stop`.
        unsafe {
            app.addObserver_forKeyPath_options_context(
                &kvo,
                ns_string!("effectiveAppearance"),
                opts,
                kvo_ctx(),
            );
        }
        let (cb1, cb2) = (cb(), cb());
        // SAFETY: reading immutable AppKit notification constants.
        let (n1, n2) = unsafe {
            (
                NSSystemColorsDidChangeNotification,
                NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification,
            )
        };
        let o1 = NotificationObserver::new_raw(mtm, false, n1, move |_| cb1());
        let o2 = NotificationObserver::new_raw(mtm, true, n2, move |_| cb2());
        (
            Self(started, RefCell::new(Some((app, kvo, o1, o2)))),
            read_appearance(mtm),
        )
    }

    /// Stops observing appearance changes; idempotent.
    pub fn stop(&self) {
        if self.0.replace(false)
            && let Some((app, kvo, _, _)) = self.1.borrow_mut().take()
        {
            // SAFETY: removes the exact KVO registration added in `start`.
            unsafe {
                app.removeObserver_forKeyPath_context(
                    &kvo,
                    ns_string!("effectiveAppearance"),
                    kvo_ctx(),
                )
            };
        }
    }

    /// Returns whether this observer is currently active.
    #[must_use]
    pub fn started(&self) -> bool {
        self.0.get()
    }
}

impl Drop for AppearanceObserver {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Reads the current system appearance snapshot on the main thread.
#[must_use]
pub fn read_appearance(mtm: MainThreadMarker) -> Appearance {
    let app = NSApplication::sharedApplication(mtm).effectiveAppearance();
    // SAFETY: reading immutable AppKit appearance name constants.
    let (aqua, dark_aqua) = unsafe { (NSAppearanceNameAqua, NSAppearanceNameDarkAqua) };
    let dark = app
        .bestMatchFromAppearancesWithNames(&NSArray::from_slice(&[aqua, dark_aqua]))
        .is_some_and(|n| n.isEqualToString(dark_aqua));
    let accent = Rc::new(Cell::new(None));
    let slot = Rc::clone(&accent);
    let block = RcBlock::new(move || {
        let cl = |v: f64| (!v.is_nan()).then(|| v.clamp(0.0, 1.0));
        let col = NSColor::controlAccentColor()
            .colorUsingColorSpace(&NSColorSpace::sRGBColorSpace())
            .and_then(|c| {
                Some([
                    cl(c.redComponent())?,
                    cl(c.greenComponent())?,
                    cl(c.blueComponent())?,
                    cl(c.alphaComponent())?,
                ])
            });
        slot.set(col);
    });
    app.performAsCurrentDrawingAppearance(&block);
    Appearance {
        dark,
        accent_rgba: accent.get().unwrap_or(FALLBACK_ACCENT_RGBA),
        increase_contrast: increase_contrast(),
    }
}

#[cfg(feature = "testing")]
pub(crate) fn verify_reentrant_drop(mtm: MainThreadMarker) -> Result<(), &'static str> {
    use objc2::rc::autoreleasepool;

    use crate::appkit::testing::SelfDropProbe;

    let make_kvo = || {
        let (probe, trigger) = SelfDropProbe::new();
        let obj = AppearanceKvo::alloc(mtm).set_ivars(Box::new(move || trigger.drop_owner()));
        // SAFETY: `NSObject`'s `-init` returns an initialized object.
        let kvo: Retained<AppearanceKvo> = unsafe { msg_send![super(obj), init] };
        let kvo_ptr: *const AppearanceKvo = Retained::as_ptr(&kvo);
        probe.arm(kvo);
        (probe, kvo_ptr)
    };

    let (probe, kvo_ptr) = make_kvo();
    // SAFETY: `kvo_ptr` is live in `probe` and matches the KVO observer signature.
    autoreleasepool(|_| unsafe {
        let () = msg_send![
            kvo_ptr,
            observeValueForKeyPath: None::<&NSString>,
            ofObject: None::<&AnyObject>,
            change: None::<&NSDictionary<NSKeyValueChangeKey, AnyObject>>,
            context: kvo_ctx()
        ];
    });
    probe.verify(
        "AppearanceKvo deallocated while observeValueForKeyPath: was still running",
        "AppearanceKvo leaked after observeValueForKeyPath:",
    )?;

    let (probe, kvo_ptr) = make_kvo();
    // SAFETY: `kvo_ptr` is live in `probe` and implements `garyWmAppearanceChanged`.
    autoreleasepool(|_| unsafe {
        let () = msg_send![kvo_ptr, garyWmAppearanceChanged];
    });
    probe.verify(
        "AppearanceKvo deallocated while garyWmAppearanceChanged was still running",
        "AppearanceKvo leaked after garyWmAppearanceChanged",
    )
}
