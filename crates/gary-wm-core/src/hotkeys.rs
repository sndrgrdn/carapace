use crate::chk;
use crate::close_watch::CloseHintKind;
use crate::cx::Cx;
use crate::effect::{Effect, Level, LogLine, Verdict};
use crate::event::Event;
use crate::invariant::InvariantViolation;
use gary_wm_config::{Config, Key, Mode, Modifiers, NonEmpty};
use gary_wm_types::{Point, swift::text};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::num::NonZeroU64;

pub const MAIN: &str = "main";
pub type ModeBindings = BTreeMap<KeyPress, NonEmpty<String>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct KeyCode(pub i64);

impl KeyCode {
    pub const TAB: Self = Self::of(Key::Tab);
    pub const ESCAPE: Self = Self::of(Key::Esc);
    pub const Q: Self = Self::of(Key::Q);
    pub const H: Self = Self::of(Key::H);
    pub const W: Self = Self::of(Key::W);
    pub const D: Self = Self::of(Key::D);
    pub const RETURN: Self = Self::of(Key::Enter);
    pub const KEYPAD_ENTER: Self = Self::of(Key::KeypadEnter);
    pub const fn of(key: Key) -> Self {
        Self(key.code() as i64)
    }
}
impl fmt::Display for KeyCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct EventFlags(pub u64);

