use std::cell::RefCell;
use std::collections::VecDeque;
use std::io::Write;
use std::panic::PanicHookInfo;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gary_wm_config::Color;
use gary_wm_core::effect::{Effect, Level, LinkCommand, MenuModel};
use gary_wm_core::event::{ConfigLoad, Event, Input, LaunchInfo, TerminateCause};
use gary_wm_core::ports::Observe;
use gary_wm_core::root::Wm;
use gary_wm_core::theme::AppearanceSample;
use gary_wm_core::timer::Tokens;
use gary_wm_macos::MainThread;
use gary_wm_macos::appkit::appearance::{Appearance, AppearanceObserver};
use gary_wm_macos::appkit::application::{
    self, ActivationPolicy, DelegateCallbacks, TerminateReply,
};
use gary_wm_macos::appkit::displays::DisplayReconfigObserver;
use gary_wm_macos::appkit::power::PowerObserver;
use gary_wm_macos::appkit::workspace::NotificationObserver;
use gary_wm_macos::process::RecoveryWatchdog;
use gary_wm_macos::run_loop::{MailboxSender, Mode, RunLoop, Timer};
use gary_wm_macos::signals::{Signal, SignalWait, SignalWatcher};
use gary_wm_macos::spi::{Connection, EventSubscription};
use gary_wm_socket::ServerConfig;
use gary_wm_types::WindowId;

use crate::cli::{ExitStatus, Paths};
use crate::platform::executors::{Executors, load_config};
use crate::platform::observe::MacObserve;
use crate::platform::sources::{
    ConfigWatchSource, DisplayLinkSource, Timers, start_display_reconfig, start_power,
    start_skylight, start_workspace,
};
use crate::platform::ui::AppUi;
use crate::platform::{Item, Queue, bounded, stamp, write_stderr};
use crate::socket::SocketBridge;
use crate::swipe_compositor::SwipeCompositor;
use crate::swipe_tap::SwipeTap;
use crate::taps::{MacTaps, Taps};

