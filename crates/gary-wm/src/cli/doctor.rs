use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use gary_wm_commands::FindingLevel;
use gary_wm_config::{Config, Monitor, PlanDisplay, WorkspacePlan};
use gary_wm_macos::MainThread;
use gary_wm_macos::appkit::application;
use gary_wm_macos::appkit::workspace::{self, SecureInputStatus};
use gary_wm_macos::spi::{Connection, SpaceType, SpiProbeReport};
use gary_wm_socket::Reply;
use gary_wm_types::swift;

use super::{Environment, ExitStatus, Host, Paths, other_tilers};

/// Severity/rendering level for a single `gary-wm doctor` diagnostic line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DoctorLevel {
    Ok,
    Warning,
    Note,
}

/// A single rendered diagnostic emitted by [`evaluate_system_checks`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorFinding {
    pub level: DoctorLevel,
    pub message: String,
}

impl DoctorFinding {
    fn ok(message: impl Into<String>) -> Self {
        Self {
            level: DoctorLevel::Ok,
            message: message.into(),
        }
    }
    fn warning(message: impl Into<String>) -> Self {
        Self {
            level: DoctorLevel::Warning,
            message: message.into(),
        }
    }
    fn note(message: impl Into<String>) -> Self {
        Self {
            level: DoctorLevel::Note,
            message: message.into(),
        }
    }
}

/// Read-only host observations evaluated by `gary-wm doctor`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorSystemSnapshot {
    pub os_version: (i64, i64, i64),
    pub all_apps_trust_keys_present: bool,
    pub trusted_standard: bool,
    pub trusted_all_apps: bool,
    pub display_count: usize,
    pub screens_have_separate_spaces: Option<bool>,
    pub user_spaces_per_display: Vec<(String, usize)>,
    pub stage_manager_enabled: Option<bool>,
    pub expose_group_apps: Option<bool>,
    pub spi_probe: SpiProbeReport,
    pub secure_event_input: SecureInputStatus,
    pub swipe_enabled: bool,
    pub swipe_animate: bool,
    pub swipe_fingers: u8,
    pub native_horiz_swipe_conflict: Option<bool>,
}

/// Returns the macOS 27.3+ System & App Protection Override note, if applicable.
#[must_use]
pub const fn doctor_protection_override_note(version: (i64, i64, i64)) -> Option<&'static str> {
    if gary_wm_macos::ax::is_27_3_or_later(version) {
        Some(
            "macOS 27.3+: grant all-apps Accessibility in System Settings > Privacy & Security > System & App Protection Override",
        )
    } else {
        None
    }
}