impl EventFlags {
    pub const CAPS_LOCK: u64 = 0x0001_0000;
    pub const SHIFT: u64 = 0x0002_0000;
    pub const CONTROL: u64 = 0x0004_0000;
    pub const ALTERNATE: u64 = 0x0008_0000;
    pub const COMMAND: u64 = 0x0010_0000;
    pub const NUMERIC_PAD: u64 = 0x0020_0000;
    pub const SECONDARY_FN: u64 = 0x0080_0000;
    pub const fn contains(self, mask: u64) -> bool {
        self.0 & mask == mask
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct KeyPress {
    pub code: u16,
    pub modifiers: Modifiers,
}
pub const MODIFIER_FLAGS: [(u64, Modifiers); 4] = [
    (EventFlags::ALTERNATE, Modifiers::ALT),
    (EventFlags::CONTROL, Modifiers::CTRL),
    (EventFlags::COMMAND, Modifiers::CMD),
    (EventFlags::SHIFT, Modifiers::SHIFT),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AppSwitcher {
    #[default]
    Idle,
    Showing,
}
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Bindings {
    modes: BTreeMap<text::Key, ModeBindings>,
}
impl Bindings {
    pub fn from_config(config: &Config) -> Self {
        Self::new(&config.modes)
    }
    pub fn new(modes: &BTreeMap<String, Mode>) -> Self {
        Self {
            modes: modes
                .iter()
                .map(|(n, m)| {
                    (
                        text::Key::new(n.clone()),
                        m.bindings
                            .iter()
                            .map(|(c, b)| (KeyPress { code: c.key.code(), modifiers: c.modifiers }, b.clone()))
                            .collect(),
                    )
                })
                .collect(),
        }
    }
    pub fn has_mode(&self, name: &str) -> bool {
        self.mode(name).is_some()
    }
    pub fn mode(&self, name: &str) -> Option<&ModeBindings> {
        let normal = text::nfc(name);
        self.modes.iter().find(|(k, _)| k.normalized() == normal).map(|(_, b)| b)
    }
}
pub fn predicted_mode<'a>(commands: &'a [String], bindings: &Bindings) -> Option<&'a str> {
    commands.iter().rev().find_map(|line| {
        let mut w = text::split_whitespace(line).into_iter();
        let (first, target) = (w.next()?, w.next()?);
        (text::equal(first, "mode") && w.next().is_none() && bindings.has_mode(target)).then_some(target)
    })
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TapMode {
    Settled,
    Predicted { mode: String, outstanding: NonZeroU64 },
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Enabled {
    #[default]
    On,
    Off,
}
impl From<bool> for Enabled {
    fn from(on: bool) -> Self {
        if on { Self::On } else { Self::Off }
    }
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum KeyInput {
    KeyDown { code: KeyCode, flags: EventFlags, autorepeat: bool },
    KeyUp { code: KeyCode, flags: EventFlags },
    FlagsChanged { flags: EventFlags },
    LeftMouseUp { at: Point },
    TapDisabled,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Matched {
    pub commands: NonEmpty<String>,
    pub mode_after: Option<String>,
}
#[derive(Debug, Clone, PartialEq)]
#[must_use]
pub enum Decision {
    Pass,
    Swallow(Matched),
    CloseHint(CloseHintKind),
    AppSwitcherCommitted,
    LeftMouseUp { at: Point },
}
impl Decision {
    pub const fn verdict(&self) -> Verdict {
        if matches!(self, Self::Swallow(_)) { Verdict::Swallow } else { Verdict::Pass }
    }
    pub fn into_event(self) -> Option<Event> {
        match self {
            Self::Swallow(m) => {
                Some(Event::HotkeyMatched { commands: m.commands.into_vec(), mode_after: m.mode_after })
            }
            Self::CloseHint(kind) => Some(Event::CloseHint(kind)),
            Self::AppSwitcherCommitted => Some(Event::AppSwitcherCommitted),
            Self::LeftMouseUp { at } => Some(Event::LeftMouseUp { at }),
            Self::Pass => None,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeymapCommand {
    Load(Bindings),
    SetMode(String),
    BatchDispatched,
    SetEnabled(Enabled),
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModeChange {
    pub mode: String,
    pub previous: String,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keymap {
    bindings: Bindings,
    reported: String,
    tap: TapMode,
    enabled: Enabled,
    switcher: AppSwitcher,
}
impl Default for Keymap {
    fn default() -> Self {
        Self {
            bindings: Bindings::default(),
            reported: MAIN.into(),
            tap: TapMode::Settled,
            enabled: Enabled::On,
            switcher: AppSwitcher::Idle,
        }
    }
}
impl Keymap {
    pub fn current_mode(&self) -> &str {
        &self.reported
    }
    pub fn tap_mode(&self) -> &str {
        match &self.tap {
            TapMode::Settled => &self.reported,
            TapMode::Predicted { mode, .. } => mode,
        }
    }
    pub const fn tap(&self) -> &TapMode {
        &self.tap
    }
    pub const fn switcher(&self) -> AppSwitcher {
        self.switcher
    }
    pub fn decide(&mut self, input: KeyInput) -> Decision {
        let d = match input {
            KeyInput::TapDisabled => {
                self.switcher = AppSwitcher::Idle;
                Decision::Pass
            }
            KeyInput::FlagsChanged { flags } => {
                if self.switcher == AppSwitcher::Showing && !flags.contains(EventFlags::COMMAND) {
                    self.switcher = AppSwitcher::Idle;
                    Decision::AppSwitcherCommitted
                } else {
                    Decision::Pass
                }
            }
            KeyInput::LeftMouseUp { at } => {
                self.switcher = AppSwitcher::Idle;
                Decision::LeftMouseUp { at }
            }
            KeyInput::KeyUp { .. } => Decision::Pass,
            KeyInput::KeyDown { code, flags, autorepeat } => match self.match_event(code, flags) {
                Some(m) => Decision::Swallow(m),
                None => {
                    if code == KeyCode::TAB
                        && flags.contains(EventFlags::COMMAND)
                        && !flags.contains(EventFlags::CONTROL)
                        && !flags.contains(EventFlags::ALTERNATE)
                    {
                        self.switcher = AppSwitcher::Showing;
                        Decision::Pass
                    } else if self.switcher == AppSwitcher::Showing
                        && matches!(code, KeyCode::ESCAPE | KeyCode::Q | KeyCode::H)
                    {
                        self.switcher = AppSwitcher::Idle;
                        Decision::Pass
                    } else if self.enabled == Enabled::On && !autorepeat {
                        close_hint_for(code, flags).map_or(Decision::Pass, Decision::CloseHint)
                    } else {
                        Decision::Pass
                    }
                }
            },
        };
        debug_assert_eq!(self.check_invariants(), Ok(()));
        d
    }
    fn match_event(&mut self, code: KeyCode, flags: EventFlags) -> Option<Matched> {
        if self.enabled == Enabled::Off {
            return None;
        }
        let modifiers = MODIFIER_FLAGS
            .iter()
            .fold(Modifiers::NONE, |m, &(mask, f)| if flags.contains(mask) { m.union(f) } else { m });
        let press = KeyPress { code: u16::try_from(code.0).ok()?, modifiers };
        let commands = self.bindings.mode(self.tap_mode())?.get(&press)?.clone();
        let Some(next) = predicted_mode(&commands, &self.bindings).map(str::to_owned) else {
            return Some(Matched { commands, mode_after: None });
        };
        self.tap = TapMode::Predicted {
            mode: next.clone(),
            outstanding: match &self.tap {
                TapMode::Settled => NonZeroU64::MIN,
                TapMode::Predicted { outstanding, .. } => outstanding.saturating_add(1),
            },
        };
        Some(Matched { commands, mode_after: Some(next) })
    }
    pub fn apply(&mut self, command: KeymapCommand) -> Option<ModeChange> {
        let change = match command {
            KeymapCommand::Load(b) => {
                self.bindings = b;
                self.tap = TapMode::Settled;
                self.set_reported(MAIN)
            }
            KeymapCommand::SetMode(n) => {
                if self.bindings.has_mode(&n) {
                    if matches!(&self.tap, TapMode::Predicted { outstanding, .. } if *outstanding == NonZeroU64::MIN) {
                        self.tap = TapMode::Settled;
                    }
                    self.set_reported(&n)
                } else {
                    None
                }
            }
            KeymapCommand::BatchDispatched => {
                self.tap = match std::mem::replace(&mut self.tap, TapMode::Settled) {
                    TapMode::Predicted { mode, outstanding } => NonZeroU64::new(outstanding.get() - 1)
                        .map_or(TapMode::Settled, |outstanding| TapMode::Predicted { mode, outstanding }),
                    TapMode::Settled => TapMode::Settled,
                };
                None
            }
            KeymapCommand::SetEnabled(e) => {
                self.enabled = e;
                None
            }
        };
        debug_assert_eq!(self.check_invariants(), Ok(()));
        change
    }
    fn set_reported(&mut self, name: &str) -> Option<ModeChange> {
        (!text::equal(name, &self.reported)).then(|| {
            let previous = std::mem::replace(&mut self.reported, name.to_owned());
            ModeChange { mode: name.to_owned(), previous }
        })
    }
    pub fn check_invariants(&self) -> Result<(), InvariantViolation> {
        chk!(text::equal(&self.reported, MAIN) || self.bindings.has_mode(&self.reported), "hotkeys::Keymap", "mode");
        if let TapMode::Predicted { mode, .. } = &self.tap {
            chk!(self.bindings.has_mode(mode), "hotkeys::Keymap", "predicted_mode");
        }
        for m in self.bindings.modes.values() {
            chk!(m.keys().all(|p| Key::ALL.iter().any(|k| k.code() == p.code)), "hotkeys::Keymap", "key");
        }
        Ok(())
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HotkeysEvent {
    ConfigApplied,
    SetMode(String),
    BatchRan { predicted: bool },
    Enabled(Enabled),
    Refresh,
    TapStarted { running: bool },
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HotkeyTap {
    Absent(bool),
    Requested(bool),
    Running,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hotkeys {
    modes: BTreeSet<text::Key>,
    reported: String,
    tap: HotkeyTap,
}
impl Default for Hotkeys {
    fn default() -> Self {
        Self::new()
    }
}
impl Hotkeys {
    pub fn new() -> Self {
        Self { modes: BTreeSet::new(), reported: MAIN.into(), tap: HotkeyTap::Absent(true) }
    }
    pub fn mode(&self) -> &str {
        &self.reported
    }
    pub const fn active(&self) -> bool {
        match self.tap {
            HotkeyTap::Absent(on) | HotkeyTap::Requested(on) => on,
            HotkeyTap::Running => true,
        }
    }
    pub fn step_noting_mode(&mut self, cx: &mut Cx<'_>, event: HotkeysEvent) -> (Vec<Effect>, Option<ModeChange>) {
        let previous = self.reported.clone();
        let fx = match event {
            HotkeysEvent::ConfigApplied => {
                let b = Bindings::from_config(cx.config);
                self.modes = b.modes.keys().cloned().collect();
                MAIN.clone_into(&mut self.reported);
                vec![Effect::Hotkeys(KeymapCommand::Load(b))]
            }
            HotkeysEvent::SetMode(name) => {
                if self.modes.contains(&text::Key::new(name.as_str())) {
                    if !text::equal(&name, &self.reported) {
                        self.reported.clone_from(&name);
                    }
                    vec![Effect::Hotkeys(KeymapCommand::SetMode(name))]
                } else {
                    vec![Effect::Log(LogLine::plain(
                        Level::Warning,
                        format!("hotkeys: unknown mode '{name}', staying in '{}'", self.reported),
                    ))]
                }
            }
            HotkeysEvent::BatchRan { predicted } => {
                if predicted {
                    vec![Effect::Hotkeys(KeymapCommand::BatchDispatched)]
                } else {
                    Vec::new()
                }
            }
            HotkeysEvent::Enabled(e) => vec![Effect::Hotkeys(KeymapCommand::SetEnabled(e))],
            HotkeysEvent::Refresh => match self.tap {
                HotkeyTap::Absent(on) => {
                    self.tap = HotkeyTap::Requested(on);
                    vec![Effect::StartHotkeyTap]
                }
                HotkeyTap::Requested(_) | HotkeyTap::Running => Vec::new(),
            },
            HotkeysEvent::TapStarted { running } => {
                let was = self.active();
                self.tap = if running { HotkeyTap::Running } else { HotkeyTap::Absent(false) };
                if was == running {
                    Vec::new()
                } else {
                    let msg = if running {
                        "app: key bindings on"
                    } else {
                        "app: key bindings off, could not create the keyboard event tap (Accessibility?)"
                    };
                    vec![Effect::Log(LogLine::plain(Level::Info, msg.into()))]
                }
            }
        };
        debug_assert_eq!(self.check_invariants(), Ok(()));
        let change = (self.reported != previous).then(|| ModeChange { mode: self.reported.clone(), previous });
        (fx, change)
    }
    pub fn check_invariants(&self) -> Result<(), InvariantViolation> {
        chk!(
            text::equal(&self.reported, MAIN) || self.modes.contains(&text::Key::new(self.reported.as_str())),
            "hotkeys::Hotkeys",
            "mode"
        );
        Ok(())
    }
}

const fn close_hint_for(code: KeyCode, flags: EventFlags) -> Option<CloseHintKind> {
    let cmd = flags.contains(EventFlags::COMMAND);
    let ctrl = flags.contains(EventFlags::CONTROL);
    let alt = flags.contains(EventFlags::ALTERNATE);
    let shift = flags.contains(EventFlags::SHIFT);
    if code.0 == KeyCode::Q.0 && cmd && !ctrl && !alt && !shift {
        Some(CloseHintKind::App)
    } else if (code.0 == KeyCode::W.0 && cmd && !ctrl && !alt)
        || (code.0 == KeyCode::D.0 && ctrl && !cmd && !alt && !shift)
        || ((code.0 == KeyCode::RETURN.0 || code.0 == KeyCode::KEYPAD_ENTER.0) && !cmd && !ctrl && !alt && !shift)
    {
        Some(CloseHintKind::Window)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_hint_triggers_on_expected_non_swallowed_keys_only() {
        let mut km = Keymap::default();
        assert_eq!(
            km.decide(KeyInput::KeyDown {
                code: KeyCode::W,
                flags: EventFlags(EventFlags::COMMAND),
                autorepeat: false
            }),
            Decision::CloseHint(CloseHintKind::Window)
        );
        assert_eq!(
            km.decide(KeyInput::KeyDown {
                code: KeyCode::W,
                flags: EventFlags(EventFlags::COMMAND | EventFlags::SHIFT),
                autorepeat: false,
            }),
            Decision::CloseHint(CloseHintKind::Window)
        );
        assert_eq!(
            km.decide(KeyInput::KeyDown {
                code: KeyCode::Q,
                flags: EventFlags(EventFlags::COMMAND),
                autorepeat: false
            }),
            Decision::CloseHint(CloseHintKind::App)
        );
        assert_eq!(
            km.decide(KeyInput::KeyDown {
                code: KeyCode::D,
                flags: EventFlags(EventFlags::CONTROL),
                autorepeat: false
            }),
            Decision::CloseHint(CloseHintKind::Window)
        );
        assert_eq!(
            km.decide(KeyInput::KeyDown { code: KeyCode::RETURN, flags: EventFlags::default(), autorepeat: false }),
            Decision::CloseHint(CloseHintKind::Window)
        );
        // Autorepeat does not emit close hints.
        assert_eq!(
            km.decide(KeyInput::KeyDown { code: KeyCode::W, flags: EventFlags(EventFlags::COMMAND), autorepeat: true }),
            Decision::Pass
        );
        // App switcher Cmd+Tab then Q dismisses switcher without CloseHint.
        assert_eq!(
            km.decide(KeyInput::KeyDown {
                code: KeyCode::TAB,
                flags: EventFlags(EventFlags::COMMAND),
                autorepeat: false,
            }),
            Decision::Pass
        );
        assert_eq!(
            km.decide(KeyInput::KeyDown {
                code: KeyCode::Q,
                flags: EventFlags(EventFlags::COMMAND),
                autorepeat: false
            }),
            Decision::Pass
        );
        // Disabled keymap never emits CloseHint.
        let _ = km.apply(KeymapCommand::SetEnabled(Enabled::Off));
        assert_eq!(
            km.decide(KeyInput::KeyDown {
                code: KeyCode::W,
                flags: EventFlags(EventFlags::COMMAND),
                autorepeat: false
            }),
            Decision::Pass
        );
    }
}
