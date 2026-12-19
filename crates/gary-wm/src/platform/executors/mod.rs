pub mod ax_frames;
mod borders;
pub mod enhanced_ui;
pub mod focus;

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use gary_wm_config::{Config, ConfigError, write_default_if_missing};
use gary_wm_core::effect::{CoverPlacement, Level};
use gary_wm_core::event::{Completion, ConfigLoad, Event};
use gary_wm_core::ports::{
    AxError, AxOp, FileError, FileOp, FileReply, FileRequest, FocusRequest, FramePass,
    FrameRequest, Progress, Request, ScanRequest, SpawnError, SpawnRequest,
};
use gary_wm_frames::driver::{DispatchPriority, FrameScheduler, SystemClock};
use gary_wm_frames::scheduler::DEFAULT_SETTLE;
use gary_wm_frames::write_plan::{Responsiveness, WritePlanOptions};
use gary_wm_frames::{FrameResult, FrameWrites, LatestPasses};
use gary_wm_macos::MainThread;
use gary_wm_macos::appkit::workspace;
use gary_wm_macos::run_loop::MailboxSender;
use gary_wm_macos::spi::FocusCircuitBreaker;
use gary_wm_macos::{process, signals};
use gary_wm_types::{Pid, WindowId};

pub use self::ax_frames::step_write_ops;
use self::ax_frames::{
    AxWindowIo, ElementCache, SharedResponsiveness, SharedWrites, resolve_raise_targets,
    run_ax_job, run_focus_job, run_raise_job, shrink_undershoot_policy,
};
use self::borders::BorderWorker;
pub use self::borders::{
    DrawSpec, LastState, PendingOp, coalesce, cover_color, cover_specs, is_noop,
};
use self::enhanced_ui::EnhancedUiController;
use super::{Job, Lanes, Qos, Seam, bounded, lock, mono_now};
use crate::cli::other_tilers;

pub fn load_config(path: &Path) -> ConfigLoad {
    write_default_if_missing(path);
    Config::load(path)
}

pub fn perform_file(path: &Path, op: &FileOp) -> Result<FileReply, FileError> {
    let err = |e: io::Error| match e.kind() {
        io::ErrorKind::NotFound => FileError::NotFound,
        _ => FileError::Io(e.to_string()),
    };
    match op {
        FileOp::Read => fs::read(path).map(FileReply::Contents).map_err(err),
        FileOp::Remove => match fs::remove_file(path) {
            Ok(()) => Ok(FileReply::Done),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(FileReply::Done),
            Err(e) => Err(err(e)),
        },
        FileOp::Write(bytes) => {
            if path.file_name().is_none() {
                return Err(FileError::Io("no file name".into()));
            }
            let write = (|| -> io::Result<()> {
                if let Some(p) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                    fs::create_dir_all(p)?;
                }
                process::write_atomic_0600(path, bytes)
            })();
            write.map(|()| FileReply::Done).map_err(err)
        }
    }
}

struct WriteGuard(Arc<AtomicUsize>);
impl Drop for WriteGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

fn on_reaper(
    name: String,
    child: Child,
    f: impl FnOnce(Child) + Send + 'static,
) -> Result<(), Child> {
    let (tx, rx) = mpsc::channel();
    if thread::Builder::new()
        .name(name)
        .spawn(move || {
            if let Ok(c) = rx.recv() {
                f(c);
            }
        })
        .is_ok()
    {
        tx.send(child).map_err(|e| e.0)
    } else {
        Err(child)
    }
}

fn done(s: &Seam, c: Completion) {
    s.deliver(Event::Completed(c));
}

pub struct Executors {
    ax: Lanes,
    focus: Lanes,
    focus_gen: Arc<AtomicU64>,
    focus_breaker: Arc<Mutex<FocusCircuitBreaker>>,
    raises: Lanes,
    passes: Arc<Mutex<LatestPasses>>,
    frame_io: AxWindowIo,
    frames: Arc<FrameScheduler<AxWindowIo, SystemClock>>,
    borders: BorderWorker,
    files: Lanes,
    file_writes: Arc<AtomicUsize>,
    scans: Lanes,
    parent_env: BTreeMap<OsString, OsString>,
    path_prefix: OsString,
    unreaped: Mutex<Vec<Child>>,
    cache: Arc<ElementCache>,
    writes: SharedWrites,
    seam: Seam,
    mailbox: MailboxSender,
    config: PathBuf,
}