/// Evaluates all read-only macOS system/TCC/Spaces/SPI/Secure-Input checks from `snapshot`.
#[must_use]
pub fn evaluate_system_checks(snapshot: &DoctorSystemSnapshot) -> Vec<DoctorFinding> {
    let mut findings = Vec::new();

    if snapshot.trusted_all_apps {
        findings.push(DoctorFinding::ok(
            "this terminal has Accessibility (the app needs its own grant)",
        ));
        if let Some(note) = doctor_protection_override_note(snapshot.os_version) {
            findings.push(DoctorFinding::note(note));
        }
    } else if snapshot.all_apps_trust_keys_present && snapshot.trusted_standard {
        findings.push(DoctorFinding::warning(
            "standard Accessibility is granted, but System & App Protection Override is missing; grant it in System Settings > Privacy & Security > System & App Protection Override",
        ));
    } else {
        findings.push(DoctorFinding::ok(
            "this terminal has no Accessibility grant; only the app needs one",
        ));
        if let Some(note) = doctor_protection_override_note(snapshot.os_version) {
            findings.push(DoctorFinding::note(note));
        }
    }

    if snapshot.display_count > 1 {
        match snapshot.screens_have_separate_spaces {
            Some(false) => findings.push(DoctorFinding::warning(
                "\"Displays have separate Spaces\" is off; enable it in System Settings > Desktop & Dock > Mission Control",
            )),
            Some(true) => findings.push(DoctorFinding::ok(
                "\"Displays have separate Spaces\" is enabled",
            )),
            None => {}
        }
    }

    let multi_space_displays: Vec<(&str, usize)> = snapshot
        .user_spaces_per_display
        .iter()
        .filter(|(_, count)| *count > 1)
        .map(|(label, count)| (label.as_str(), *count))
        .collect();
    if multi_space_displays.is_empty() {
        if !snapshot.user_spaces_per_display.is_empty() {
            findings.push(DoctorFinding::ok(
                "each display has a single native Desktop Space",
            ));
        }
    } else {
        for (label, count) in multi_space_displays {
            findings.push(DoctorFinding::warning(format!(
                "{label} has {count} native Desktop Spaces; Gary WM manages virtual workspaces on a single Desktop Space per display"
            )));
        }
    }

    match snapshot.stage_manager_enabled {
        Some(true) => findings.push(DoctorFinding::warning(
            "Stage Manager is enabled; disable it in System Settings > Desktop & Dock so it does not interfere with Gary WM",
        )),
        Some(false) | None => findings.push(DoctorFinding::ok("Stage Manager is off")),
    }

    match snapshot.expose_group_apps {
        Some(false) => findings.push(DoctorFinding::warning(
            "Mission Control \"Group windows by application\" is off; enable it with: defaults write com.apple.dock expose-group-apps -bool true",
        )),
        Some(true) => findings.push(DoctorFinding::ok(
            "Mission Control groups windows by application",
        )),
        None => {}
    }

    let missing_spi = snapshot.spi_probe.missing();
    if missing_spi.is_empty() {
        findings.push(DoctorFinding::ok(format!(
            "all {} SkyLight/HIServices SPI symbols resolved",
            snapshot.spi_probe.symbols().len()
        )));
    } else {
        findings.push(DoctorFinding::warning(format!(
            "missing SkyLight/HIServices SPI symbols: {}",
            missing_spi.join(", ")
        )));
    }

    match snapshot.secure_event_input {
        SecureInputStatus::Inactive => {
            findings.push(DoctorFinding::ok("Secure Event Input is inactive"));
        }
        SecureInputStatus::Active { pid: Some(pid) } => {
            findings.push(DoctorFinding::warning(format!(
                "Secure Event Input is active (pid {pid}); global hotkeys cannot fire while it is held"
            )));
        }
        SecureInputStatus::Active { pid: None } => {
            findings.push(DoctorFinding::warning(
                "Secure Event Input is active; global hotkeys cannot fire while it is held",
            ));
        }
    }

    if snapshot.swipe_enabled {
        let n = snapshot.swipe_fingers;
        match snapshot.native_horiz_swipe_conflict {
            Some(true) => findings.push(DoctorFinding::warning(format!(
                "macOS native {n}-finger horizontal trackpad swipe is enabled and will conflict with [swipe]; disable it or switch it to another finger count in System Settings > Trackpad > More Gestures"
            ))),
            Some(false) | None => findings.push(DoctorFinding::ok(format!(
                "trackpad {n}-finger horizontal swipe has no detected macOS gesture conflict"
            ))),
        }
        if snapshot.swipe_animate {
            findings.push(DoctorFinding::note(
                "animated [swipe]: grant Screen Recording in System Settings > Privacy & Security > Screen & System Audio Recording for smooth 120fps sliding (falls back to instant switching without it)",
            ));
        }
    }

    findings
}

