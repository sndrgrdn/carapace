use std::num::NonZeroU64;

use gary_wm_config::{Config, Key};
use gary_wm_core::hotkeys::{
    Bindings, Decision, Enabled, EventFlags, KeyCode, KeyInput, Keymap, KeymapCommand, MAIN,
    TapMode,
};
use serde::{Deserialize, Serialize};
use tear_host::{Choice, Failure};

use super::CoreMachAction;

const CFG_WITH_FOO: &str = "\
[mode.main]
'alt-f' = ['mode foo', 'reload-config']
'alt-g' = 'mode foo'
'alt-m' = 'workspace 1'
[mode.foo]
'alt-x' = 'mode bar'
'alt-y' = 'workspace 2'
[mode.bar]
'alt-z' = 'mode main'
";

const CFG_WITHOUT_FOO: &str = "\
[mode.main]
'alt-m' = 'workspace 1'
";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum KeymapAction {
    Press { key: u8 },
    Load { with_foo: bool },
    SetMode { mode_idx: u8 },
    BatchDispatched,
    SetEnabled { on: bool },
    DropFooBeforeBatch { chained_press: bool },
}

pub(super) struct KeymapHarness {
    pub(super) km: Keymap,
    with_foo: Bindings,
    without_foo: Bindings,
    enabled: bool,
}

impl KeymapHarness {
    pub(super) fn new() -> Self {
        let with_foo =
            Bindings::from_config(&Config::parse(CFG_WITH_FOO).expect("valid CFG_WITH_FOO"));
        let without_foo =
            Bindings::from_config(&Config::parse(CFG_WITHOUT_FOO).expect("valid CFG_WITHOUT_FOO"));
        let mut km = Keymap::default();
        let _ = km.apply(KeymapCommand::Load(with_foo.clone()));
        Self {
            km,
            with_foo,
            without_foo,
            enabled: true,
        }
    }

