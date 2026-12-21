pub mod config_watch;
pub mod gary_bus;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Duration;

use gary_wm_core::effect::{Level, LinkCommand};
use gary_wm_core::event::{Event, SkyEvent, SkyKind};
use gary_wm_core::power::PowerEvent as CorePowerEvent;
use gary_wm_core::time::Instant;
use gary_wm_core::timer::{TimerCommand, TimerId, TimerKind};
use gary_wm_macos::MainThread;
use gary_wm_macos::appkit::display_link::DisplayLink;
use gary_wm_macos::appkit::displays::DisplayReconfigObserver;
use gary_wm_macos::appkit::power::{PowerEvent as MacPowerEvent, PowerObserver};
use gary_wm_macos::appkit::workspace::{NotificationObserver, WorkspaceNotification};
use gary_wm_macos::display::CgError;
use gary_wm_macos::run_loop::{Mode, RunLoop, Timer};
use gary_wm_macos::spi::{
    CallbackFailure, Event as SpiEvent, EventKind, EventSink, EventSubscription, SubscribeError,
};
use gary_wm_types::Pid;

pub use self::config_watch::{
    ConfigWatchSource, MultiWatchEvent, MultiWatchState, ReloadKind, WatchBackend, WatchFile,
    reload_config_for,
};
pub use self::gary_bus::{GaryBusSource, default_garyd_socket_path};
use super::{Seam, uptime};

macro_rules! sky_map {
    ($($v:ident),* $(,)?) => {
        const fn sky_kind(k: EventKind) -> SkyKind { match k { $(EventKind::$v => SkyKind::$v,)* } }
    };
}
sky_map!(
    WindowUpdate,
    WindowTitle,
    WindowClose,
    WindowMove,
    WindowResize,
    WindowReorder,
    WindowLevel,
    WindowUnhide,
    WindowHide,
    WindowCreate,
    WindowDestroy,
    SpaceCreated,
    SpaceDestroyed,
    SpaceChange,
    FrontApp,
);

struct Sink(Seam);
impl EventSink for Sink {
    fn event(&mut self, e: SpiEvent) {
        self.0.deliver(Event::WindowServer(SkyEvent {
            kind: sky_kind(e.kind),
            window: e.window,
            pid: e.pid,
            space: e.space,
        }));
    }
    fn callback_failed(&mut self, f: CallbackFailure) {
        self.0.log(Level::Warning, f.to_string());
    }
    fn notifications_dropped(&mut self, n: usize, first: EventKind) {
        self.0.log(
            Level::Warning,
            format!("events: dropped {n} WindowServer notifications, the first {first:?}"),
        );
        self.0.deliver(Event::NotificationsDropped {
            dropped: u64::try_from(n).unwrap_or(u64::MAX),
        });
    }
}

pub fn start_skylight(mtm: MainThread, seam: Seam) -> Result<EventSubscription, SubscribeError> {
    EventSubscription::start(mtm, Sink(seam))
}

pub fn start_workspace(mtm: MainThread, seam: &Seam) -> Vec<NotificationObserver> {
    use WorkspaceNotification as N;
    let app = |f: fn(Pid) -> Event| move |p: Option<Pid>| p.map(f);
    macro_rules! obs {
        ($kind:expr, $f:expr) => {{
            let s = seam.clone();
            NotificationObserver::observe(mtm, $kind, move |p| {
                if let Some(e) = ($f)(p) {
                    s.deliver(e);
                }
            })
        }};
    }
    vec![
        obs!(N::AppActivated, app(Event::AppActivated)),
        obs!(N::AppHidden, app(Event::AppHidden)),
        obs!(N::AppUnhidden, app(Event::AppUnhidden)),
        obs!(N::AppLaunched, app(Event::AppLaunched)),
        obs!(N::AppTerminated, app(Event::AppTerminated)),
        obs!(N::ActiveSpaceChanged, |_| Some(Event::ActiveSpaceChanged)),
        obs!(N::ScreenParametersChanged, |_| Some(
            Event::ScreenParametersChanged
        )),
    ]
}