impl Executors {
    pub fn new(seam: &Seam, mailbox: MailboxSender, config: PathBuf) -> Self {
        let responsiveness: SharedResponsiveness = Arc::new(Mutex::new(Responsiveness::new()));
        let cache = Arc::new(ElementCache::new(seam.clone(), Arc::clone(&responsiveness)));
        let writes: SharedWrites = Arc::new(Mutex::new(FrameWrites::new()));
        let enhanced_ui = Arc::new(EnhancedUiController::start_mac(
            seam.clone(),
            Arc::clone(&responsiveness),
        ));
        let frame_io = AxWindowIo {
            cache: Arc::clone(&cache),
            writes: Arc::clone(&writes),
            enhanced_ui,
            responsiveness,
        };
        let mut path_prefix = std::env::current_exe()
            .ok()
            .and_then(|e| e.parent().map(|d| d.as_os_str().to_os_string()))
            .unwrap_or_default();
        path_prefix.push(":/opt/homebrew/bin:/opt/homebrew/sbin:/usr/local/bin:/usr/local/sbin:");
        let borders = BorderWorker::start(seam.clone());
        Self {
            ax: Lanes::new("gary-wm.ax", Qos::UserInteractive),
            focus: Lanes::new("gary-wm.frames.focus", Qos::UserInteractive),
            focus_gen: Arc::new(AtomicU64::new(0)),
            focus_breaker: Arc::new(Mutex::new(FocusCircuitBreaker::new())),
            raises: Lanes::new("gary-wm.frames.raise", Qos::Default),
            passes: Arc::default(),
            frames: Arc::new(FrameScheduler::new(frame_io.clone(), DEFAULT_SETTLE)),
            frame_io,
            borders,
            files: Lanes::new("gary-wm.files", Qos::UserInteractive),
            file_writes: Arc::new(AtomicUsize::new(0)),
            scans: Lanes::new("gary-wm.scans", Qos::Utility),
            parent_env: std::env::vars_os().collect(),
            path_prefix,
            unreaped: Mutex::default(),
            cache,
            writes,
            seam: seam.clone(),
            mailbox,
            config,
        }
    }

    fn submit_or(&self, lane: &Lanes, key: i32, job: Job, fallback: impl FnOnce() -> Completion) {
        if lane.submit(key, job).is_err() {
            done(&self.seam, fallback());
        }
    }

    fn dispatch_priority(&self, focus_first: Option<Pid>) -> DispatchPriority {
        let slow = lock(&self.frame_io.responsiveness).slow_pids();
        DispatchPriority::new()
            .with_focus_first(focus_first)
            .with_slow_pids(slow)
    }