/// Verifies that the recovery journal directory (or its nearest existing ancestor
/// if it has not been created yet) is writable without leaving probe files behind.
pub fn check_journal_dir_writable(dir: &Path) -> Result<(), String> {
    let mut probe_dir = dir;
    while !probe_dir.exists() {
        let Some(parent) = probe_dir.parent() else {
            return Err("no existing parent directory".into());
        };
        probe_dir = parent;
    }
    if !probe_dir.is_dir() {
        return Err(format!("{} is not a directory", probe_dir.display()));
    }
    let probe = probe_dir.join(format!(".gary-wm-doctor-probe-{}", std::process::id()));
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
        .map_err(|e| e.to_string())?;
    drop(std::fs::remove_file(&probe));
    Ok(())
}

fn resolve_path(arg: &str, cwd: &Path, home: &Path) -> PathBuf {
    let joined = if arg.starts_with('/') {
        arg.to_owned()
    } else if let Some(r) = arg.strip_prefix("~/") {
        format!("{}/{r}", home.to_string_lossy().trim_end_matches('/'))
    } else {
        format!("{}/{arg}", cwd.to_string_lossy().trim_end_matches('/'))
    };
    let mut out = Vec::new();
    for seg in joined.split('/').filter(|s| !s.is_empty() && *s != ".") {
        if seg == ".." {
            out.pop();
        } else {
            out.push(seg);
        }
    }
    PathBuf::from(format!("/{}", out.join("/")))
}

fn display_label(index: usize, name: &str) -> String {
    let n = index + 1;
    if name.is_empty() {
        format!("display {n}")
    } else {
        format!("display {n} ({name})")
    }
}

