use super::connection::Connection;
use super::ffi::{self, SUCCESS};
use gary_wm_types::{Pid, SpaceId, WindowId};
use objc2::MainThreadMarker;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::marker::PhantomData;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::null_mut;

const MAX_PENDING: usize = 4096;

macro_rules! event_kinds {
    ($($v:ident = $c:literal),+ $(,)?) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum EventKind { $($v,)+ }
        impl EventKind {
            pub const ALL: [Self; 15] = [$(Self::$v,)+];
            pub const fn raw(self) -> u32 { match self { $(Self::$v => $c,)+ } }
            pub const fn from_raw(raw: u32) -> Option<Self> { match raw { $($c => Some(Self::$v),)+ _ => None } }
        }
    };
}
event_kinds!(
    WindowUpdate = 723,
    WindowClose = 804,
    WindowMove = 806,
    WindowResize = 807,
    WindowReorder = 808,
    WindowLevel = 811,
    WindowUnhide = 815,
    WindowHide = 816,
    WindowTitle = 1322,
    WindowCreate = 1325,
    WindowDestroy = 1326,
    SpaceCreated = 1327,
    SpaceDestroyed = 1328,
    SpaceChange = 1401,
    FrontApp = 1508,
);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Event {
    pub kind: EventKind,
    pub window: Option<WindowId>,
    pub pid: Option<Pid>,
    pub space: Option<SpaceId>,
}
pub fn decode(raw_kind: u32, p: &[u8]) -> Option<(EventKind, Option<WindowId>, Option<SpaceId>)> {
    use EventKind::*;
    let k = EventKind::from_raw(raw_kind)?;
    let w32 = |i| {
        Some(WindowId::new(u32::from_ne_bytes(
            p.get(i..i + 4)?.try_into().ok()?,
        )))
    };
    let s64 = || {
        Some(SpaceId::new(u64::from_ne_bytes(
            p.get(0..8)?.try_into().ok()?,
        )))
    };
    let (w, s) = match k {
        WindowCreate | WindowDestroy => (w32(8)?, s64()?),
        SpaceCreated | SpaceDestroyed => (None, s64()?),
        SpaceChange | FrontApp => (None, None),
        _ => (w32(0)?, None),
    };
    Some((k, w, s))
}