pub const QUIT_PATIENCE: Duration = Duration::from_secs(10);
pub const ABORT_RETRY: Duration = Duration::from_millis(100);
pub const WATCHED_SIGNALS: [Signal; 3] = [Signal::Terminate, Signal::Interrupt, Signal::Hangup];
const STOP_BUDGET: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AppPhase {
    #[default]
    NotLaunched,
    Running,
    Quitting,
    Stopped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppEvent {
    DidFinishLaunching,
    StartFailed,
    Signal(i32),
    ShouldTerminate,
    DriverStopped,
    Deadline(u64),
    AbortRefused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppAction {
    StartDriver,
    Deliver(TerminateCause),
    AnswerNow,
    AnswerLater,
    ReplyTerminate,
    Terminate,
    Abort,
    ArmDeadline(u64, Duration),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AppMachine {
    phase: AppPhase,
    cause: Option<TerminateCause>,
    deadline: u64,
}

impl AppMachine {
    pub const fn new() -> Self {
        Self {
            phase: AppPhase::NotLaunched,
            cause: None,
            deadline: 0,
        }
    }
    pub const fn phase(&self) -> AppPhase {
        self.phase
    }

    pub fn step(&mut self, event: AppEvent) -> Vec<AppAction> {
        use {AppAction as A, AppEvent as E, AppPhase as P};
        match (self.phase, event) {
            (P::NotLaunched, E::DidFinishLaunching) => {
                self.phase = P::Running;
                vec![A::StartDriver]
            }
            (P::NotLaunched | P::Running, E::Signal(n)) => {
                self.cause = Some(TerminateCause::Signal(n));
                vec![A::Terminate]
            }
            (P::NotLaunched | P::Stopped, E::ShouldTerminate) => {
                self.phase = P::Stopped;
                vec![A::AnswerNow]
            }
            (P::Running, E::StartFailed | E::DriverStopped) => {
                self.phase = P::Stopped;
                vec![A::Terminate]
            }
            (P::Running, E::ShouldTerminate) => {
                (self.phase, self.deadline) = (P::Quitting, 1);
                let cause = self.cause.unwrap_or(TerminateCause::Quit);
                vec![
                    A::Deliver(cause),
                    A::AnswerLater,
                    A::ArmDeadline(1, QUIT_PATIENCE),
                ]
            }
            (P::Quitting, E::ShouldTerminate) => vec![A::Abort, A::AnswerLater],
            (P::Quitting, E::Signal(_)) => vec![A::Abort],
            (P::Quitting, E::Deadline(t)) if t == self.deadline => vec![A::Abort],
            (P::Quitting, E::AbortRefused) => {
                self.deadline = self.deadline.saturating_add(1);
                vec![A::ArmDeadline(self.deadline, ABORT_RETRY)]
            }
            (P::Quitting, E::DriverStopped) => {
                self.phase = P::Stopped;
                vec![A::ReplyTerminate]
            }
            _ => vec![],
        }
    }
}

pub fn support_directory(home: &Path) -> PathBuf {
    home.join("Library/Application Support/gary-wm")
}
pub fn journal_path(home: &Path) -> PathBuf {
    support_directory(home).join("journal.json")
}

fn appearance_sample(a: Appearance) -> AppearanceSample {
    AppearanceSample {
        dark: a.dark,
        accent: Color {
            red: a.accent_rgba[0],
            green: a.accent_rgba[1],
            blue: a.accent_rgba[2],
            alpha: a.accent_rgba[3],
        },
        increase_contrast: a.increase_contrast,
    }
}

pub fn launch_info(
    paths: &Paths,
    home: &Path,
    config: ConfigLoad,
    appearance: AppearanceSample,
) -> LaunchInfo {
    let s = |p: &Path| p.to_string_lossy().into_owned();
    LaunchInfo {
        config_path: s(&paths.config),
        socket_path: s(&paths.socket),
        config,
        support_directory: s(&support_directory(home)),
        journal_path: s(&journal_path(home)),
        window_server_events: true,
        appearance,
    }
}

pub fn launch(paths: &Paths, home: &Path) -> ExitStatus {
    let Some(mtm) = MainThread::new() else {
        return ExitStatus::Failure;
    };
    std::panic::set_hook(Box::new(|info: &PanicHookInfo<'_>| {
        let p = info.payload();
        let msg = p
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| p.downcast_ref::<String>().map(String::as_str))
            .unwrap_or("a panic without a message");
        let loc = info
            .location()
            .map_or_else(String::new, |l| format!(" at {}:{}", l.file(), l.line()));
        let cur = std::thread::current();
        let name = cur.name().unwrap_or("unnamed");
        write_stderr(&format!(
            "{} gary-wm: panicked on thread {name}{loc}: {msg}\n",
            stamp()
        ));
    }));
    let Ok((_mailbox, sender)) = RunLoop::main(mtm).and_then(|rl| rl.mailbox(Mode::Common)) else {
        return ExitStatus::Failure;
    };
    let w = sender.clone();
    let queue = Queue::new(
        move || {
            let _ok = w.post(|| {
                let _ok = with_driver(Driver::pump);
            });
        },
        true,
    );
    let _ = application::set_activation_policy(mtm, ActivationPolicy::Accessory);
    HOST.with(|slot| {
        slot.replace(Some(Host {
            machine: AppMachine::new(),
            mtm,
            paths: paths.clone(),
            home: home.to_path_buf(),
            queue: Arc::clone(&queue),
            sender: sender.clone(),
            deadline: None,
            appearance: None,
        }))
    });
    let _delegate = application::install_delegate(
        mtm,
        DelegateCallbacks {
            did_finish_launching: || {
                let _ = handle(AppEvent::DidFinishLaunching);
            },
            should_terminate: || match handle(AppEvent::ShouldTerminate) {
                Some(true) => TerminateReply::Later,
                _ => TerminateReply::Now,
            },
        },
    );
    if let Err(e) = watch_signals(sender) {
        queue.log(Level::Warning, format!("app: signals not watched: {e}"));
    }
    application::run(mtm);
    ExitStatus::Success
}

struct Host {
    machine: AppMachine,
    mtm: MainThread,
    paths: Paths,
    home: PathBuf,
    queue: Arc<Queue>,
    sender: MailboxSender,
    deadline: Option<Timer>,
    appearance: Option<AppearanceObserver>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Life {
    Running,
    Quitting,
    Stopped,
}

struct Sources {
    _skylight: Option<EventSubscription>,
    _workspace: Vec<NotificationObserver>,
    _power: PowerObserver,
    _display_reconfig: Option<DisplayReconfigObserver>,
}

struct Driver {
    mtm: MainThread,
    mailbox: MailboxSender,
    core: Wm,
    observe: MacObserve,
    executors: Executors,
    timers: Timers,
    link: DisplayLinkSource,
    sources: Option<Sources>,
    config: Option<ConfigWatchSource>,
    socket: Option<SocketBridge>,
    watchdog: Option<RecoveryWatchdog>,
    taps: Taps<MacTaps>,
    swipe_tap: SwipeTap,
    swipe_compositor: SwipeCompositor,
    ui: AppUi,
    queue: Arc<Queue>,
    life: Life,
    command_ids: Tokens,
}

thread_local! {
    static HOST: RefCell<Option<Host>> = const { RefCell::new(None) };
    static WAITING: RefCell<VecDeque<AppEvent>> = const { RefCell::new(VecDeque::new()) };
    static SLOT: RefCell<Option<Driver>> = const { RefCell::new(None) };
}

fn with_driver<T>(body: impl FnOnce(&mut Driver) -> T) -> Result<Option<T>, ()> {
    SLOT.with(|slot| {
        let mut slot = slot.try_borrow_mut().map_err(|_| ())?;
        Ok(slot.as_mut().map(|d| {
            let out = body(d);
            d.pump();
            if d.life == Life::Quitting {
                d.post_finish();
            }
            out
        }))
    })
}

fn handle(event: AppEvent) -> Option<bool> {
    HOST.with(|slot| {
        let Ok(mut guard) = slot.try_borrow_mut() else {
            WAITING.with(|w| w.borrow_mut().push_back(event));
            return (event == AppEvent::ShouldTerminate).then_some(true);
        };
        let host = guard.as_mut()?;
        let ans = host.step(event);
        while let Some(next) = WAITING.with(|w| w.borrow_mut().pop_front()) {
            if host.step(next) == Some(false) {
                application::reply_should_terminate(host.mtm, true);
            }
        }
        ans
    })
}

impl Host {
    fn step(&mut self, event: AppEvent) -> Option<bool> {
        let mut later = None;
        let mut actions: VecDeque<AppAction> = self.machine.step(event).into();
        while let Some(action) = actions.pop_front() {
            match action {
                AppAction::StartDriver => {
                    if let Err(e) = self.start_driver() {
                        self.queue
                            .log(Level::Warning, format!("app: could not start: {e}"));
                        actions.extend(self.machine.step(AppEvent::StartFailed));
                    }
                }
                AppAction::Deliver(c) => self.queue.push(Item::Event(Event::TerminateRequested(c))),
                AppAction::AnswerNow => later = Some(false),
                AppAction::AnswerLater => later = Some(true),
                AppAction::ReplyTerminate => {
                    application::reply_should_terminate(self.mtm, true);
                }
                AppAction::Terminate => {
                    let _ok = self.sender.post(|| {
                        if let Some(mtm) = MainThread::new() {
                            application::terminate(mtm);
                        }
                    });
                }
                AppAction::Abort => {
                    let _ok = self.sender.post(|| {
                        let ev = match with_driver(|d| d.stop(true)) {
                            Ok(Some(())) => return,
                            Err(()) => AppEvent::AbortRefused,
                            Ok(None) => AppEvent::DriverStopped,
                        };
                        let _ = handle(ev);
                    });
                }
                AppAction::ArmDeadline(token, after) => {
                    self.deadline = None;
                    let fire = move || {
                        let _ = handle(AppEvent::Deadline(token));
                    };
                    let armed = RunLoop::main(self.mtm)
                        .and_then(|rl| Timer::once(&rl, after, Mode::Common, fire));
                    match armed {
                        Ok(t) => self.deadline = Some(t),
                        Err(e) => {
                            self.queue
                                .log(Level::Warning, format!("app: quit deadline not armed: {e}"));
                            let _ok = self.sender.post(fire);
                        }
                    }
                }
            }
        }
        later
    }

    fn start_driver(&mut self) -> Result<(), String> {
        let config = load_config(&self.paths.config);
        let q = Arc::clone(&self.queue);
        let (obs, raw_sample) = AppearanceObserver::start(self.mtm, move |s| {
            q.deliver(Event::Appearance(appearance_sample(s)))
        });
        let sample = appearance_sample(raw_sample);
        self.appearance = Some(obs);
        let mut launch = launch_info(&self.paths, &self.home, config, sample);
        let observe = MacObserve::new(self.mtm).ok_or("this process has no pid")?;
        let cfg = PathBuf::from(&launch.config_path);
        let executors = Executors::new(&self.queue, self.sender.clone(), cfg.clone());
        let rl = RunLoop::main(self.mtm).map_err(|e| format!("main run loop: {e}"))?;
        let q = Arc::clone(&self.queue);
        let socket = SocketBridge::start(ServerConfig::new(&self.paths.socket), move || {
            q.push(Item::Commands);
        })
        .map_err(|e| self.queue.log(Level::Warning, e.to_string()))
        .ok();
        let skylight = start_skylight(self.mtm, Arc::clone(&self.queue)).ok();
        launch.window_server_events = skylight.is_some();
        let display_reconfig = start_display_reconfig(Arc::clone(&self.queue))
            .map_err(|e| {
                self.queue.log(
                    Level::Warning,
                    format!("displays: reconfiguration callback not registered: {e}"),
                )
            })
            .ok();
        let cfg_watch = ConfigWatchSource::start(&cfg, Arc::clone(&self.queue))
            .map_err(|e| {
                self.queue
                    .log(Level::Warning, format!("config: not watched: {e}"))
            })
            .ok();
        let watchdog = RecoveryWatchdog::spawn_current_exe(Path::new(&launch.journal_path))
            .map_err(|e| {
                self.queue.log(
                    Level::Warning,
                    format!("recovery: watchdog not started: {e}"),
                )
            })
            .ok();
        if let Some(s) = &socket {
            s.open();
        }
        let drv = Driver {
            mtm: self.mtm,
            mailbox: self.sender.clone(),
            core: Wm::new(),
            observe,
            executors,
            timers: Timers::new(rl, Arc::clone(&self.queue)),
            link: DisplayLinkSource::new(self.mtm, Arc::clone(&self.queue)),
            sources: Some(Sources {
                _skylight: skylight,
                _workspace: start_workspace(self.mtm, &self.queue),
                _power: start_power(self.mtm, Arc::clone(&self.queue)),
                _display_reconfig: display_reconfig,
            }),
            config: cfg_watch,
            socket,
            watchdog,
            taps: Taps::new(Arc::clone(&self.queue)),
            swipe_tap: SwipeTap::new(self.mtm, Arc::clone(&self.queue)),
            swipe_compositor: SwipeCompositor::new(self.mtm, Arc::clone(&self.queue)),
            ui: AppUi::new(self.mtm, Arc::clone(&self.queue), || {
                with_driver(Driver::menu_opened).ok().flatten().flatten()
            }),
            queue: Arc::clone(&self.queue),
            life: Life::Running,
            command_ids: Tokens::new(),
        };
        SLOT.with(|slot| {
            slot.try_borrow_mut()
                .map(|mut g| *g = Some(drv))
                .map_err(|_| "the driver slot is busy".to_owned())
        })?;
        with_driver(|d| d.run(Event::Launched(Box::new(launch)), &mut |_| {}))
            .map(|_| ())
            .map_err(|()| "the driver slot is busy".to_owned())
    }
}

impl Driver {
    fn pump(&mut self) {
        while self.life == Life::Running {
            match self.queue.pop() {
                None => return,
                Some(Item::Event(ev)) => self.run(ev, &mut |_| {}),
                Some(Item::Commands) => {
                    while self.life == Life::Running {
                        let Some(ev) = self
                            .socket
                            .as_mut()
                            .and_then(|s| s.next_command(&mut self.command_ids))
                        else {
                            break;
                        };
                        self.run(ev, &mut |_| {});
                    }
                    if let Some(s) = self.socket.as_mut() {
                        for line in s.warnings() {
                            self.queue.log_line(&line);
                        }
                    }
                }
            }
        }
    }

    fn menu_opened(&mut self) -> Option<MenuModel> {
        self.pump();
        if self.life != Life::Running {
            return None;
        }
        let mut model = None;
        self.run(Event::MenuOpened, &mut |e| {
            if model.is_none()
                && let Effect::Menu(m) = e
            {
                model = Some(m.clone());
            }
        });
        self.pump();
        model
    }

    fn stop(&mut self, forced: bool) {
        if self.life == Life::Stopped || (!forced && self.life != Life::Quitting) {
            return;
        }
        if forced && self.life != Life::Quitting {
            self.queue
                .log(Level::Warning, "driver: stopping without the core's exit");
        }
        self.life = Life::Stopped;
        self.shutdown();
    }

    fn run(&mut self, event: Event, watch: &mut dyn FnMut(&Effect)) {
        if self.life != Life::Running {
            return;
        }
        let os: &dyn Observe = &self.observe;
        let input = Input {
            now: os.now(),
            wall: os.wall(),
            event,
        };
        let mut iter = self.core.step(input, os).into_iter();
        while let Some(effect) = iter.next() {
            watch(&effect);
            let exit = matches!(effect, Effect::Exit);
            self.execute(effect);
            if exit {
                let left = iter.count();
                if left > 0 {
                    self.queue.log(
                        Level::Warning,
                        format!("driver: {left} effects after exit not executed"),
                    );
                }
                break;
            }
        }
        self.log_frame_panics();
    }

    fn execute(&mut self, effect: Effect) {
        use Effect as E;
        match effect {
            E::Request(r) => self.executors.execute(self.mtm, r),
            E::Timer(c) => self.timers.execute(c),
            E::Log(line) => self.queue.log_line(&line),
            E::Menu(_) => {}
            E::Placeholders(view) => self.ui.placeholders(view),
            E::Covers(covers) => self.executors.set_covers(self.mtm, &covers),
            E::StartHotkeyTap => self.taps.start(),
            E::Hotkeys(c) => self.taps.apply(c),
            E::SwipeTap(on) => self.swipe_tap.set_enabled(on),
            E::SwipeOverlay(cmd) => self.swipe_compositor.execute_overlay(cmd),
            E::CaptureWorkspace {
                id,
                display,
                viewport,
                scale,
                workspace,
            } => self
                .swipe_compositor
                .capture_workspace(id, display, viewport, scale, workspace),
            E::CaptureWallpaper {
                display,
                display_id,
                display_frame,
                viewport,
                scale,
            } => {
                self.swipe_compositor.capture_wallpaper(
                    display,
                    display_id,
                    display_frame,
                    viewport,
                    scale,
                );
            }
            E::RequestScreenCaptureAccess => {
                let _ = gary_wm_macos::capture::request_screen_capture_access();
            }
            E::WatchWindows(w) => {
                let ids: Vec<WindowId> = w.into_iter().collect();
                Connection::main().watch_windows(&ids);
            }
            E::Status(view) => self.ui.status(view),
            E::DisplayLink(c) => self.link.execute(c),
            E::Reply { id, reply } => {
                if let Some(s) = self.socket.as_mut() {
                    s.reply(id, reply);
                }
            }
            E::Notice(n) => {
                if let Some(s) = self.socket.as_mut() {
                    s.publish(&n);
                }
            }
            E::FrameGate(w) => self.executors.set_gate(w),
            E::FramePasses(p) => self.executors.set_passes(p),
            E::Beep => self.ui.beep(),
            E::Onboarding(v) => self.ui.onboarding(v),
            E::Open(t) => self.ui.open(&t),
            E::LoginItem(on) => {
                // Post directly to the run-loop mailbox so `SLOT` is released before `login_item` runs.
                let _ok = self.mailbox.post(move || {
                    let _ok = with_driver(|d| d.ui.login_item(on));
                });
            }
            E::Exit => {
                self.timers.stop();
                if self.life == Life::Running {
                    self.life = Life::Quitting;
                    self.post_finish();
                }
            }
        }
    }

    fn post_finish(&self) {
        let _ok = self.mailbox.post(|| {
            let _ok = with_driver(|d| d.stop(false));
        });
    }

    fn shutdown(&mut self) {
        if let Some(s) = &self.socket {
            s.close();
        }
        let dropped = self.queue.close();
        if !dropped.is_empty() {
            self.queue.log(
                Level::Info,
                format!("driver: {} queued inputs dropped at exit", dropped.len()),
            );
        }
        drop(dropped);
        let check = |ok: bool, what: &str| {
            if !ok {
                self.queue.log(
                    Level::Warning,
                    format!("driver: {what} did not stop in time; exiting anyway"),
                );
            }
        };
        check(self.taps.shutdown_within(STOP_BUDGET), "taps");
        self.swipe_tap.shutdown();
        self.swipe_compositor.shutdown();
        if let Some(mut s) = self.socket.take() {
            for line in s.warnings() {
                self.queue.log_line(&line);
            }
            check(
                bounded("gary-wm.socket-stop", STOP_BUDGET, move || s.stop()),
                "socket",
            );
        }
        self.sources = None;
        self.link.execute(LinkCommand::Drop);
        if let Some(mut c) = self.config.take() {
            check(c.stop(STOP_BUDGET), "sources");
        }
        self.timers.stop();
        check(self.executors.stop_frames(STOP_BUDGET), "frame driver");
        self.log_frame_panics();
        check(self.executors.stop(STOP_BUDGET), "executors");
        if let Some(watchdog) = self.watchdog.take() {
            check(
                bounded("gary-wm.watchdog-stop", STOP_BUDGET, move || {
                    drop(watchdog.shutdown_and_wait());
                }),
                "watchdog",
            );
        }
        self.ui.shutdown();
        drop(std::io::stdout().flush());
        drop(std::io::stderr().flush());
        let _ok = self.mailbox.post(|| {
            let _ = handle(AppEvent::DriverStopped);
        });
    }

    fn log_frame_panics(&self) {
        let (panics, poisoned) = self.executors.take_frame_panics();
        for p in &panics {
            self.queue.log(Level::Warning, format!("frames: {p}"));
        }
        if poisoned && !panics.is_empty() {
            self.queue.log(
                Level::Warning,
                "frames: the frame driver is poisoned: frames are no longer written",
            );
        }
    }
}

fn watch_signals(sender: MailboxSender) -> std::io::Result<()> {
    let watcher = SignalWatcher::new(&WATCHED_SIGNALS)?;
    let _ = std::thread::Builder::new()
        .name("gary-wm.signals".into())
        .spawn(move || {
            loop {
                let (sigs, done) = match watcher.wait(None) {
                    Ok(SignalWait::Signals(s)) => (s, false),
                    Ok(SignalWait::Woken(s)) => (s, true),
                    Ok(SignalWait::TimedOut) => (vec![], false),
                    Err(_) => (vec![], true),
                };
                for sig in sigs {
                    let n = sig.number();
                    let _ok = sender.post(move || {
                        let _ = handle(AppEvent::Signal(n));
                    });
                }
                if done {
                    break;
                }
            }
        })?;
    Ok(())
}