    pub fn execute(&mut self, mtm: MainThread, req: Request) {
        use {Completion as C, FocusRequest as F, FrameRequest as FR, Request as R};
        match req {
            R::Ax(r) => {
                let (s, c, resp, eui, id, pid) = (
                    self.seam.clone(),
                    Arc::clone(&self.cache),
                    Arc::clone(&self.frame_io.responsiveness),
                    Arc::clone(&self.frame_io.enhanced_ui),
                    r.id,
                    r.pid,
                );
                let sup = matches!(r.op, AxOp::SuppressEnhancedUi);
                if self
                    .ax
                    .submit(
                        pid.get(),
                        Box::new(move || run_ax_job(&s, &c, &resp, &eui, r)),
                    )
                    .is_err()
                    && !sup
                {
                    done(
                        &self.seam,
                        C::Ax {
                            id,
                            result: Err(AxError::Timeout),
                        },
                    );
                }
            }
            R::Focus(F::Window {
                id,
                pid,
                window,
                same_app,
            }) => {
                let ep = self
                    .focus_gen
                    .fetch_add(1, Ordering::SeqCst)
                    .wrapping_add(1);
                let (g, c, b) = (
                    Arc::clone(&self.focus_gen),
                    Arc::clone(&self.cache),
                    Arc::clone(&self.focus_breaker),
                );
                let (s, mb) = (self.seam.clone(), self.mailbox.clone());
                let job = Box::new(move || {
                    run_focus_job((id, pid, window, same_app), (ep, g), c, b, s, mb)
                });
                self.submit_or(&self.focus, pid.get(), job, || C::Focused {
                    id,
                    result: Err(AxError::Timeout),
                });
            }
            R::Focus(F::Activate(pid)) => {
                let _ = workspace::activate_app(mtm, pid);
            }
            R::Focus(F::Raise(plan)) => {
                let windows = resolve_raise_targets(&plan, &self.writes, &self.passes);
                if !windows.is_empty() {
                    let permit = plan.permit;
                    let (w, c) = (Arc::clone(&self.writes), Arc::clone(&self.cache));
                    drop(
                        self.raises
                            .submit(0, Box::new(move || run_raise_job(permit, windows, &w, &c))),
                    );
                }
            }
            R::Frames(FR::Apply(p)) => self.apply_frames(p),
            R::Frames(FR::Step { permit, mut jobs }) => {
                for job in &mut jobs {
                    if job.permit.is_none() {
                        job.permit = Some(permit);
                    }
                }
                let priority = self.dispatch_priority(None);
                self.frames.step_with_priority(jobs, &priority);
            }
            R::Frames(FR::Forget(pid)) => {
                self.cache.forget_pid(pid);
                self.ax.forget(pid.get());
                self.focus.forget(pid.get());
                self.frames.forget_pid(pid);
                self.frame_io.forget_pid(pid);
            }
            R::Frames(FR::ForgetWindow(w)) => {
                self.cache.forget(|_, id| id != w);
                self.frames.forget(w);
            }
            R::Frames(FR::ForgetMinimums) => self.frames.forget_minimums(),
            R::Frames(FR::Cancel) => self.frames.cancel(),
            R::Border(r) => self.borders.send(mtm, r),
            R::Spawn(r) => self.execute_spawn(r),
            R::File(FileRequest { id, path, op }) => {
                let s = self.seam.clone();
                let guard = matches!(op, FileOp::Write(_) | FileOp::Remove).then(|| {
                    self.file_writes.fetch_add(1, Ordering::SeqCst);
                    WriteGuard(Arc::clone(&self.file_writes))
                });
                let job = Box::new(move || {
                    let result = perform_file(Path::new(&path), &op);
                    drop(guard);
                    done(&s, C::File { id, result });
                });
                let err = || FileError::Io("the file worker stopped".into());
                self.submit_or(&self.files, 0, job, || C::File {
                    id,
                    result: Err(err()),
                });
            }
            R::LoadConfig(id) => {
                let (s, path) = (self.seam.clone(), self.config.clone());
                let job = Box::new(move || {
                    done(
                        &s,
                        C::ConfigLoaded {
                            id,
                            result: Box::new(load_config(&path)),
                        },
                    )
                });
                self.submit_or(&self.files, 0, job, || C::ConfigLoaded {
                    id,
                    result: Box::new(Err(ConfigError::new("the file worker stopped"))),
                });
            }
            R::Scan(r) => self.execute_scan(r),
        }
    }

    fn apply_frames(
        &self,
        FramePass {
            id,
            permit,
            mut jobs,
            progress,
            focus_first,
            display_max_y,
        }: FramePass,
    ) {
        let fallback_options =
            WritePlanOptions::new().with_shrink_undershoot(shrink_undershoot_policy(display_max_y));
        for job in &mut jobs {
            if job.permit.is_none() {
                job.permit = Some(permit);
            }
            if job.write_options == WritePlanOptions::new() && display_max_y.is_some() {
                job.write_options = fallback_options;
            }
        }
        let priority = self.dispatch_priority(focus_first);
        let wins: Vec<WindowId> = jobs.iter().map(|j| j.id).collect();
        let (s, sched) = (self.seam.clone(), Arc::downgrade(&self.frames));
        let on_done = move |results: Vec<FrameResult>| {
            let learned = sched
                .upgrade()
                .map(|x| x.minimum_sizes_for(&wins))
                .unwrap_or_default();
            let minimums = wins.iter().map(|w| (*w, learned.get(w).copied())).collect();
            done(
                &s,
                Completion::FramePass {
                    id,
                    results,
                    minimums,
                },
            );
        };
        match progress {
            Progress::Silent => self
                .frames
                .submit_then_with_priority(jobs, &priority, on_done),
            Progress::PerProcess => {
                let s2 = self.seam.clone();
                let on_prog = move |r: &[FrameResult]| {
                    done(
                        &s2,
                        Completion::FrameProgress {
                            id,
                            results: r.to_vec(),
                        },
                    );
                };
                self.frames
                    .submit_with_progress_and_priority(jobs, &priority, on_prog, on_done);
            }
        }
    }

