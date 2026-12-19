#![allow(unsafe_code)]
use crate::run_loop::Mode;
use crate::support::{self, CallbackPanic, PanicLog};
use gary_wm_types::Point;
use objc2::rc::{Retained, autoreleasepool};
use objc2_app_kit::{NSEvent, NSTouchPhase};
use objc2_core_foundation::{CFMachPort, CFRetained, CFRunLoop, CFRunLoopSource};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement,
    CGEventTapProxy, CGEventType,
};
use objc2_foundation::{NSObject, NSObjectProtocol};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::rc::Rc;

macro_rules! c_enums {
    ($($name:ident { $($v:ident = $c:literal),+ };)+) => {$(
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        #[repr(u32)]
        pub enum $name { $($v = $c),+ }
    )+};
}
c_enums! {
    TapLocation { Hid = 0, Session = 1, AnnotatedSession = 2 };
    TapPlacement { Head = 0, Tail = 1 };
    TapMode { Filter = 0, ListenOnly = 1 };
}

macro_rules! event_kinds {
    ($($v:ident = $c:literal;)+) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum EventKind { $($v,)+ Other(u8) }
        impl EventKind {
            #[must_use]
            pub const fn code(self) -> u32 { match self { $(Self::$v => $c,)+ Self::Other(c) => c as u32 } }
            #[must_use]
            pub const fn from_code(c: u32) -> Option<Self> {
                match c {
                    $($c => Some(Self::$v),)+
                    #[expect(clippy::cast_possible_truncation, reason = "code < 64")]
                    0..64 => Some(Self::Other(c as u8)),
                    _ => None,
                }
            }
        }
    };
}
event_kinds! {
    Null = 0; LeftMouseDown = 1; LeftMouseUp = 2; RightMouseDown = 3; RightMouseUp = 4;
    MouseMoved = 5; LeftMouseDragged = 6; RightMouseDragged = 7; KeyDown = 10; KeyUp = 11;
    FlagsChanged = 12; ScrollWheel = 22; TabletPointer = 23; TabletProximity = 24;
    OtherMouseDown = 25; OtherMouseUp = 26; OtherMouseDragged = 27; Gesture = 29;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct ModifierFlags(u64);
impl ModifierFlags {
    #[must_use]
    pub const fn bits(self) -> u64 {
        self.0
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct EventMask(u64);
impl EventMask {
    #[must_use]
    pub fn of(ks: &[EventKind]) -> Self {
        Self(ks.iter().fold(0, |m, k| m | (1 << (k.code() & 63))))
    }
    #[must_use]
    pub const fn contains(self, k: EventKind) -> bool {
        self.0 & (1 << (k.code() & 63)) != 0
    }
    #[must_use]
    pub const fn bits(self) -> u64 {
        self.0
    }
}
macro_rules! plain_enums {
    ($($name:ident { $($v:ident),+ };)+) => {$(
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum $name { $($v),+ }
    )+};
}
plain_enums! {
    DisableReason { Timeout, UserInput };
    Recovery { ReEnable, StayDisabled };
    TapAction { Pass, Consume };
    TapError { CreateFailed, NoSource, NoRunLoop };
}
err_impl! { TapError => |s, f| write!(f, "event_tap: {s:?}"); }

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TapSpec {
    pub location: TapLocation,
    pub placement: TapPlacement,
    pub mode: TapMode,
    pub mask: EventMask,
}
impl TapSpec {
    #[must_use]
    pub fn hotkeys() -> Self {
        use EventKind::{FlagsChanged, KeyDown, LeftMouseUp};
        Self {
            location: TapLocation::Session,
            placement: TapPlacement::Head,
            mode: TapMode::Filter,
            mask: EventMask::of(&[KeyDown, FlagsChanged, LeftMouseUp]),
        }
    }
    #[must_use]
    pub fn gestures() -> Self {
        Self {
            location: TapLocation::Hid,
            placement: TapPlacement::Head,
            mode: TapMode::ListenOnly,
            mask: EventMask::of(&[EventKind::Gesture]),
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GestureTouchPhase {
    Active,
    Ended,
    Cancelled,
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GestureTouch {
    pub device_id: u64,
    pub touch_id: u64,
    pub x: f64,
    pub y: f64,
    pub phase: GestureTouchPhase,
    pub resting: bool,
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InputEvent {
    pub kind: EventKind,
    pub flags: ModifierFlags,
    pub location: Point,
    pub timestamp: u64,
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TapNotice {
    Input(InputEvent),
    Disabled(DisableReason),
    Unknown(u32),
}
#[derive(Clone, Copy)]
pub struct EventRef<'a>(&'a CGEvent);
impl EventRef<'_> {
    #[must_use]
    pub fn raw_integer_field(self, field: u32) -> i64 {
        CGEvent::integer_value_field(Some(self.0), CGEventField(field))
    }

    /// Extracts normalized trackpad touches from a `CGEvent` of kind `EventKind::Gesture` (type 29)
    /// via `+[NSEvent eventWithCGEvent:]` and `-[NSEvent allTouches]`.
    #[must_use]
    pub fn gesture_touches(self) -> Vec<GestureTouch> {
        autoreleasepool(|_| {
            let Some(ns_event) = NSEvent::eventWithCGEvent(self.0) else {
                return Vec::new();
            };
            let touches = ns_event.allTouches();
            let mut out = Vec::with_capacity(touches.len());
            for touch in touches {
                let raw_phase = touch.phase();
                let phase = if raw_phase.contains(NSTouchPhase::Cancelled) {
                    GestureTouchPhase::Cancelled
                } else if raw_phase.contains(NSTouchPhase::Ended) {
                    GestureTouchPhase::Ended
                } else if raw_phase.intersects(
                    NSTouchPhase::Began | NSTouchPhase::Moved | NSTouchPhase::Stationary,
                ) {
                    GestureTouchPhase::Active
                } else {
                    continue;
                };
                let pos = touch.normalizedPosition();
                let device_id = touch.device().map_or(0, |d| objc_identity_hash(&d));
                let touch_id = objc_identity_hash(&touch.identity());
                out.push(GestureTouch {
                    device_id,
                    touch_id,
                    x: pos.x,
                    y: pos.y,
                    phase,
                    resting: touch.isResting(),
                });
            }
            out
        })
    }
}

fn objc_identity_hash(obj: &Retained<objc2::runtime::AnyObject>) -> u64 {
    obj.downcast_ref::<NSObject>().map_or_else(
        || Retained::as_ptr(obj) as usize as u64,
        |o| o.hash() as u64,
    )
}

const OFF: u8 = 0;
const ON: u8 = 1;
const DEAD: u8 = 2;
type Handler = dyn FnMut(TapNotice, EventRef<'_>) -> TapAction;
struct Context {
    state: Cell<u8>,
    port: RefCell<Option<CFRetained<CFMachPort>>>,
    recovery: Recovery,
    mode: TapMode,
    handler: RefCell<Box<Handler>>,
    panics: PanicLog,
    passed_busy: Cell<u64>,
    queued: RefCell<VecDeque<DisableReason>>,
}
impl Context {
    fn set_enabled(&self, on: bool) {
        if let Some(p) = self.port.borrow().clone() {
            CGEvent::tap_enable(&p, on);
        }
    }
    fn call(&self, first: TapNotice, ev: EventRef<'_>) -> TapAction {
        if self.handler.try_borrow_mut().is_err() {
            if let TapNotice::Disabled(r) = first {
                self.queued.borrow_mut().push_back(r);
            } else {
                self.passed_busy
                    .set(self.passed_busy.get().saturating_add(1));
            }
            return TapAction::Pass;
        }
        let (mut out, mut cur) = (None, Some(first));
        while let Some(n) = cur {
            let Ok(mut h) = self.handler.try_borrow_mut() else {
                break;
            };
            let r = support::catch("event tap", || h(n, ev));
            drop(h);
            let act = r.unwrap_or_else(|p| {
                self.panics.record(p);
                if self.state.replace(DEAD) == ON {
                    self.set_enabled(false);
                }
                TapAction::Pass
            });
            out.get_or_insert(act);
            cur = self
                .queued
                .borrow_mut()
                .pop_front()
                .map(TapNotice::Disabled);
        }
        out.unwrap_or(TapAction::Pass)
    }
}

pub struct EventTap {
    source: CFRetained<CFRunLoopSource>,
    run_loop: CFRetained<CFRunLoop>,
    context: Rc<Context>,
}
impl EventTap {
    pub fn new(
        spec: TapSpec,
        recovery: Recovery,
        handler: impl FnMut(TapNotice, EventRef<'_>) -> TapAction + 'static,
    ) -> Result<Self, TapError> {
        let run_loop = CFRunLoop::current().ok_or(TapError::NoRunLoop)?;
        let context = Rc::new(Context {
            state: Cell::new(OFF),
            port: RefCell::new(None),
            recovery,
            mode: spec.mode,
            handler: RefCell::new(Box::new(handler)),
            panics: PanicLog::default(),
            passed_busy: Cell::new(0),
            queued: RefCell::new(VecDeque::new()),
        });
        let loc = CGEventTapLocation(spec.location as u32);
        let pl = CGEventTapPlacement(spec.placement as u32);
        let opt = CGEventTapOptions(spec.mode as u32);
        let info = Rc::as_ptr(&context).cast_mut().cast();
        // SAFETY: `trampoline` matches `CGEventTapCallBack`; `context` outlives port and active callouts.
        let port =
            unsafe { CGEvent::tap_create(loc, pl, opt, spec.mask.bits(), Some(trampoline), info) }
                .ok_or(TapError::CreateFailed)?;
        CGEvent::tap_enable(&port, false);
        let Some(source) = CFMachPort::new_run_loop_source(None, Some(&port), 0) else {
            port.invalidate();
            return Err(TapError::NoSource);
        };
        run_loop.add_source(Some(&source), Mode::Common.cf());
        *context.port.borrow_mut() = Some(port);
        Ok(Self {
            source,
            run_loop,
            context,
        })
    }
    pub fn enable(&self) {
        if self.context.state.get() == OFF {
            self.context.state.set(ON);
            self.context.set_enabled(true);
        }
    }
    pub fn disable(&self) {
        if self.context.state.get() == ON {
            self.context.state.set(OFF);
            self.context.set_enabled(false);
        }
    }
    pub fn take_panics(&self) -> Vec<CallbackPanic> {
        self.context.panics.take()
    }
    pub fn take_passed_while_busy(&self) -> u64 {
        self.context.passed_busy.replace(0)
    }
}
impl Drop for EventTap {
    fn drop(&mut self) {
        let was_on = self.context.state.replace(DEAD) == ON;
        if let Some(p) = self.context.port.borrow_mut().take() {
            if was_on {
                CGEvent::tap_enable(&p, false);
            }
            p.invalidate();
        }
        self.run_loop
            .remove_source(Some(&self.source), Mode::Common.cf());
        self.source.invalidate();
    }
}
unsafe extern "C-unwind" fn trampoline(
    _: CGEventTapProxy,
    kind: CGEventType,
    event: NonNull<CGEvent>,
    user_info: *mut c_void,
) -> *mut CGEvent {
    let (pass, ptr) = (event.as_ptr(), user_info.cast_const().cast::<Context>());
    if ptr.is_null() {
        return pass;
    }
    // SAFETY: live `Rc<Context>` owned by `EventTap`; bump strong count across self-drop; `event` is valid.
    let (ctx, ev) = unsafe {
        Rc::increment_strong_count(ptr);
        (Rc::from_raw(ptr), event.as_ref())
    };
    let (view, active) = (EventRef(ev), ctx.state.get() == ON);
    let notice = match kind.0 {
        0xFFFF_FFFE => TapNotice::Disabled(DisableReason::Timeout),
        0xFFFF_FFFF => TapNotice::Disabled(DisableReason::UserInput),
        c if active => EventKind::from_code(c).map_or(TapNotice::Unknown(c), |kind| {
            let p = CGEvent::location(Some(ev));
            TapNotice::Input(InputEvent {
                kind,
                flags: ModifierFlags(CGEvent::flags(Some(ev)).0),
                location: Point::new(p.x, p.y),
                timestamp: CGEvent::timestamp(Some(ev)),
            })
        }),
        _ => return pass,
    };
    if let TapNotice::Disabled(r) = notice {
        if active {
            match ctx.recovery {
                Recovery::ReEnable => ctx.set_enabled(true),
                Recovery::StayDisabled => ctx.state.set(OFF),
            }
            let _ignored = ctx.call(TapNotice::Disabled(r), view);
        }
        return pass;
    }
    match (ctx.mode, ctx.call(notice, view)) {
        (TapMode::Filter, TapAction::Consume) => std::ptr::null_mut(),
        _ => pass,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gesture_tap_spec_uses_hid_head_listen_only_for_type_29() {
        let spec = TapSpec::gestures();
        assert_eq!(spec.location, TapLocation::Hid);
        assert_eq!(spec.placement, TapPlacement::Head);
        assert_eq!(spec.mode, TapMode::ListenOnly);
        assert!(spec.mask.contains(EventKind::Gesture));
        assert_eq!(spec.mask.bits(), 1 << 29);
    }
}
