use std::collections::BTreeMap;

use gary_wm_core::effect::Level;
use gary_wm_core::event::Event;
use gary_wm_core::swipe::{SwipeDeviceId, SwipeTouch, SwipeTouchId, SwipeTouchPhase};
use gary_wm_macos::MainThread;
use gary_wm_macos::event_tap::{
    EventKind, EventTap, GestureTouchPhase, Recovery, TapAction, TapNotice, TapSpec,
};

use crate::platform::Seam;

/// Explicit lifecycle state for the main-thread `ListenOnly` trackpad gesture tap.
///
/// Transitions:
/// - `Off` + `set_enabled(true)` -> `Running(EventTap)` (stays `Off` on tap creation failure)
/// - `Running(tap)` + `set_enabled(false)` -> `Off` (disables and drops `tap`)
/// - `Off | Running(_)` + `shutdown()` -> `Shut` (disables and drops any active `tap`)
/// - `Shut` + any call -> `Shut`
enum SwipeTapState {
    Off,
    Running(EventTap),
    Shut,
}

pub struct SwipeTap {
    _mtm: MainThread,
    seam: Seam,
    state: SwipeTapState,
}

impl SwipeTap {
    pub fn new(mtm: MainThread, seam: Seam) -> Self {
        Self {
            _mtm: mtm,
            seam,
            state: SwipeTapState::Off,
        }
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        match (&self.state, enabled) {
            (SwipeTapState::Off, true) => self.start(),
            (SwipeTapState::Running(_), false) => self.stop(),
            (SwipeTapState::Off, false)
            | (SwipeTapState::Running(_), true)
            | (SwipeTapState::Shut, _) => {}
        }
    }

    pub fn shutdown(&mut self) {
        if let SwipeTapState::Running(tap) = std::mem::replace(&mut self.state, SwipeTapState::Shut)
        {
            tap.disable();
            drop(tap);
        }
    }

    fn start(&mut self) {
        let cb_seam = self.seam.clone();
        match EventTap::new(
            TapSpec::gestures(),
            Recovery::ReEnable,
            move |notice, ev| {
                match notice {
                    TapNotice::Disabled(_) => cb_seam.deliver(Event::SwipeTapDisabled),
                    TapNotice::Input(i) if i.kind == EventKind::Gesture => {
                        let raw = ev.gesture_touches();
                        if !raw.is_empty() {
                            let mut by_device: BTreeMap<u64, Vec<SwipeTouch>> = BTreeMap::new();
                            for t in raw {
                                let phase = match t.phase {
                                    GestureTouchPhase::Active => SwipeTouchPhase::Active,
                                    GestureTouchPhase::Ended => SwipeTouchPhase::Ended,
                                    GestureTouchPhase::Cancelled => SwipeTouchPhase::Cancelled,
                                };
                                by_device.entry(t.device_id).or_default().push(SwipeTouch {
                                    id: SwipeTouchId(t.touch_id),
                                    x: t.x,
                                    y: t.y,
                                    phase,
                                    resting: t.resting,
                                });
                            }
                            for (dev, touches) in by_device {
                                cb_seam.deliver(Event::SwipeFrame {
                                    device: SwipeDeviceId(dev),
                                    touches,
                                });
                            }
                        }
                    }
                    TapNotice::Input(_) | TapNotice::Unknown(_) => {}
                }
                TapAction::Pass
            },
        ) {
            Ok(tap) => {
                tap.enable();
                self.state = SwipeTapState::Running(tap);
            }
            Err(err) => {
                self.seam.log(
                    Level::Warning,
                    format!("swipe: could not create the trackpad gesture event tap: {err}"),
                );
            }
        }
    }

    fn stop(&mut self) {
        if let SwipeTapState::Running(tap) = std::mem::replace(&mut self.state, SwipeTapState::Off)
        {
            tap.disable();
            drop(tap);
        }
    }
}

impl Drop for SwipeTap {
    fn drop(&mut self) {
        self.shutdown();
    }
}
