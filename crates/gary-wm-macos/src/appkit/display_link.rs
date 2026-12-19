use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::NSScreen;
use objc2_foundation::{NSObject, NSRunLoop, NSRunLoopCommonModes};

use super::guarded;
use super::workspace::{NotificationObserver, WorkspaceNotification};

type FrameCallback = Rc<dyn Fn(u64, Duration)>;

define_class!(
    // SAFETY: `NSObject` has no subclassing requirements and this class has no `Drop`.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[name = "GaryWmDisplayLinkTarget"]
    #[ivars = FrameCallback]
    struct TickTarget;
    // SAFETY: `NSObjectProtocol` has no safety requirements.
    unsafe impl NSObjectProtocol for TickTarget {}
    impl TickTarget {
        // SAFETY: selector takes one `CADisplayLink` object and returns nothing.
        #[unsafe(method(tick:))]
        #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "nanos fit u64")]
        fn tick(&self, link: &AnyObject) {
            let _ = guarded(|| {
                // SAFETY: `link` is the `CADisplayLink` calling its target.
                let (ts, dur): (f64, f64) = unsafe { (msg_send![link, timestamp], msg_send![link, duration]) };
                let n = (ts * 1_000_000_000.0).round();
                let timestamp_nanos = if n.is_nan() || n <= 0.0 { 0 } else { n as u64 };
                let duration = Duration::try_from_secs_f64(dur).unwrap_or(Duration::ZERO);
                (self.ivars())(timestamp_nanos, duration);
            });
        }
    }
);

struct Link {
    link: Retained<AnyObject>,
    #[expect(dead_code, reason = "target kept alive for CADisplayLink")]
    target: Retained<TickTarget>,
}

impl Link {
    fn create(mtm: MainThreadMarker, on_frame: FrameCallback) -> Option<Self> {
        let screen = NSScreen::mainScreen(mtm).or_else(|| NSScreen::screens(mtm).firstObject())?;
        let target = TickTarget::alloc(mtm).set_ivars(on_frame);
        // SAFETY: `NSObject`'s `-init` returns an initialized object.
        let target: Retained<TickTarget> = unsafe { msg_send![super(target), init] };
        let obj: &AnyObject = &target;
        // SAFETY: `displayLinkWithTarget:selector:` returns a +0 object retained by the run loop.
        let link: Option<Retained<AnyObject>> =
            unsafe { msg_send![&*screen, displayLinkWithTarget: obj, selector: sel!(tick:)] };
        let link = link?;
        // SAFETY: `setPaused:` and `addToRunLoop:forMode:` match `CADisplayLink`.
        unsafe {
            let _: () = msg_send![&*link, setPaused: false];
            let _: () = msg_send![&*link, addToRunLoop: &*NSRunLoop::mainRunLoop(), forMode: NSRunLoopCommonModes];
        }
        Some(Self { link, target })
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        // SAFETY: `invalidate` takes no arguments; link is not used after drop.
        unsafe {
            let _: () = msg_send![&*self.link, invalidate];
        }
    }
}

struct DisplayLinkState {
    running: bool,
    link: Option<Link>,
}

/// `CADisplayLink` wrapper delivering `(timestamp_nanos, duration)` ticks on the main thread and
/// rebuilding automatically across display reconfiguration.
pub struct DisplayLink {
    mtm: MainThreadMarker,
    on_frame: FrameCallback,
    state: Rc<RefCell<DisplayLinkState>>,
    #[expect(dead_code, reason = "screen notification observer kept alive")]
    observer: NotificationObserver,
}

impl DisplayLink {
    /// Creates a paused display link invoking `on_frame(timestamp_nanos, duration)` on each tick.
    #[must_use]
    pub fn new(mtm: MainThreadMarker, on_frame: impl Fn(u64, Duration) + 'static) -> Self {
        let on_frame: FrameCallback = Rc::new(on_frame);
        let state = Rc::new(RefCell::new(DisplayLinkState {
            running: false,
            link: None,
        }));
        let (weak, cb) = (Rc::downgrade(&state), Rc::clone(&on_frame));
        let observer = NotificationObserver::observe(
            mtm,
            WorkspaceNotification::ScreenParametersChanged,
            move |_| {
                if let Some(rc) = weak.upgrade()
                    && let Ok(mut st) = rc.try_borrow_mut()
                {
                    st.link = st
                        .running
                        .then(|| Link::create(mtm, Rc::clone(&cb)))
                        .flatten();
                }
            },
        );
        Self {
            mtm,
            on_frame,
            state,
            observer,
        }
    }

    /// Starts or resumes frame callbacks.
    pub fn start(&self) {
        let Ok(mut st) = self.state.try_borrow_mut() else {
            return;
        };
        st.running = true;
        match &st.link {
            // SAFETY: `setPaused:` takes a `BOOL`.
            Some(l) => unsafe {
                let _: () = msg_send![&*l.link, setPaused: false];
            },
            None => st.link = Link::create(self.mtm, Rc::clone(&self.on_frame)),
        }
    }

    /// Pauses frame callbacks without tearing down the underlying `CADisplayLink`.
    pub fn stop(&self) {
        let Ok(mut st) = self.state.try_borrow_mut() else {
            return;
        };
        st.running = false;
        if let Some(l) = &st.link {
            // SAFETY: `setPaused:` takes a `BOOL`.
            unsafe {
                let _: () = msg_send![&*l.link, setPaused: true];
            }
        }
    }

    /// Stops and invalidates the underlying `CADisplayLink`.
    pub fn invalidate(&self) {
        let Ok(mut st) = self.state.try_borrow_mut() else {
            return;
        };
        st.running = false;
        st.link = None;
    }
}
