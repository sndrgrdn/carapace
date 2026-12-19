mod doctor;
pub mod recover;

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

pub use doctor::{
    DoctorFinding, DoctorLevel, DoctorSystemSnapshot, check_journal_dir_writable,
    doctor_protection_override_note, evaluate_system_checks,
};
pub use gary_wm_commands::cli_docs::{USAGE, help_text, skill_guide};
use gary_wm_config::Config;
use gary_wm_core::cx::Cx;
use gary_wm_core::effect::Effect;
use gary_wm_core::event::{Event, SkyKind};
use gary_wm_core::ports::Clock;
use gary_wm_core::timer::{TimerCommand, TimerId, Tokens};
use gary_wm_core::windows::{Change, TableInput, TableStep, Window, WindowEvent, WindowTable};
use gary_wm_macos::MainThread;
use gary_wm_macos::appkit::application::{self, ActivationPolicy};
use gary_wm_macos::ax::{Action, Attribute, AxElement, MessagingTimeout};
use gary_wm_macos::process::StandardStream;
use gary_wm_macos::run_loop::RunLoop;
use gary_wm_macos::spi::Connection;
use gary_wm_socket::Reply;
use gary_wm_types::{Pid, Rect, SpaceId, WindowId, swift};

use self::recover::run_recover_parked;

use crate::platform::executors::ax_frames::{ElementCache, SharedResponsiveness, find_window};
use crate::platform::observe::MacObserve;
use crate::platform::sources::{Timers, start_skylight};
use crate::platform::{Item, Queue, stamp};

pub const LOG_LIMIT_BYTES: u64 = 5_000_000;
const LOCAL: [&str; 11] = [
    "app",
    "recover",
    "debug",
    "doctor",
    "skill",
    "help",
    "--help",
    "-h",
    "version",
    "--version",
    "-v",
];
const DEBUG_USAGE: &str = "usage: gary-wm debug events|windows|ax-close <id>|ax-minimize <id>|ax-unminimize <id>|ax-frame <id> <x> <y> <w> <h>|hide-app <pid>|unhide-app <pid>\n";
const NOT_REGISTERED: &str = "debug: could not register for WindowServer notifications\n";
const DEBUG_ACTIONS: [&str; 6] = [
    "ax-close",
    "ax-minimize",
    "ax-unminimize",
    "ax-frame",
    "hide-app",
    "unhide-app",
];