pub(super) fn run_doctor(
    args: &[String],
    paths: &Paths,
    env: &Environment,
    host: &mut dyn Host,
) -> ExitStatus {
    let (mut out, mut err, mut warn) = (String::new(), 0usize, 0usize);
    macro_rules! raw { ($($t:tt)*) => {{ let _ok = writeln!(out, $($t)*); }}; }
    macro_rules! ok { ($($t:tt)*) => {{ let _ok = writeln!(out, "  ok: {}", format_args!($($t)*)); }}; }
    macro_rules! wrn { ($($t:tt)*) => {{ warn += 1; let _ok = writeln!(out, "  warning: {}", format_args!($($t)*)); }}; }
    macro_rules! bad { ($($t:tt)*) => {{ err += 1; let _ok = writeln!(out, "  error: {}", format_args!($($t)*)); }}; }

    let cfg = args
        .iter()
        .position(|a| swift::text::equal(a, "--config"))
        .and_then(|i| args.get(i + 1))
        .map_or_else(
            || paths.config.clone(),
            |p| resolve_path(p, &env.current_dir, &env.home),
        );
    let mtm = MainThread::new();
    let screens = mtm.map_or_else(Vec::new, workspace::screens);
    let raw_displays = Connection::main().displays();
    let total = raw_displays.len();
    let mut plans = Vec::with_capacity(total);
    let mut user_spaces_per_display = Vec::with_capacity(total);
    for (idx, d) in raw_displays.into_iter().enumerate() {
        let id = d.display_id;
        let name = id
            .and_then(|i| {
                screens
                    .iter()
                    .find(|s| s.display_number == Some(i.get()))
                    .map(|s| s.name.clone())
            })
            .unwrap_or_default();
        let user_space_count = d
            .spaces
            .iter()
            .filter(|s| s.space_type == SpaceType::User)
            .count();
        user_spaces_per_display.push((display_label(idx, &name), user_space_count));
        let monitor = Monitor::new(name, id.is_some_and(gary_wm_macos::display::is_main), total);
        plans.push(PlanDisplay {
            uuid: d.uuid,
            monitor,
        });
    }
    let (maj, min, pat) = application::os_version();
    let tilers = other_tilers(
        gary_wm_macos::process::all_pids()
            .unwrap_or_default()
            .into_iter()
            .filter_map(gary_wm_macos::process::name),
    );

    raw!("gary-wm doctor\n  macOS {maj}.{min}.{pat}; Gary WM is developed and tested on macOS 27");
    if maj < 27 {
        bad!("Gary WM needs macOS 27 or later");
    }
    raw!(
        "  config: {}\n  log: {}",
        cfg.display(),
        paths.log.display()
    );
    let loaded = cfg.exists().then(|| Config::load(&cfg));
    let config = match &loaded {
        None => {
            wrn!("no config file yet; the app writes the default one on first run");
            Config::shipped()
        }
        Some(Ok(c)) => {
            let (ws, bs, rs) = (c.workspaces, c.bindings.len(), c.rules.len());
            ok!("parses: {ws} workspaces, {bs} bindings, {rs} window rules");
            c
        }
        Some(Err(e)) => {
            bad!("{e}");
            Config::shipped()
        }
    };
    for f in gary_wm_commands::check_config(config) {
        match f.level() {
            FindingLevel::Error => bad!("{}", f.message()),
            FindingLevel::Warning => wrn!("{}", f.message()),
        }
    }
    let journal_dir = crate::app::support_directory(&env.home);
    match check_journal_dir_writable(&journal_dir) {
        Ok(()) => ok!(
            "recovery journal directory is writable ({})",
            journal_dir.display()
        ),
        Err(why) => bad!(
            "recovery journal directory is not writable ({}): {why}",
            journal_dir.display()
        ),
    }
    let homes = WorkspacePlan::from_config(config).homes(&plans);
    for (idx, plan) in plans.iter().enumerate() {
        let label = display_label(idx, &plan.monitor.name);
        let here: Vec<String> = homes
            .iter()
            .filter(|(_, u)| swift::text::equal(u, &plan.uuid))
            .map(|(w, _)| w.get().to_string())
            .collect();
        let ws = match here.as_slice() {
            [] => "no workspaces".to_owned(),
            [only] => format!("workspace {only}"),
            many => format!("workspaces {}", many.join(", ")),
        };
        raw!("  {label}: {ws}");
    }
    match tilers.as_slice() {
        [] => ok!("no other tiling window manager is running"),
        many => wrn!("{}", gary_wm_core::ui::other_tilers_warning(many)),
    }
    let snapshot = DoctorSystemSnapshot {
        os_version: (maj, min, pat),
        all_apps_trust_keys_present: gary_wm_macos::spi::all_apps_trust_key_names().is_some(),
        trusted_standard: gary_wm_macos::ax::is_trusted_standard(),
        trusted_all_apps: gary_wm_macos::ax::is_trusted(),
        display_count: total,
        screens_have_separate_spaces: mtm.map(workspace::screens_have_separate_spaces),
        user_spaces_per_display,
        stage_manager_enabled: workspace::stage_manager_enabled(),
        expose_group_apps: workspace::expose_group_apps(),
        spi_probe: gary_wm_macos::spi::probe_spi_symbols(),
        secure_event_input: workspace::secure_event_input(),
        swipe_enabled: config.swipe.enabled,
        swipe_animate: config.swipe.animate,
        swipe_fingers: config.swipe.fingers,
        native_horiz_swipe_conflict: config
            .swipe
            .enabled
            .then(|| workspace::native_horiz_swipe_enabled(config.swipe.fingers))
            .flatten(),
    };
    for finding in evaluate_system_checks(&snapshot) {
        match finding.level {
            DoctorLevel::Ok => ok!("{}", finding.message),
            DoctorLevel::Warning => wrn!("{}", finding.message),
            DoctorLevel::Note => raw!("  {}", finding.message),
        }
    }
    host.stdout(&out);
    out.clear();
    let q = "list-monitors --focused --format '%{monitor-name}'";
    match gary_wm_socket::send_to_app(q, &paths.socket) {
        Some(Reply::Ok(name)) => ok!("app is running, focused display: {name}"),
        _ => wrn!("app is not running ({})", paths.socket.display()),
    }
    raw!("{err} errors, {warn} warnings");
    host.stdout(&out);
    if err == 0 {
        ExitStatus::Success
    } else {
        ExitStatus::Failure
    }
}