    pub(super) fn apply(&mut self, action: KeymapAction) -> Result<(), Failure> {
        match action {
            KeymapAction::Press { key } => {
                let alt = EventFlags(EventFlags::ALTERNATE);
                let input = match key % 9 {
                    0 => KeyInput::KeyDown {
                        code: KeyCode::of(Key::F),
                        flags: alt,
                        autorepeat: false,
                    },
                    1 => KeyInput::KeyDown {
                        code: KeyCode::of(Key::G),
                        flags: alt,
                        autorepeat: false,
                    },
                    2 => KeyInput::KeyDown {
                        code: KeyCode::of(Key::M),
                        flags: alt,
                        autorepeat: false,
                    },
                    3 => KeyInput::KeyDown {
                        code: KeyCode::of(Key::X),
                        flags: alt,
                        autorepeat: false,
                    },
                    4 => KeyInput::KeyDown {
                        code: KeyCode::of(Key::Y),
                        flags: alt,
                        autorepeat: false,
                    },
                    5 => KeyInput::KeyDown {
                        code: KeyCode::of(Key::Z),
                        flags: alt,
                        autorepeat: false,
                    },
                    6 => KeyInput::KeyDown {
                        code: KeyCode::W,
                        flags: EventFlags(EventFlags::COMMAND),
                        autorepeat: false,
                    },
                    7 => KeyInput::KeyDown {
                        code: KeyCode::TAB,
                        flags: EventFlags(EventFlags::COMMAND),
                        autorepeat: false,
                    },
                    _ => KeyInput::TapDisabled,
                };
                let _ = self.km.decide(input);
            }
            KeymapAction::Load { with_foo } => {
                let b = if with_foo {
                    self.with_foo.clone()
                } else {
                    self.without_foo.clone()
                };
                let _ = self.km.apply(KeymapCommand::Load(b));
                if self.km.current_mode() != MAIN || *self.km.tap() != TapMode::Settled {
                    return Err(Failure::assert(
                        "keymap-load-resets-to-main",
                        format!(
                            "after Load expected main/Settled, got {}/{:?}",
                            self.km.current_mode(),
                            self.km.tap()
                        ),
                    ));
                }
            }
            KeymapAction::SetMode { mode_idx } => {
                let name = match mode_idx % 4 {
                    0 => "main",
                    1 => "foo",
                    2 => "bar",
                    _ => "missing",
                };
                let _ = self.km.apply(KeymapCommand::SetMode(name.to_owned()));
            }
            KeymapAction::BatchDispatched => {
                let _ = self.km.apply(KeymapCommand::BatchDispatched);
            }
            KeymapAction::SetEnabled { on } => {
                self.enabled = on;
                let _ = self.km.apply(KeymapCommand::SetEnabled(Enabled::from(on)));
            }
            KeymapAction::DropFooBeforeBatch { chained_press } => {
                let alt = EventFlags(EventFlags::ALTERNATE);
                let _ = self.km.apply(KeymapCommand::SetEnabled(Enabled::On));
                self.enabled = true;
                let _ = self.km.apply(KeymapCommand::Load(self.with_foo.clone()));
                let d1 = self.km.decide(KeyInput::KeyDown {
                    code: KeyCode::of(Key::F),
                    flags: alt,
                    autorepeat: false,
                });
                match &d1 {
                    Decision::Swallow(m) if m.mode_after.as_deref() == Some("foo") => {}
                    other => {
                        return Err(Failure::assert(
                            "keymap-predicts-foo",
                            format!("expected Swallow predicting foo, got {other:?}"),
                        ));
                    }
                }
                if *self.km.tap()
                    != (TapMode::Predicted {
                        mode: "foo".to_owned(),
                        outstanding: NonZeroU64::MIN,
                    })
                {
                    return Err(Failure::assert(
                        "keymap-tap-predicted-foo",
                        format!("unexpected tap state: {:?}", self.km.tap()),
                    ));
                }
                if chained_press {
                    let d2 = self.km.decide(KeyInput::KeyDown {
                        code: KeyCode::of(Key::X),
                        flags: alt,
                        autorepeat: false,
                    });
                    match &d2 {
                        Decision::Swallow(m) if m.mode_after.as_deref() == Some("bar") => {}
                        other => {
                            return Err(Failure::assert(
                                "keymap-chained-predicts-bar",
                                format!("expected Swallow predicting bar, got {other:?}"),
                            ));
                        }
                    }
                }
                // `mode foo` runs, then `reload-config` drops `foo` BEFORE `BatchDispatched`!
                let _ = self.km.apply(KeymapCommand::SetMode("foo".to_owned()));
                let _ = self.km.apply(KeymapCommand::Load(self.without_foo.clone()));
                self.km
                    .check_invariants()
                    .map_err(|v| Failure::assert("keymap-drop-foo-invariants", format!("{v:?}")))?;
                let _ = self.km.apply(KeymapCommand::BatchDispatched);
                if chained_press {
                    let _ = self.km.apply(KeymapCommand::BatchDispatched);
                }
                self.km.check_invariants().map_err(|v| {
                    Failure::assert("keymap-post-batch-invariants", format!("{v:?}"))
                })?;
                if self.km.current_mode() != MAIN || *self.km.tap() != TapMode::Settled {
                    return Err(Failure::assert(
                        "keymap-settled-in-main",
                        format!(
                            "expected main/Settled after reload dropping foo, got {}/{:?}",
                            self.km.current_mode(),
                            self.km.tap()
                        ),
                    ));
                }
                // `main` bindings MUST still match after reload drops `foo`!
                let d_main = self.km.decide(KeyInput::KeyDown {
                    code: KeyCode::of(Key::M),
                    flags: alt,
                    autorepeat: false,
                });
                match d_main {
                    Decision::Swallow(m) if m.commands.as_slice() == ["workspace 1"] => {}
                    other => {
                        return Err(Failure::assert(
                            "keymap-main-binding-still-matches",
                            format!("expected main alt-m binding to match, got {other:?}"),
                        ));
                    }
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
    for key in 0..9 {
        c.push(Choice::exact(CoreMachAction::Keymap(KeymapAction::Press {
            key,
        })));
    }
    c.push(Choice::exact(CoreMachAction::Keymap(KeymapAction::Load {
        with_foo: true,
    })));
    c.push(Choice::exact(CoreMachAction::Keymap(KeymapAction::Load {
        with_foo: false,
    })));
    for mode_idx in 0..4 {
        c.push(Choice::exact(CoreMachAction::Keymap(
            KeymapAction::SetMode { mode_idx },
        )));
    }
    c.push(Choice::exact(CoreMachAction::Keymap(
        KeymapAction::BatchDispatched,
    )));
    c.push(Choice::exact(CoreMachAction::Keymap(
        KeymapAction::SetEnabled { on: true },
    )));
    c.push(Choice::exact(CoreMachAction::Keymap(
        KeymapAction::SetEnabled { on: false },
    )));
    c.push(
        Choice::exact(CoreMachAction::Keymap(KeymapAction::DropFooBeforeBatch {
            chained_press: false,
        }))
        .weight(2),
    );
    c.push(
        Choice::exact(CoreMachAction::Keymap(KeymapAction::DropFooBeforeBatch {
            chained_press: true,
        }))
        .weight(2),
    );
}
