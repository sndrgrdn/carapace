use gary_wm_config::{Config, Key};
use gary_wm_core::hotkeys::{
    Bindings, Decision, Enabled, EventFlags, KeyCode, KeyInput, Keymap, KeymapCommand,
};
use serde::{Deserialize, Serialize};
use tear_host::{Choice, Failure};

use super::CoreMachAction;

const CFG_FULL: &str = "\
[bindings]
'alt-f' = ['rotate', 'reload-config']
'alt-m' = 'workspace 1'
'alt-r' = 'rotate ccw'
";

const CFG_MINIMAL: &str = "\
[bindings]
'alt-m' = 'workspace 1'
";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum KeymapAction {
    Press { key: u8 },
    Load { full: bool },
    SetEnabled { on: bool },
    ReloadReplacesBindings,
}

pub(super) struct KeymapHarness {
    pub(super) km: Keymap,
    full: Bindings,
    minimal: Bindings,
    full_loaded: bool,
    enabled: bool,
}

impl KeymapHarness {
    pub(super) fn new() -> Self {
        let full = Bindings::from_config(&Config::parse(CFG_FULL).expect("valid CFG_FULL"));
        let minimal =
            Bindings::from_config(&Config::parse(CFG_MINIMAL).expect("valid CFG_MINIMAL"));
        let mut km = Keymap::default();
        km.apply(KeymapCommand::Load(full.clone()));
        Self {
            km,
            full,
            minimal,
            full_loaded: true,
            enabled: true,
        }
    }

    pub(super) fn apply(&mut self, action: KeymapAction) -> Result<(), Failure> {
        match action {
            KeymapAction::Press { key } => {
                let alt = EventFlags(EventFlags::ALTERNATE);
                let input = match key % 7 {
                    0 => KeyInput::KeyDown {
                        code: KeyCode::of(Key::F),
                        flags: alt,
                        autorepeat: false,
                    },
                    1 => KeyInput::KeyDown {
                        code: KeyCode::of(Key::M),
                        flags: alt,
                        autorepeat: false,
                    },
                    2 => KeyInput::KeyDown {
                        code: KeyCode::of(Key::R),
                        flags: alt,
                        autorepeat: false,
                    },
                    3 => KeyInput::KeyDown {
                        code: KeyCode::W,
                        flags: EventFlags(EventFlags::COMMAND),
                        autorepeat: false,
                    },
                    4 => KeyInput::KeyDown {
                        code: KeyCode::TAB,
                        flags: EventFlags(EventFlags::COMMAND),
                        autorepeat: false,
                    },
                    5 => KeyInput::FlagsChanged {
                        flags: EventFlags::default(),
                    },
                    _ => KeyInput::TapDisabled,
                };
                let dec = self.km.decide(input);
                if !self.enabled && matches!(dec, Decision::Swallow(_) | Decision::CloseHint(_)) {
                    return Err(Failure::assert(
                        "keymap-disabled-never-swallows",
                        format!("disabled keymap returned {dec:?}"),
                    ));
                }
                if self.enabled && key % 7 == 1 {
                    match &dec {
                        Decision::Swallow(cmds) if cmds.as_slice() == ["workspace 1"] => {}
                        other => {
                            return Err(Failure::assert(
                                "keymap-alt-m-matches",
                                format!("expected Swallow(['workspace 1']), got {other:?}"),
                            ));
                        }
                    }
                }
                if self.enabled && key % 7 == 0 && !self.full_loaded && dec != Decision::Pass {
                    return Err(Failure::assert(
                        "keymap-removed-binding-passes",
                        format!("removed alt-f binding returned {dec:?}"),
                    ));
                }
            }
            KeymapAction::Load { full } => {
                self.full_loaded = full;
                let b = if full {
                    self.full.clone()
                } else {
                    self.minimal.clone()
                };
                self.km.apply(KeymapCommand::Load(b));
            }
            KeymapAction::SetEnabled { on } => {
                self.enabled = on;
                self.km.apply(KeymapCommand::SetEnabled(Enabled::from(on)));
            }
            KeymapAction::ReloadReplacesBindings => {
                let alt = EventFlags(EventFlags::ALTERNATE);
                self.km.apply(KeymapCommand::SetEnabled(Enabled::On));
                self.enabled = true;
                self.km.apply(KeymapCommand::Load(self.full.clone()));
                self.full_loaded = true;
                let d1 = self.km.decide(KeyInput::KeyDown {
                    code: KeyCode::of(Key::R),
                    flags: alt,
                    autorepeat: false,
                });
                if !matches!(d1, Decision::Swallow(ref c) if c.as_slice() == ["rotate ccw"]) {
                    return Err(Failure::assert(
                        "keymap-full-matches-alt-r",
                        format!("expected alt-r match, got {d1:?}"),
                    ));
                }
                self.km.apply(KeymapCommand::Load(self.minimal.clone()));
                self.full_loaded = false;
                let d2 = self.km.decide(KeyInput::KeyDown {
                    code: KeyCode::of(Key::R),
                    flags: alt,
                    autorepeat: false,
                });
                if d2 != Decision::Pass {
                    return Err(Failure::assert(
                        "keymap-minimal-drops-alt-r",
                        format!("expected Pass after reload, got {d2:?}"),
                    ));
                }
            }
        }
        self.km
            .check_invariants()
            .map_err(|v| Failure::assert("keymap-invariants", format!("{v:?}")))?;
        Ok(())
    }
}

pub(super) fn push_keymap_choices(c: &mut Vec<Choice<CoreMachAction>>) {
    for key in 0..7 {
        c.push(Choice::exact(CoreMachAction::Keymap(KeymapAction::Press {
            key,
        })));
    }
    c.push(Choice::exact(CoreMachAction::Keymap(KeymapAction::Load {
        full: true,
    })));
    c.push(Choice::exact(CoreMachAction::Keymap(KeymapAction::Load {
        full: false,
    })));
    c.push(Choice::exact(CoreMachAction::Keymap(
        KeymapAction::SetEnabled { on: true },
    )));
    c.push(Choice::exact(CoreMachAction::Keymap(
        KeymapAction::SetEnabled { on: false },
    )));
    c.push(Choice::exact(CoreMachAction::Keymap(KeymapAction::ReloadReplacesBindings)).weight(2));
}