pub const fn map_power_event(ev: MacPowerEvent) -> CorePowerEvent {
    match ev {
        MacPowerEvent::WillSleep => CorePowerEvent::WillSleep,
        MacPowerEvent::DidWake => CorePowerEvent::DidWake,
        MacPowerEvent::ScreensDidSleep => CorePowerEvent::ScreensDidSleep,
        MacPowerEvent::ScreensDidWake => CorePowerEvent::ScreensDidWake,
        MacPowerEvent::SessionResigned => CorePowerEvent::SessionResigned,
        MacPowerEvent::SessionBecameActive => CorePowerEvent::SessionBecameActive,
        MacPowerEvent::ScreenLocked => CorePowerEvent::ScreenLocked,
        MacPowerEvent::ScreenUnlocked => CorePowerEvent::ScreenUnlocked,
    }
}

pub fn start_power(mtm: MainThread, seam: Seam) -> PowerObserver {
    PowerObserver::new(mtm, move |ev| {
        seam.deliver(Event::Power(map_power_event(ev)));
    })
}

pub fn start_display_reconfig(seam: Seam) -> Result<DisplayReconfigObserver, CgError> {
    DisplayReconfigObserver::new(move |_ev| {
        seam.deliver(Event::ScreenParametersChanged);
    })
}

pub struct DisplayLinkSource(DisplayLink);

impl DisplayLinkSource {
    pub fn new(mtm: MainThread, seam: Seam) -> Self {
        Self(DisplayLink::new(mtm, move |timestamp_nanos, duration| {
            seam.deliver(Event::DisplayFrame {
                timestamp: Instant::from_nanos(timestamp_nanos),
                duration,
            });
        }))
    }

    pub fn execute(&self, command: LinkCommand) {
        match command {
            LinkCommand::Start => self.0.start(),
            LinkCommand::Stop => self.0.stop(),
            LinkCommand::Drop => self.0.invalidate(),
        }
    }
}

type Armed = BTreeMap<TimerId, (u64, Instant, Timer)>;
fn drain_due(armed: &mut Armed, upto: Instant, seam: &Seam) {
    let due: Vec<TimerId> = armed
        .iter()
        .filter(|(_, (_, d, _))| *d <= upto)
        .map(|(&id, _)| id)
        .collect();
    for id in due {
        if armed.remove(&id).is_some() {
            seam.deliver(Event::Timer(id));
        }
    }
}

pub struct Timers(RunLoop, Seam, Rc<RefCell<(Armed, u64)>>);
impl Timers {
    pub fn new(rl: RunLoop, seam: Seam) -> Self {
        Self(rl, seam, Rc::new(RefCell::new((BTreeMap::new(), 0))))
    }
    pub fn execute(&mut self, cmd: TimerCommand) {
        match cmd {
            TimerCommand::Cancel(id) => {
                self.2.borrow_mut().0.remove(&id);
            }
            TimerCommand::Arm { id, after } => {
                let now = uptime();
                let mut h = self.2.borrow_mut();
                h.0.remove(&id);
                if after.is_zero() {
                    drain_due(&mut h.0, now, &self.1);
                    drop(h);
                    return self.1.deliver(Event::Timer(id));
                }
                let seq = h.1;
                h.1 = seq.wrapping_add(1);
                let (weak, seam) = (Rc::downgrade(&self.2), self.1.clone());
                let cb = move || {
                    if let Some(rc) = weak.upgrade() {
                        let mut h = rc.borrow_mut();
                        if let Some(&(s, d, _)) = h.0.get(&id)
                            && s == seq
                        {
                            drain_due(&mut h.0, d, &seam);
                        }
                    }
                };
                let tol = match id.kind {
                    TimerKind::StatusRefresh => Duration::from_millis(200),
                    TimerKind::TilerScan => Duration::from_secs(1),
                    _ => Duration::ZERO,
                };
                match Timer::once_tolerant(&self.0, after, tol, Mode::Common, cb) {
                    Ok(t) => {
                        h.0.insert(id, (seq, now.saturating_add(after), t));
                    }
                    Err(_) => {
                        drop(h);
                        self.1.deliver(Event::Timer(id));
                    }
                }
            }
        }
    }
    pub fn stop(&mut self) {
        self.2.borrow_mut().0.clear();
    }
}
