//! Stateless Tear model covering `gary-wm-types` (`Rect`, `swift::min/max`, `swift::text`),
//! `gary-wm-config` (`Config::parse`, `Color::from_hex`, `NonNegativeWidth`, `WindowWidth`,
//! `GaryPalette`, `ConfigWatcher` + `FakeFilesystem` state machine), and `gary-wm-commands`
//! (`Command::parse`, `Format`, `words`/`line`, `check_config`, `next_layout`).

mod insets;

use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{BuildHasher, BuildHasherDefault};
use std::time::Duration;

use gary_wm_commands::{
    Command, FindingLevel, Format, LayoutName, ShellCommand, WindowVariable, check_config, line,
    next_layout, words,
};
use gary_wm_config::watcher::WatcherEvent;
use gary_wm_config::watcher::fake::{FakeDriver, FakeFilesystem};
use gary_wm_config::{
    Color, Config, GaryPalette, KeyCombo, Mode, NonEmpty as CfgNonEmpty, NonNegativeWidth,
    WindowWidth, gary, theme,
};
use gary_wm_types::swift::{
    self,
    text::{self, Key},
};
use gary_wm_types::{Point, Rect};
use serde::{Deserialize, Serialize};
use tear_host::{Choice, Failure, Host, HostCtx, Hosts, Test, TestInfo, World};

