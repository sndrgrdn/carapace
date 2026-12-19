use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use objc2::encode::{Encode, Encoding};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send, sel};
use objc2_app_kit::NSScreen;
use objc2_foundation::{NSObject, NSRunLoop, NSRunLoopCommonModes};

use super::guarded;
use super::workspace::{NotificationObserver, WorkspaceNotification};

/// ABI-compatible layout of QuartzCore's `CAFrameRateRange` (`{ float minimum, maximum, preferred }`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
struct CaFrameRateRange {
    minimum: f32,
    maximum: f32,
    preferred: f32,
}

// SAFETY: `CaFrameRateRange` is `#[repr(C)]` with three `f32` fields matching `CAFrameRateRange`.
unsafe impl Encode for CaFrameRateRange {
    const ENCODING: Encoding = Encoding::Struct(
        "CAFrameRateRange",
        &[f32::ENCODING, f32::ENCODING, f32::ENCODING],
    );
}

/// Computes `(minimum, maximum, preferred)` Hz for `CADisplayLink.preferredFrameRateRange`
/// from `NSScreen.maximumFramesPerSecond` so ProMotion panels step up to 120 Hz while active.
#[must_use]
pub fn preferred_frame_rate_range(max_fps: isize) -> (f32, f32, f32) {
    if max_fps <= 0 {
        return (60.0, 120.0, 120.0);
    }
    #[expect(
        clippy::cast_precision_loss,
        reason = "display refresh rate <= 1000 Hz"
    )]
    let max = (max_fps.min(1000)) as f32;
    let min = if max > 60.0 { 60.0 } else { max };
    (min, max, max)
}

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
            let _keep = self.retain();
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
        let (minimum, maximum, preferred) =
            preferred_frame_rate_range(screen.maximumFramesPerSecond());
        let range = CaFrameRateRange {
            minimum,
            maximum,
            preferred,
        };
        // SAFETY: `setPreferredFrameRateRange:`, `setPaused:`, and `addToRunLoop:forMode:` match `CADisplayLink`.
        unsafe {
            let _: () = msg_send![&*link, setPreferredFrameRateRange: range];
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

#[cfg(feature = "testing")]
pub(crate) fn verify_reentrant_drop(mtm: MainThreadMarker) -> Result<(), &'static str> {
    use std::cell::Cell;

    use objc2::rc::autoreleasepool;

    use crate::appkit::testing::SelfDropProbe;

    define_class!(
        // SAFETY: `NSObject` has no subclassing requirements and this test class has no `Drop`.
        #[unsafe(super = NSObject)]
        #[thread_kind = MainThreadOnly]
        #[name = "GaryWmTestFakeDisplayLink"]
        struct FakeDisplayLink;
        // SAFETY: `NSObjectProtocol` has no safety requirements.
        unsafe impl NSObjectProtocol for FakeDisplayLink {}
        impl FakeDisplayLink {
            // SAFETY: matches `CADisplayLink.timestamp` getter returning `CFTimeInterval` (`f64`).
            #[unsafe(method(timestamp))]
            fn timestamp(&self) -> f64 {
                1.5
            }
            // SAFETY: matches `CADisplayLink.duration` getter returning `CFTimeInterval` (`f64`).
            #[unsafe(method(duration))]
            fn duration(&self) -> f64 {
                0.016
            }
        }
    );

    let (probe, trigger) = SelfDropProbe::new();
    let seen = Rc::new(Cell::new(None::<(u64, Duration)>));
    let seen_cb = Rc::clone(&seen);
    let cb: FrameCallback = Rc::new(move |ts, dur| {
        trigger.drop_owner();
        seen_cb.set(Some((ts, dur)));
    });

    let target = TickTarget::alloc(mtm).set_ivars(cb);
    // SAFETY: `NSObject`'s `-init` returns an initialized object.
    let target: Retained<TickTarget> = unsafe { msg_send![super(target), init] };
    let target_ptr: *const TickTarget = Retained::as_ptr(&target);
    probe.arm(target);

    let link = FakeDisplayLink::alloc(mtm).set_ivars(());
    // SAFETY: `NSObject`'s `-init` returns an initialized object.
    let link: Retained<FakeDisplayLink> = unsafe { msg_send![super(link), init] };
    let link_obj: &AnyObject = &link;

    // SAFETY: `target_ptr` is live in `probe` and `link_obj` responds to `timestamp`/`duration`.
    autoreleasepool(|_| unsafe {
        let () = msg_send![target_ptr, tick: link_obj];
    });

    if seen.get() != Some((1_500_000_000, Duration::from_millis(16))) {
        return Err("TickTarget::tick did not decode timestamp/duration");
    }
    probe.verify(
        "TickTarget deallocated while tick callback was still running",
        "TickTarget leaked after tick:",
    )
}

#[cfg(test)]
mod tests {
    use super::preferred_frame_rate_range;

    #[test]
    fn preferred_frame_rate_range_requests_full_promotion_rate() {
        assert_eq!(preferred_frame_rate_range(120), (60.0, 120.0, 120.0));
        assert_eq!(preferred_frame_rate_range(144), (60.0, 144.0, 144.0));
        assert_eq!(preferred_frame_rate_range(60), (60.0, 60.0, 60.0));
        assert_eq!(preferred_frame_rate_range(0), (60.0, 120.0, 120.0));
        assert_eq!(preferred_frame_rate_range(-1), (60.0, 120.0, 120.0));
    }
}