pub trait EventSink {
    fn event(&mut self, event: Event);
    fn callback_failed(&mut self, _failure: CallbackFailure) {}
    fn notifications_dropped(&mut self, _dropped: usize, _first: EventKind) {}
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallbackFailure {
    pub kind: EventKind,
    pub message: String,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubscribeError {
    AlreadySubscribed,
    Registration(EventKind),
    SlotUnavailable,
}
err_impl! {
    CallbackFailure => |s, f| write!(f, "events: handler panicked on {:?}: {}", s.kind, s.message);
    SubscribeError => |s, f| write!(f, "events: {s:?}");
}

struct State {
    sink: Option<Box<dyn EventSink>>,
    dispatching: bool,
    cancelled: bool,
    pending: VecDeque<Event>,
    dropped: Option<(usize, EventKind)>,
}
thread_local! {
    static SLOT: RefCell<State> = const { RefCell::new(State {
        sink: None, dispatching: false, cancelled: false, pending: VecDeque::new(), dropped: None,
    }) };
}
fn slot<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    SLOT.with(|s| s.try_borrow_mut().ok().map(|mut s| f(&mut s)))
}
fn catching(f: impl FnOnce()) -> Result<(), String> {
    catch_unwind(AssertUnwindSafe(f)).map_err(|p| {
        p.downcast_ref::<&str>()
            .map(|s| (*s).to_owned())
            .or_else(|| p.downcast_ref::<String>().cloned())
            .unwrap_or_default()
    })
}

fn unreg() {
    // SAFETY: same proc and context registered in EventSubscription::start.
    unsafe {
        for k in EventKind::ALL {
            ffi::SLSRemoveNotifyProc(handler, k.raw(), null_mut());
        }
    }
}
#[derive(Debug)]
#[must_use = "dropping the subscription unregisters it"]
pub struct EventSubscription(PhantomData<*const ()>);
impl EventSubscription {
    pub fn start(
        _: MainThreadMarker,
        sink: impl EventSink + 'static,
    ) -> Result<Self, SubscribeError> {
        let mut b = Some(Box::new(sink) as Box<dyn EventSink>);
        slot(|s| {
            if s.sink.is_some() || s.dispatching || s.cancelled {
                return Err(SubscribeError::AlreadySubscribed);
            }
            s.sink = b.take();
            Ok(())
        })
        .ok_or(SubscribeError::SlotUnavailable)??;
        for k in EventKind::ALL {
            // SAFETY: valid notify proc and NULL context.
            if unsafe { ffi::SLSRegisterNotifyProc(handler, k.raw(), null_mut()) } != SUCCESS {
                let rel = slot(|s| s.sink.take());
                unreg();
                drop(rel.flatten());
                return Err(SubscribeError::Registration(k));
            }
        }
        Ok(Self(PhantomData))
    }
}
impl Drop for EventSubscription {
    fn drop(&mut self) {
        let Some((reg, h)) = slot(|s| match (s.sink.take(), s.dispatching) {
            (Some(h), _) => (true, Some(h)),
            (None, true) => {
                s.cancelled = true;
                (true, None)
            }
            (None, false) => (false, None),
        }) else {
            return;
        };
        if reg {
            unreg();
        }
        drop(h);
    }
}
unsafe extern "C" fn handler(kind: u32, data: *mut c_void, length: usize, _ctx: *mut c_void) {
    let len = length.min(12);
    let payload = if data.is_null() || len == 0 {
        &[][..]
    } else {
        // SAFETY: SkyLight provides `len <= 12` readable bytes at non-null `data` for this callback.
        unsafe { std::slice::from_raw_parts(data.cast::<u8>(), len) }
    };
    let _ignored = catching(|| dispatch(kind, payload));
}
fn dispatch(kind: u32, payload: &[u8]) {
    let Some((kind, window, space)) = decode(kind, payload) else {
        return;
    };
    let c = Connection::main();
    let pid = match kind {
        EventKind::WindowCreate
        | EventKind::WindowDestroy
        | EventKind::WindowClose
        | EventKind::WindowUpdate
        | EventKind::WindowUnhide => window.and_then(|w| c.window_pid(w)),
        EventKind::FrontApp => c.front_connection().and_then(Connection::connection_pid),
        _ => None,
    };
    let ev = Event {
        kind,
        window,
        pid,
        space,
    };
    let Some(mut sink) = slot(|s| {
        if s.dispatching {
            if s.pending.len() < MAX_PENDING {
                s.pending.push_back(ev);
            } else {
                s.dropped.get_or_insert((0, ev.kind)).0 += 1;
            }
            return None;
        }
        let h = s.sink.take()?;
        s.dispatching = true;
        s.pending.push_back(ev);
        Some(h)
    })
    .flatten() else {
        return;
    };
    while let Some(step) = slot(|s| {
        (!s.cancelled)
            .then(|| {
                s.dropped
                    .take()
                    .map(Err)
                    .or_else(|| s.pending.pop_front().map(Ok))
            })
            .flatten()
    })
    .flatten()
    {
        let (k, res) = match step {
            Ok(e) => (e.kind, catching(|| sink.event(e))),
            Err((n, k)) => (k, catching(|| sink.notifications_dropped(n, k))),
        };
        if let Err(message) = res {
            let _ignored = catching(|| sink.callback_failed(CallbackFailure { kind: k, message }));
        }
    }
    let rel = slot(|s| {
        (s.dispatching, s.dropped) = (false, None);
        s.pending.clear();
        if std::mem::take(&mut s.cancelled) {
            Some(sink)
        } else {
            s.sink = Some(sink);
            None
        }
    });
    drop(rel.flatten());
}