const TCC_BUG: &str = "tcc-bug";
const WATCH_CFG: &str = "/tmp/w/conf/wm.toml";
const WATCH_PATHS: &[&str] = &[
    "/tmp/w",
    "/tmp/w/conf",
    WATCH_CFG,
    "/tmp/w/a",
    "/tmp/w/a/wm.toml",
    "/tmp/w/b/wm.toml",
];
const SYMLINK_TARGETS: &[&str] = &["a", "../a/wm.toml", "missing"];
const SAMPLE_COMMANDS: &[&str] = &[
    "focus left",
    "focus --boundaries-action wrap-around-the-workspace right",
    "move up",
    "move-window-to-workspace --follow 3",
    "workspace 2",
    "workspace next",
    "workspace-back-and-forth",
    "layout tiles horizontal",
    "layout floating tiling",
    "resize smart +50",
    "balance-sizes",
    "flatten-workspace-tree",
    "fullscreen",
    "reload-config",
    "enable toggle",
    "mode resize",
    "exec-and-forget echo hi",
    "list-windows --all --format %{window-id}|%{app-name}",
];
const HOSTILE_TEXTS: &[&str] = &[
    "",
    " ",
    "\t\n",
    "caf\u{e9}",
    "cafe\u{301}",
    "\u{c5}",
    "\u{212b}",
    "\u{301}x\u{200b}",
    "a\u{1039}\u{93c}",
    "\u{1100}\u{1161}\u{ac00}",
    "\u{1f468}\u{200d}\u{1f469}",
    "\u{130}\u{df}",
    "a'b\"c",
    "a-b--c",
    "\u{a0}\u{3000}",
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TccAction {
    CheckRectAlgebra {
        rect_a: [i16; 4],
        rect_b: [i16; 4],
        delta: [i16; 2],
        null_a: bool,
    },
    CheckSwiftFloat {
        kind_a: u8,
        kind_b: u8,
    },
    CheckSwiftText {
        idx_a: usize,
        idx_b: usize,
    },
    CheckConfigRoundtrip {
        ws: u64,
        inner: u8,
        bw: u8,
        r: u8,
        g: u8,
        b: u8,
        a: u8,
        hostile_idx: usize,
    },
    CheckCommandAndFormat {
        cmd_idx: usize,
        hostile_idx: usize,
        var_idx: usize,
        layout_a: usize,
        layout_b: usize,
    },
    WatchWrite {
        path_idx: usize,
        ws: u8,
        atomic: bool,
    },
    WatchSymlink {
        path_idx: usize,
        target_idx: usize,
    },
    WatchRemove {
        path_idx: usize,
    },
    WatchCreateDir {
        path_idx: usize,
    },
    WatchObservable {
        path_idx: usize,
        ok: bool,
    },
    WatchAdvance {
        ms: u64,
    },
    WatchStopAndRestart {
        init_kind: u8,
    },
    CheckGaryInsets(insets::InsetsCase),
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct TccSnap {
    pub watches: usize,
    pub reloads: usize,
}

fn bits(r: Rect) -> [u64; 4] {
    [
        r.origin.x.to_bits(),
        r.origin.y.to_bits(),
        r.size.width.to_bits(),
        r.size.height.to_bits(),
    ]
}

fn eqf(a: Rect, b: Rect) -> bool {
    (a.is_null() && b.is_null()) || a == b
}

fn make_watcher(init_kind: u8) -> FakeDriver {
    let mut fs = FakeFilesystem::new();
    let _ = fs.create_dir("/tmp/w/a");
    let _ = fs.write("/tmp/w/a/wm.toml", "workspaces = 1\n");
    if init_kind != 1 {
        let _ = fs.create_dir("/tmp/w/conf");
    }
    let _ = match init_kind {
        0 => fs.write(WATCH_CFG, "workspaces = 3\n"),
        1 => fs.symlink("/tmp/w/conf", "a"),
        _ => fs.symlink(WATCH_CFG, "../a/wm.toml"),
    };
    FakeDriver::start(fs, WATCH_CFG)
}

fn float_from_kind(kind: u8) -> f64 {
    match kind % 8 {
        0 => 0.0,
        1 => -0.0,
        2 => f64::NAN,
        3 => f64::INFINITY,
        4 => f64::NEG_INFINITY,
        5 => -42.5,
        6 => 1.0,
        _ => 1e12,
    }
}

pub struct TccApp {
    watcher: FakeDriver,
    bug_enabled: bool,
}

impl TccApp {
    fn open_fresh(bug_enabled: bool) -> Self {
        Self {
            watcher: make_watcher(0),
            bug_enabled,
        }
    }

    fn snap(&self) -> TccSnap {
        TccSnap {
            watches: self.watcher.watcher.watches().len(),
            reloads: self.watcher.reloads.len(),
        }
    }

    fn apply_action(&mut self, action: TccAction) -> Result<TccSnap, Failure> {
        match action {
            TccAction::CheckRectAlgebra {
                rect_a: [ax, ay, aw, ah],
                rect_b: [bx, by, bw, bh],
                delta: [dx, dy],
                null_a,
            } => {
                let a = if null_a {
                    Rect::NULL
                } else {
                    Rect::new(
                        f64::from(ax) / 4.0,
                        f64::from(ay) / 4.0,
                        f64::from(aw) / 4.0,
                        f64::from(ah) / 4.0,
                    )
                };
                let b = Rect::new(
                    f64::from(bx) / 4.0,
                    f64::from(by) / 4.0,
                    f64::from(bw) / 4.0,
                    f64::from(bh) / 4.0,
                );
                let s = a.standardized();
                if !a.is_null()
                    && !(s == a
                        && eqf(s.standardized(), s)
                        && s.size.width >= 0.0
                        && s.size.height >= 0.0)
                {
                    return Err(Failure::assert(
                        "rect-standardize",
                        format!("bad standardize: {a:?} -> {s:?}"),
                    ));
                }
                if !eqf(a.intersection(b), b.intersection(a))
                    || !a.intersection(Rect::NULL).is_null()
                {
                    return Err(Failure::assert(
                        "rect-intersection-commutes",
                        format!("intersection mismatch: {a:?}, {b:?}"),
                    ));
                }
                if !a.contains_rect(Rect::NULL) || bits(a.union(Rect::NULL)) != bits(a) {
                    return Err(Failure::assert(
                        "rect-null-identity",
                        format!("null identity failed for {a:?}"),
                    ));
                }
                if !a.union(b).contains_rect(a) {
                    return Err(Failure::assert(
                        "rect-union-contains",
                        format!("union failed to contain {a:?}"),
                    ));
                }
                let ins = a.inset_by(f64::from(dx) / 4.0, f64::from(dy) / 4.0);
                if !(ins.is_null()
                    || eqf(
                        ins.inset_by(-f64::from(dx) / 4.0, -f64::from(dy) / 4.0),
                        a.standardized(),
                    ))
                {
                    return Err(Failure::assert(
                        "rect-inset-roundtrip",
                        format!("inset roundtrip failed: {a:?}"),
                    ));
                }
                let integral = a.integral();
                if !(a.is_null()
                    || (integral.contains_rect(a) && eqf(integral.integral(), integral)))
                {
                    return Err(Failure::assert(
                        "rect-integral",
                        format!("integral failed: {a:?} -> {integral:?}"),
                    ));
                }
                let p = Point::new(f64::from(bx) / 4.0, f64::from(by) / 4.0);
                let expected = !a.is_empty()
                    && p.x >= a.min_x()
                    && p.x < a.max_x()
                    && p.y >= a.min_y()
                    && p.y < a.max_y();
                if a.contains_point(p) != expected {
                    return Err(Failure::assert(
                        "rect-contains-point",
                        format!("contains_point mismatch for {a:?}, {p:?}"),
                    ));
                }
                if self.bug_enabled {
                    return Err(Failure::assert(
                        "tcc-planted-bug",
                        "planted bug triggered in rect algebra",
                    ));
                }
            }
            TccAction::CheckSwiftFloat { kind_a, kind_b } => {
                let (f1, f2) = (float_from_kind(kind_a), float_from_kind(kind_b));
                let mx = if f2 >= f1 { f2 } else { f1 };
                let mn = if f2 < f1 { f2 } else { f1 };
                if swift::max(f1, f2).to_bits() != mx.to_bits()
                    || swift::min(f1, f2).to_bits() != mn.to_bits()
                {
                    return Err(Failure::assert(
                        "swift-minmax-bits",
                        format!("min/max mismatch for {f1:?}, {f2:?}"),
                    ));
                }
            }
            TccAction::CheckSwiftText { idx_a, idx_b } => {
                let a = HOSTILE_TEXTS[idx_a % HOSTILE_TEXTS.len()];
                let b = HOSTILE_TEXTS[idx_b % HOSTILE_TEXTS.len()];
                let parts: Vec<&str> = text::characters(a).collect();
                if parts.concat() != a || parts.len() != text::character_count(a) {
                    return Err(Failure::assert(
                        "text-graphemes",
                        format!("grapheme split mismatch for {a:?}"),
                    ));
                }
                let c = text::nfc(a);
                if matches!(c, Cow::Borrowed(_)) != (c == a)
                    || !matches!(text::nfc(&c), Cow::Borrowed(_))
                {
                    return Err(Failure::assert(
                        "text-nfc-idempotent",
                        format!("NFC idempotence failed for {a:?}"),
                    ));
                }
                let (same, ord) = (text::equal(a, b), text::compare(a, b));
                if same != text::equal(b, a)
                    || ord != text::compare(b, a).reverse()
                    || (ord == Ordering::Equal) != same
                    || text::less(a, b) != (ord == Ordering::Less)
                {
                    return Err(Failure::assert(
                        "text-eq-ord",
                        format!("eq/ord mismatch for {a:?}, {b:?}"),
                    ));
                }
                let (ka, kb) = (Key::new(a), Key::new(b));
                let hash = |k: &Key| BuildHasherDefault::<DefaultHasher>::default().hash_one(k);
                if (ka == kb) != same
                    || ka.cmp(&kb) != text::nfc(a).cmp(&text::nfc(b))
                    || (same && hash(&ka) != hash(&kb))
                {
                    return Err(Failure::assert(
                        "text-key-hash",
                        format!("Key contract broken for {a:?}, {b:?}"),
                    ));
                }
                for n in 0..=parts.len() {
                    if !text::has_prefix(a, &parts[..n].concat())
                        || text::drop_first(a, n) != parts[n..].concat()
                    {
                        return Err(Failure::assert(
                            "text-prefix-drop",
                            format!("prefix/drop failed at {n} for {a:?}"),
                        ));
                    }
                }
                let mut om = text::split(a, "-", false);
                om.retain(|p| !p.is_empty());
                if text::split(a, "-", true) != om
                    || !text::split_whitespace(a).iter().all(|r| !r.is_empty())
                {
                    return Err(Failure::assert(
                        "text-split",
                        format!("split failed for {a:?}"),
                    ));
                }
            }
            TccAction::CheckConfigRoundtrip {
                ws,
                inner,
                bw,
                r,
                g,
                b,
                a,
                hostile_idx,
            } => {
                let raw = HOSTILE_TEXTS[hostile_idx % HOSTILE_TEXTS.len()];
                match Config::parse(raw) {
                    Ok(c) => {
                        if c.workspaces.get() < 1 {
                            return Err(Failure::assert(
                                "config-workspaces-nonzero",
                                "workspaces < 1",
                            ));
                        }
                    }
                    Err(err) => {
                        if err.message.is_empty() || (!err.path.is_empty() && err.line.is_none()) {
                            return Err(Failure::assert(
                                "config-error-wellformed",
                                format!("bad error: {err:?}"),
                            ));
                        }
                    }
                }
                let ws_clamped = (ws % 12) + 1;
                let bw_clamped = bw % 101;
                let doc = format!(
                    "workspaces = {ws_clamped}\n[gaps]\ninner = {inner}\n[borders]\nwidth = {bw_clamped}\n[mode.main]\n'alt-h' = 'focus left'\n"
                );
                let c = Config::parse(&doc)
                    .map_err(|e| Failure::assert("config-valid-parse", format!("{e:?}")))?;
                let combo = KeyCombo::parse("alt-h")
                    .map_err(|e| Failure::assert("keycombo-parse", format!("{e:?}")))?;
                if c.workspaces.get() != ws_clamped
                    || c.gaps.inner.horizontal != i64::from(inner)
                    || c.borders.width != f64::from(bw_clamped)
                    || !c.modes["main"].bindings.contains_key(&combo)
                {
                    return Err(Failure::assert(
                        "config-fields-match",
                        "parsed config fields did not match input",
                    ));
                }
                let hex = format!("#{r:02x}{g:02x}{b:02x}{a:02x}");
                let col = Color::from_hex(&hex)
                    .map_err(|e| Failure::assert("color-hex-parse", format!("{e:?}")))?;
                let up = Color::from_hex(&hex.to_ascii_uppercase())
                    .map_err(|e| Failure::assert("color-hex-upper", format!("{e:?}")))?;
                if up != col || theme::hex(col) != hex {
                    return Err(Failure::assert(
                        "color-hex-roundtrip",
                        format!("{hex} -> {}", theme::hex(col)),
                    ));
                }
                let width_val = f64::from(bw) - 20.0;
                if !NonNegativeWidth::new(width_val)
                    .is_none_or(|w| (0.0..=100.0).contains(&w.get()))
                {
                    return Err(Failure::assert(
                        "non-negative-width-bounds",
                        "width out of bounds",
                    ));
                }
                let share = f64::from(inner) / 100.0;
                if !WindowWidth::new(share).is_none_or(|w| (0.1..=1.0).contains(&w.get())) {
                    return Err(Failure::assert(
                        "window-width-bounds",
                        "share out of bounds",
                    ));
                }
                let pal = GaryPalette::parse(raw);
                for key in ["accent", "muted", "background", "foreground"] {
                    let Some(c) = pal.color(key) else {
                        return Err(Failure::assert(
                            "gary-palette-keys",
                            format!("missing {key}"),
                        ));
                    };
                    if ![c.red, c.green, c.blue, c.alpha]
                        .into_iter()
                        .all(|v| v.is_finite() && (0.0..=1.0).contains(&v))
                    {
                        return Err(Failure::assert(
                            "gary-palette-finite",
                            format!("non-finite color for {key}"),
                        ));
                    }
                }
                match gary::parse_gary_color(raw) {
                    Ok(Some(res)) => {
                        if res.key.is_empty()
                            || !res.alpha.is_none_or(|al| (0.0..=1.0).contains(&al))
                        {
                            return Err(Failure::assert(
                                "gary-color-valid",
                                format!("bad gary color: {res:?}"),
                            ));
                        }
                    }
                    Ok(None) if raw.starts_with("gary:") => {
                        return Err(Failure::assert(
                            "gary-color-prefix",
                            "gary: returned Ok(None)",
                        ));
                    }
                    Err(e) if e.message.is_empty() || !raw.starts_with("gary:") => {
                        return Err(Failure::assert(
                            "gary-color-err",
                            format!("bad error: {e:?}"),
                        ));
                    }
                    _ => {}
                }
            }
            TccAction::CheckCommandAndFormat {
                cmd_idx,
                hostile_idx,
                var_idx,
                layout_a,
                layout_b,
            } => {
                let raw_cmd = SAMPLE_COMMANDS[cmd_idx % SAMPLE_COMMANDS.len()];
                let cmd = Command::parse(raw_cmd)
                    .map_err(|e| Failure::assert("command-parse", format!("{raw_cmd}: {e}")))?;
                let formatted = cmd.to_string();
                let reparsed = Command::parse(&formatted)
                    .map_err(|e| Failure::assert("command-reparse", format!("{formatted}: {e}")))?;
                if reparsed != cmd {
                    return Err(Failure::assert(
                        "command-roundtrip",
                        format!("{cmd:?} != {reparsed:?}"),
                    ));
                }
                let key =
                    KeyCombo::parse("a").map_err(|e| Failure::assert("key-a", format!("{e:?}")))?;
                let mut cfg = Config::default();
                let mut m = Mode::default();
                m.bindings.insert(key, CfgNonEmpty::one(formatted.clone()));
                cfg.modes.insert("main".into(), m);
                if let Command::Mode(ref n) = cmd {
                    cfg.modes.insert(n.as_str().into(), Mode::default());
                }
                if !check_config(&cfg).is_empty() {
                    return Err(Failure::assert(
                        "check-config-valid",
                        format!("unexpected findings for {formatted}"),
                    ));
                }
                if !matches!(cmd, Command::ExecAndForget(_)) {
                    let bad = format!("{cmd} bogus");
                    if let Some(main) = cfg.modes.get_mut("main") {
                        main.bindings.insert(key, CfgNonEmpty::one(bad.clone()));
                    }
                    let fs = check_config(&cfg);
                    if fs.len() != 1 || fs[0].level() != FindingLevel::Error {
                        return Err(Failure::assert(
                            "check-config-rejects-bogus",
                            format!("expected 1 error for {bad}, got {fs:?}"),
                        ));
                    }
                }
                let val = HOSTILE_TEXTS[hostile_idx % HOSTILE_TEXTS.len()].to_owned();
                let args = vec!["focus".to_owned(), val.clone()];
                if words(&line(&args)) != args {
                    return Err(Failure::assert(
                        "words-line-roundtrip",
                        format!("args roundtrip failed for {args:?}"),
                    ));
                }
                let var = WindowVariable::ALL[var_idx % WindowVariable::ALL.len()];
                let suffix = "\u{301}";
                let fmt = Format::<WindowVariable>::parse(&format!("%{{{}}}{suffix}", var.name()))
                    .map_err(|e| Failure::assert("format-parse", format!("{e}")))?;
                let rendered = fmt.render(&[BTreeMap::from([(var, val.clone())])]);
                if rendered != format!("{val}{suffix}") {
                    return Err(Failure::assert(
                        "format-combining-mark",
                        format!("rendered {rendered:?} != {val:?}{suffix:?}"),
                    ));
                }
                if Command::parse(&format!("'exec-and-forget' {suffix}echo")).ok()
                    != ShellCommand::new(format!("{suffix}echo")).map(Command::ExecAndForget)
                {
                    return Err(Failure::assert(
                        "exec-and-forget-combining",
                        "exec-and-forget scalar parsing mismatch",
                    ));
                }
                let all = LayoutName::ALL;
                let la = all[layout_a % all.len()];
                let lb = all[layout_b % all.len()];
                if la != lb {
                    let pair = gary_wm_commands::NonEmpty::new(la, [lb]);
                    if next_layout(&pair, &[la]) != lb || next_layout(&pair, &[lb]) != la {
                        return Err(Failure::assert(
                            "next-layout-cycles",
                            "next_layout did not alternate",
                        ));
                    }
                }
            }
            TccAction::WatchWrite {
                path_idx,
                ws,
                atomic,
            } => {
                let p = WATCH_PATHS[path_idx % WATCH_PATHS.len()];
                let body = format!("workspaces = {}\n", (ws % 9) + 1);
                let _ = if atomic {
                    self.watcher.fs.save_atomically(p, &body)
                } else {
                    self.watcher.fs.write(p, &body)
                };
            }
            TccAction::WatchSymlink {
                path_idx,
                target_idx,
            } => {
                let p = WATCH_PATHS[path_idx % WATCH_PATHS.len()];
                let t = SYMLINK_TARGETS[target_idx % SYMLINK_TARGETS.len()];
                let _ = self.watcher.fs.symlink(p, t);
            }
            TccAction::WatchRemove { path_idx } => {
                let p = WATCH_PATHS[path_idx % WATCH_PATHS.len()];
                let _ = self.watcher.fs.remove(p);
            }
            TccAction::WatchCreateDir { path_idx } => {
                let p = WATCH_PATHS[path_idx % WATCH_PATHS.len()];
                let _ = self.watcher.fs.create_dir(p);
            }
            TccAction::WatchObservable { path_idx, ok } => {
                let p = WATCH_PATHS[path_idx % WATCH_PATHS.len()];
                self.watcher.fs.set_observable(p, ok);
            }
            TccAction::WatchAdvance { ms } => {
                self.watcher.advance(Duration::from_millis(ms));
                self.watcher.reloads.clear();
            }
            TccAction::WatchStopAndRestart { init_kind } => {
                self.watcher.step(WatcherEvent::Stop);
                if !self.watcher.watcher.watches().is_empty() {
                    return Err(Failure::assert(
                        "watcher-stop-clears-watches",
                        "watches remained after Stop",
                    ));
                }
                self.watcher = make_watcher(init_kind % 3);
            }
            TccAction::CheckGaryInsets(case) => insets::check_gary_insets(case)?,
        }
        Ok(self.snap())
    }
}

pub struct TccHost;

impl Host for TccHost {
    type App = TccApp;
    type Action = TccAction;
    type Reply = TccSnap;
    type Snap = TccSnap;

    fn open(&self, ctx: &HostCtx) -> Result<TccApp, Failure> {
        Ok(TccApp::open_fresh(ctx.bug.as_deref() == Some(TCC_BUG)))
    }

    fn act(&self, app: &mut TccApp, action: TccAction, _ctx: &HostCtx) -> Result<TccSnap, Failure> {
        app.apply_action(action)
    }

    fn observe(&self, app: &TccApp, _ctx: &HostCtx) -> Option<TccSnap> {
        Some(app.snap())
    }
}

pub struct TypesConfigCommandsTest;

impl Test for TypesConfigCommandsTest {
    type State = ();
    type Action = TccAction;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "types-config-commands".to_owned(),
            description: Some(
                "gary-wm-types geometry/Unicode, gary-wm-config parse/watcher state machine, and gary-wm-commands contracts"
                    .to_owned(),
            ),
            max_steps: Some(30),
            bug: Some(TCC_BUG.to_owned()),
            services: None,
            hosts: vec!["tcc".to_owned()],
            concurrency: None,
            allow_pending: None,
            processes: None,
            cover: None,
        }
    }

    fn hosts(&self) -> Hosts {
        Hosts::new().host("tcc", TccHost)
    }

    fn state(&self) {}

    fn choices(&self, _w: &World<'_, ()>) -> Vec<Choice<TccAction>> {
        let mut c = Vec::new();
        for (ax, aw, null_a) in [
            (-100, 400, false),
            (0, -200, false),
            (50, 0, false),
            (0, 0, true),
        ] {
            c.push(Choice::exact(TccAction::CheckRectAlgebra {
                rect_a: [ax, -50, aw, 300],
                rect_b: [25, 10, 200, 150],
                delta: [12, -8],
                null_a,
            }));
        }
        for ka in 0..8 {
            c.push(Choice::exact(TccAction::CheckSwiftFloat {
                kind_a: ka,
                kind_b: (ka + 3) % 8,
            }));
        }
        for i in 0..HOSTILE_TEXTS.len().min(6) {
            c.push(Choice::exact(TccAction::CheckSwiftText {
                idx_a: i,
                idx_b: (i + 1) % HOSTILE_TEXTS.len(),
            }));
            c.push(Choice::exact(TccAction::CheckConfigRoundtrip {
                ws: (i as u64) + 1,
                inner: (i as u8) * 3,
                bw: (i as u8) * 15,
                r: (i as u8).wrapping_mul(41),
                g: (i as u8).wrapping_mul(73),
                b: (i as u8).wrapping_mul(109),
                a: 255 - (i as u8) * 20,
                hostile_idx: i,
            }));
        }
        for ci in 0..SAMPLE_COMMANDS.len().min(8) {
            c.push(Choice::exact(TccAction::CheckCommandAndFormat {
                cmd_idx: ci,
                hostile_idx: ci % HOSTILE_TEXTS.len(),
                var_idx: ci,
                layout_a: ci,
                layout_b: ci + 1,
            }));
        }
        for p in 0..WATCH_PATHS.len() {
            c.push(
                Choice::exact(TccAction::WatchWrite {
                    path_idx: p,
                    ws: (p as u8) + 1,
                    atomic: false,
                })
                .weight(2),
            );
            c.push(
                Choice::exact(TccAction::WatchWrite {
                    path_idx: p,
                    ws: (p as u8) + 2,
                    atomic: true,
                })
                .weight(2),
            );
            c.push(Choice::exact(TccAction::WatchSymlink {
                path_idx: p,
                target_idx: p % SYMLINK_TARGETS.len(),
            }));
            c.push(Choice::exact(TccAction::WatchRemove { path_idx: p }));
            c.push(Choice::exact(TccAction::WatchCreateDir { path_idx: p }));
            c.push(Choice::exact(TccAction::WatchObservable {
                path_idx: p,
                ok: p % 2 == 0,
            }));
        }
        c.push(Choice::exact(TccAction::WatchAdvance { ms: 200 }).weight(3));
        c.push(Choice::exact(TccAction::WatchAdvance { ms: 700 }).weight(2));
        c.push(Choice::exact(TccAction::WatchStopAndRestart {
            init_kind: 0,
        }));
        c.push(Choice::exact(TccAction::WatchStopAndRestart {
            init_kind: 1,
        }));
        c.push(Choice::exact(TccAction::WatchStopAndRestart {
            init_kind: 2,
        }));
        insets::push_inset_choices(&mut c);
        c
    }

    fn act(&self, w: &mut World<'_, ()>, action: TccAction) -> Result<(), Failure> {
        w.send("tcc", action);
        Ok(())
    }

    fn check(&self, w: &World<'_, ()>) -> Result<(), Failure> {
        let app = w.app::<TccApp>("tcc");
        if let Err(v) = app.watcher.watcher.check_invariants() {
            return Err(Failure::assert("watcher-invariants", format!("{v:?}")));
        }
        Ok(())
    }
}