pub fn word_of(arg: &str, words: &[&'static str]) -> Option<&'static str> {
    words.iter().copied().find(|w| swift::text::equal(arg, w))
}

#[must_use]
pub fn other_tilers<I: IntoIterator<Item = S>, S: AsRef<str>>(names: I) -> Vec<String> {
    let list: Vec<S> = names.into_iter().collect();
    gary_wm_core::ui::tilers_named(&list)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitStatus {
    Success,
    Failure,
    Usage,
}

impl From<ExitStatus> for ExitCode {
    fn from(s: ExitStatus) -> Self {
        Self::from(match s {
            ExitStatus::Success => 0,
            ExitStatus::Failure => 1,
            ExitStatus::Usage => 64,
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Bundle {
    pub identifier: Option<String>,
    pub short_version: Option<String>,
    pub build: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Environment {
    pub home: PathBuf,
    pub temp_dir: PathBuf,
    pub current_dir: PathBuf,
    pub bundle: Bundle,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    pub socket: PathBuf,
    pub config: PathBuf,
    pub log: PathBuf,
}

impl Paths {
    pub fn new(env: &Environment) -> Self {
        let raw = env.temp_dir.to_string_lossy();
        let t = raw.trim_end_matches('/');
        let base = if t.is_empty() && raw.starts_with('/') {
            "/"
        } else {
            t
        };
        Self {
            socket: Path::new(base).join("gary-wm.sock"),
            config: gary_wm_config::default_config_path(&env.home),
            log: env.home.join("Library/Logs/gary-wm.log"),
        }
    }
}

pub fn version_text(b: &Bundle) -> String {
    let ver = b.short_version.as_deref().unwrap_or("dev");
    let build = b.build.as_deref().unwrap_or("0");
    format!("gary-wm {ver} ({build})\n")
}

pub trait Host {
    fn stdout(&mut self, text: &str) -> bool;
    fn stderr(&mut self, text: &str);
    fn read_stdin_to_end(&mut self) -> Vec<u8> {
        Vec::new()
    }
    fn ignore_recovery_signals(&mut self) {}
    fn stdout_is_discarded(&mut self) -> bool {
        false
    }
    fn redirect_output(&mut self, _log: &Path) {}
    fn watch_stdout_closed(&mut self, _on_closed: Box<dyn FnOnce() + Send>) {}
    fn launch(&mut self, _paths: &Paths) -> ExitStatus {
        ExitStatus::Success
    }
}

pub fn run(args: Vec<String>, env: Environment, host: &mut dyn Host) -> ExitStatus {
    if let [flag, journal_path] = args.as_slice()
        && swift::text::equal(flag, "--recover-parked")
    {
        return run_recover_parked(Path::new(journal_path), host);
    }
    let paths = Paths::new(&env);
    let Some((command, rest)) = args.split_first() else {
        if env.bundle.identifier.is_none() {
            host.stderr(USAGE);
            return ExitStatus::Usage;
        }
        if host.stdout_is_discarded() {
            let sz = std::fs::symlink_metadata(&paths.log)
                .ok()
                .filter(|m| m.is_file() || m.is_symlink())
                .map_or(0, |m| m.len());
            if sz > LOG_LIMIT_BYTES {
                drop(std::fs::remove_file(&paths.log));
            }
            host.redirect_output(&paths.log);
        }
        return launch_app(&paths, host);
    };
    let ok = |h: &mut dyn Host, s: &str| {
        h.stdout(s);
        ExitStatus::Success
    };
    match word_of(command, &LOCAL).unwrap_or_default() {
        "app" => launch_app(&paths, host),
        "recover" => send("recover", &paths, host),
        "debug" => run_debug(rest, host),
        "doctor" => doctor::run_doctor(rest, &paths, &env, host),
        "skill" => ok(host, &format!("{}\n", skill_guide())),
        "help" | "--help" | "-h" => ok(host, &help_text(&paths.socket)),
        "version" | "--version" | "-v" => ok(host, &version_text(&env.bundle)),
        _ => {
            let line = gary_wm_commands::line(&args);
            match gary_wm_commands::Command::parse(&line) {
                Ok(gary_wm_commands::Command::Subscribe(_)) => subscribe(&line, &paths, host),
                Ok(_) => send(&line, &paths, host),
                Err(e) => fail(host, &format!("gary-wm: {e}\n")),
            }
        }
    }
}

fn fail(host: &mut dyn Host, text: &str) -> ExitStatus {
    host.stderr(text);
    ExitStatus::Failure
}

fn launch_app(paths: &Paths, host: &mut dyn Host) -> ExitStatus {
    if gary_wm_socket::app_is_running(&paths.socket) {
        return fail(
            host,
            &format!("gary-wm: already running ({})\n", paths.socket.display()),
        );
    }
    gary_wm_config::write_default_if_missing(&paths.config);
    host.launch(paths)
}

fn send(line: &str, paths: &Paths, host: &mut dyn Host) -> ExitStatus {
    match gary_wm_socket::send_to_app(line, &paths.socket) {
        Some(r) => deliver_reply(r, host),
        None => fail(
            host,
            &format!("gary-wm: app is not running ({})\n", paths.socket.display()),
        ),
    }
}

fn subscribe(line: &str, paths: &Paths, host: &mut dyn Host) -> ExitStatus {
    let lines = match gary_wm_socket::subscribe(line, &paths.socket) {
        None => {
            return fail(
                host,
                &format!("gary-wm: app is not running ({})\n", paths.socket.display()),
            );
        }
        Some(Err(r)) => return deliver_reply(r, host),
        Some(Ok(lines)) => lines,
    };
    if let Ok(c) = lines.canceller() {
        host.watch_stdout_closed(Box::new(move || c.cancel()));
    }
    for line in lines {
        match line {
            Ok(t) if !host.stdout(&format!("{t}\n")) => return ExitStatus::Success,
            Ok(_) => {}
            Err(e) => return fail(host, &format!("gary-wm: {e}\n")),
        }
    }
    ExitStatus::Success
}

fn deliver_reply(reply: Reply, host: &mut dyn Host) -> ExitStatus {
    match reply {
        Reply::Ok(t) => {
            if !t.is_empty() {
                host.stdout(&format!("{t}\n"));
            }
            ExitStatus::Success
        }
        Reply::Error(t) => {
            if !t.is_empty() {
                host.stderr(&format!("{t}\n"));
            }
            ExitStatus::Failure
        }
    }
}

fn window_el(number: i32) -> Option<AxElement> {
    let id = WindowId::new(u32::try_from(number).ok()?)?;
    let pid = Connection::main().window_info(id)?.pid?;
    find_window(pid, id, MessagingTimeout::from_secs(1.0)?)
}

fn perform_debug(name: &str, n: i32, vals: &[f64]) -> bool {
    match name {
        "ax-close" => window_el(n)
            .and_then(|el| el.element(Attribute::CloseButton).ok().flatten())
            .is_some_and(|b| b.perform(Action::Press).is_ok()),
        "ax-minimize" | "ax-unminimize" => window_el(n).is_some_and(|el| {
            el.set_bool(Attribute::Minimized, name == "ax-minimize")
                .is_ok()
        }),
        "ax-frame" => matches!(vals, [x, y, w, h] if window_el(n).is_some_and(|el| {
            let f = Rect::new(*x, *y, *w, *h);
            el.set_position(f.origin).is_ok() && el.set_size(f.size).is_ok()
        })),
        "hide-app" | "unhide-app" => Pid::new(n).is_some_and(|p| {
            AxElement::application(p)
                .set_bool(Attribute::Hidden, name == "hide-app")
                .is_ok()
        }),
        _ => false,
    }
}

const fn kind_name(kind: SkyKind) -> &'static str {
    use SkyKind as K;
    match kind {
        K::WindowUpdate => "update",
        K::WindowClose => "close",
        K::WindowMove => "move",
        K::WindowResize => "resize",
        K::WindowReorder => "reorder",
        K::WindowLevel => "level",
        K::WindowUnhide => "unhide",
        K::WindowHide => "hide",
        K::WindowTitle => "title",
        K::WindowCreate => "create",
        K::WindowDestroy => "destroy",
        K::SpaceCreated => "space-created",
        K::SpaceDestroyed => "space-destroyed",
        K::SpaceChange => "space-change",
        K::FrontApp => "front-app",
    }
}

#[expect(clippy::cast_possible_truncation, reason = "matches Int(CGFloat)")]
fn describe(w: &Window) -> String {
    let flags: Vec<&str> = [
        (w.is_normal(), "normal"),
        (!w.ordered_in, "hidden"),
        (w.minimized, "minimized"),
        (!w.visible, "non-visible"),
        (!w.document, "non-document"),
    ]
    .into_iter()
    .filter_map(|(on, n)| on.then_some(n))
    .collect();
    let (f, sp, rad) = (w.frame, SpaceId::raw(w.space), w.corner_radius as i64);
    let (x, y, wi, h) = (
        f.min_x() as i64,
        f.min_y() as i64,
        f.width() as i64,
        f.height() as i64,
    );
    let (app, bid) = (
        w.app_name.as_deref().unwrap_or("?"),
        w.bundle_id.as_deref().unwrap_or(""),
    );
    format!(
        "wid={} pid={} space={sp} level={} radius={rad} {x},{y} {wi}x{h} [{}] {app} {bid}",
        w.id,
        w.pid,
        w.level,
        flags.join(",")
    )
}

fn event_line(time: &str, p: &WindowEvent) -> String {
    let ch = match p.change {
        Change::Added(_) => "added",
        Change::Removed(_) => "removed",
        Change::Updated(_) => "updated",
        Change::None => "none",
    };
    let mut s = format!("{time} {:<14.14} {ch}", kind_name(p.cause));
    if let Some(pid) = p.pid {
        let _ok = write!(s, " pid={pid}");
    }
    if let Some(sp) = p.space {
        let _ok = write!(s, " space={sp}");
    }
    if let Some(w) = p.window() {
        let _ok = write!(s, "  {}", describe(w));
    }
    s
}

fn run_debug(args: &[String], host: &mut dyn Host) -> ExitStatus {
    if let [name, number, rest @ ..] = args
        && let Ok(n) = number.parse::<i32>()
        && let Some(action) = word_of(name, &DEBUG_ACTIONS)
    {
        let vals: Vec<f64> = rest.iter().filter_map(|t| t.parse::<f64>().ok()).collect();
        if perform_debug(action, n, &vals) {
            return ExitStatus::Success;
        }
        return fail(host, &format!("debug: {action} {n} failed\n"));
    }
    let watch = match args {
        [only] if swift::text::equal(only, "events") => true,
        [only] if swift::text::equal(only, "windows") => false,
        _ => {
            host.stderr(DEBUG_USAGE);
            return ExitStatus::Usage;
        }
    };
    let Some(mtm) = MainThread::new() else {
        return fail(host, NOT_REGISTERED);
    };
    let _ = application::set_activation_policy(mtm, ActivationPolicy::Prohibited);
    let queue = Queue::new(|| {}, false);
    let responsiveness: SharedResponsiveness = std::sync::Arc::new(std::sync::Mutex::new(
        gary_wm_frames::write_plan::Responsiveness::new(),
    ));
    let cache = std::sync::Arc::new(ElementCache::new(
        queue.clone(),
        std::sync::Arc::clone(&responsiveness),
    ));
    let (Ok(_sky), Some(obs), Ok(rl)) = (
        start_skylight(mtm, queue.clone()),
        MacObserve::new(mtm, cache, responsiveness),
        RunLoop::main(mtm),
    ) else {
        return fail(host, NOT_REGISTERED);
    };
    let (mut table, mut tokens, config, mut armed) = (
        WindowTable::default(),
        Tokens::new(),
        Config::default(),
        BTreeSet::<TimerId>::new(),
    );
    let (mut timers, conn) = (Timers::new(rl, queue.clone()), Connection::main());
    let mut step =
        |table: &mut WindowTable, armed: &mut BTreeSet<TimerId>, input: TableInput| -> TableStep {
            let mut cx = Cx {
                now: obs.now(),
                wall: obs.wall(),
                os: &obs,
                config: &config,
                tokens: &mut tokens,
            };
            let res = table.step(&mut cx, input);
            for effect in &res.effects {
                match effect {
                    Effect::WatchWindows(ids) => {
                        conn.watch_windows(&ids.iter().copied().collect::<Vec<_>>())
                    }
                    Effect::Timer(cmd) => {
                        match *cmd {
                            TimerCommand::Arm { id, .. } => {
                                armed.insert(id);
                            }
                            TimerCommand::Cancel(id) => {
                                armed.remove(&id);
                            }
                        }
                        timers.execute(*cmd);
                    }
                    _ => {}
                }
            }
            res
        };
    drop(step(&mut table, &mut armed, TableInput::Seed));
    if !watch {
        let mut wins: Vec<&Window> = table.iter().collect();
        wins.sort_by_key(|w| w.id);
        for w in wins {
            host.stdout(&format!("{}\n", describe(w)));
        }
        return ExitStatus::Success;
    }
    host.stdout(&format!(
        "watching {} windows, ctrl-c to stop\n",
        table.iter().count()
    ));
    application::finish_launching(mtm);
    loop {
        application::pump_events_once(mtm, 0.05);
        while let Some(item) = queue.pop() {
            let input = match item {
                Item::Event(Event::WindowServer(ev)) => TableInput::Sky(ev),
                Item::Event(Event::Timer(id)) if armed.remove(&id) => TableInput::Timer(id),
                _ => continue,
            };
            let res = step(&mut table, &mut armed, input);
            if !res.published.is_empty() {
                let time = stamp();
                for p in &res.published {
                    host.stdout(&format!("{}\n", event_line(&time, p)));
                }
            }
        }
    }
}

struct MacHost(PathBuf);
impl Host for MacHost {
    fn stdout(&mut self, text: &str) -> bool {
        let mut out = std::io::stdout().lock();
        out.write_all(text.as_bytes())
            .and_then(|()| out.flush())
            .is_ok()
    }
    fn stderr(&mut self, text: &str) {
        drop(std::io::stderr().lock().write_all(text.as_bytes()));
    }
    fn read_stdin_to_end(&mut self) -> Vec<u8> {
        let mut buf = Vec::new();
        drop(std::io::stdin().lock().read_to_end(&mut buf));
        buf
    }
    fn ignore_recovery_signals(&mut self) {
        gary_wm_macos::process::ignore_recovery_signals();
    }
    fn stdout_is_discarded(&mut self) -> bool {
        gary_wm_macos::process::is_discarded(&std::io::stdout())
    }
    fn redirect_output(&mut self, log: &Path) {
        drop(std::io::stdout().lock().flush());
        drop(gary_wm_macos::process::append_to(
            StandardStream::Output,
            log,
        ));
        drop(gary_wm_macos::process::append_to(
            StandardStream::Error,
            log,
        ));
    }
    fn watch_stdout_closed(&mut self, f: Box<dyn FnOnce() + Send>) {
        gary_wm_macos::process::watch_pipe_closed(&std::io::stdout(), f);
    }
    fn launch(&mut self, paths: &Paths) -> ExitStatus {
        crate::app::launch(paths, &self.0)
    }
}

pub fn main(args: Vec<String>, env: Environment) -> ExitCode {
    run(args, env.clone(), &mut MacHost(env.home)).into()
}