    fn execute_scan(&self, req: ScanRequest) {
        let s = self.seam.clone();
        match req {
            ScanRequest::OtherTilers(id) => {
                let job = Box::new(move || {
                    let pids = process::all_pids().unwrap_or_default();
                    let names = other_tilers(pids.into_iter().filter_map(process::name));
                    done(&s, Completion::OtherTilers { id, names });
                });
                self.submit_or(&self.scans, 0, job, || Completion::OtherTilers {
                    id,
                    names: vec![],
                });
            }
        }
    }

    fn execute_spawn(&self, SpawnRequest { id, command, env }: SpawnRequest) {
        let mut merged = self.parent_env.clone();
        for (k, v) in &env {
            merged.insert(OsString::from(k), OsString::from(v));
        }
        let mut path = self.path_prefix.clone();
        match merged.get(OsStr::new("PATH")) {
            Some(p) => path.push(p),
            None => path.push("/usr/bin:/bin:/usr/sbin:/sbin"),
        }
        merged.insert(OsString::from("PATH"), path);
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", &command]).env_clear().envs(&merged);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit());
        let mut unreaped = lock(&self.unreaped);
        unreaped.retain_mut(|c| matches!(c.try_wait(), Ok(None)));
        let result = match signals::foundation_child(&mut cmd).spawn() {
            Ok(child) => {
                let raw = child.id();
                if let Err(c) = on_reaper(format!("gary-wm.hook-reaper.{raw}"), child, |mut c| {
                    drop(c.wait());
                }) {
                    unreaped.push(c);
                }
                i32::try_from(raw)
                    .ok()
                    .and_then(Pid::new)
                    .ok_or_else(|| SpawnError::Failed(format!("pid {raw} out of range")))
            }
            Err(e) => {
                self.seam.log(Level::Warning, format!("exec /bin/sh: {e}"));
                Err(SpawnError::Failed(e.to_string()))
            }
        };
        drop(unreaped);
        done(&self.seam, Completion::Spawned { id, result });
    }

    pub fn set_passes(&self, passes: LatestPasses) {
        *lock(&self.passes) = passes;
    }

    pub fn set_covers(&mut self, mtm: MainThread, covers: &[CoverPlacement]) {
        self.borders.set_covers(mtm, cover_specs(covers));
    }

    pub fn set_gate(&self, gate: FrameWrites) {
        let mut w = lock(&self.writes);
        let changed = w.generation() != gate.generation() || w.state() != gate.state();
        *w = gate;
        drop(w);
        if changed {
            self.focus_gen.fetch_add(1, Ordering::SeqCst);
        }
    }

    pub fn take_frame_panics(&self) -> (Vec<String>, bool) {
        let ps = self
            .frames
            .take_panics()
            .iter()
            .map(ToString::to_string)
            .collect();
        (ps, self.frames.is_poisoned())
    }

    pub fn stop_frames(&self, within: Duration) -> bool {
        let s = Arc::clone(&self.frames);
        let frames_ok = bounded("gary-wm.frames.shutdown", within, move || s.shutdown());
        let eui_ok = self.frame_io.enhanced_ui.shutdown(within);
        frames_ok && eui_ok
    }

    pub fn stop(&mut self, within: Duration) -> bool {
        let deadline = mono_now() + within;
        for l in [&self.ax, &self.focus, &self.raises, &self.scans] {
            l.shut();
        }
        self.borders.stop(within);
        let files = self
            .files
            .drain(if self.file_writes.load(Ordering::SeqCst) > 0 {
                within.max(Duration::from_secs(3))
            } else {
                within
            });
        self.files.shut();
        let ax = self.ax.wait(deadline);
        let focus = self.focus.wait(deadline) + self.raises.wait(deadline);
        if files && ax == 0 && focus == 0 {
            return true;
        }
        let f = usize::from(!files);
        let total = f + ax + focus;
        self.seam.log(
            Level::Warning,
            format!("executors: {total} threads still running at exit (files {f}, accessibility {ax}, focus and raise {focus})"),
        );
        false
    }
}
