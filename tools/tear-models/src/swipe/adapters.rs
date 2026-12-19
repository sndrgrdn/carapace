use std::collections::{BTreeMap, BTreeSet};

use gary_wm_core::swipe::{
    SwipeConfig, SwipeDeviceId as DeviceId, SwipeDir, SwipeEvent, SwipeRecognizer,
    SwipeTouch as NormalizedTouch, SwipeTouchId as TouchId, SwipeTouchPhase as TouchPhase,
};

pub const PALM_RADIUS_THRESHOLD: f64 = 12.0;

#[derive(Clone, Copy, Debug)]
pub struct PhysicalContact {
    pub id: TouchId,
    pub x: f64,
    pub y: f64,
    pub phase: TouchPhase,
    pub os_marks_resting: bool,
    pub radius: f64,
}

impl PhysicalContact {
    pub const fn finger(id: TouchId, x: f64, y: f64) -> Self {
        Self {
            id,
            x,
            y,
            phase: TouchPhase::Active,
            os_marks_resting: false,
            radius: 5.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TapState {
    Enabled,
    Disabled,
}

/// Approach 1: `CGEventTap` (type 29 / `NSEventTypeGesture`) -> `NSEvent`/`NSTouch`.
pub struct CgEventAdapter {
    tap: TapState,
    auto_reenable: bool,
    pub recognizer: SwipeRecognizer,
}

impl CgEventAdapter {
    pub fn new(bug_no_reenable: bool) -> Self {
        Self {
            tap: TapState::Enabled,
            auto_reenable: !bug_no_reenable,
            recognizer: SwipeRecognizer::new(SwipeConfig::default()),
        }
    }

    pub fn check_invariants(&self) -> Result<(), String> {
        self.recognizer
            .check_invariants()
            .map_err(|e| e.to_string())?;
        if self.auto_reenable && self.tap != TapState::Enabled {
            return Err("CgEventAdapter tap remained disabled".to_owned());
        }
        Ok(())
    }

    pub fn on_tap_disabled(&mut self) {
        self.tap = TapState::Disabled;
        self.recognizer.step(SwipeEvent::TapReset);
        if self.auto_reenable {
            self.tap = TapState::Enabled;
        }
    }

    pub fn on_power(&mut self, sleeping: bool) {
        self.recognizer.step(SwipeEvent::PowerReset);
        if !sleeping && self.auto_reenable {
            self.tap = TapState::Enabled;
        }
    }

    pub fn on_device_change(&mut self, attached: bool, device: DeviceId) {
        if !attached {
            self.recognizer.step(SwipeEvent::DeviceRemoved(device));
        }
    }

    pub fn on_raw_physical_frame(
        &mut self,
        now_ms: u64,
        device: DeviceId,
        raw: &[PhysicalContact],
        native_swallowed: bool,
    ) -> Option<SwipeDir> {
        if self.tap != TapState::Enabled || native_swallowed {
            return None;
        }
        let touches: Vec<NormalizedTouch> = raw
            .iter()
            .map(|c| NormalizedTouch {
                id: c.id,
                x: c.x,
                y: c.y,
                phase: c.phase,
                resting: c.os_marks_resting,
            })
            .collect();
        self.recognizer.step(SwipeEvent::Frame {
            now_ms,
            device,
            touches,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MtHandleState {
    Active,
    StaleAfterSleep,
}

/// Approach 2: private `MultitouchSupport.framework` (`MTDeviceCreateList` + `IOHIDManager` hotplug).
pub struct MultitouchAdapter {
    registered: BTreeMap<DeviceId, MtHandleState>,
    reenum_on_wake: bool,
    pub recognizer: SwipeRecognizer,
}

impl MultitouchAdapter {
    pub fn new(initial_devices: &[DeviceId], bug_no_wake_reenum: bool) -> Self {
        let mut registered = BTreeMap::new();
        for &d in initial_devices {
            registered.insert(d, MtHandleState::Active);
        }
        Self {
            registered,
            reenum_on_wake: !bug_no_wake_reenum,
            recognizer: SwipeRecognizer::new(SwipeConfig::default()),
        }
    }

    pub fn check_invariants(&self, live_devices: &BTreeSet<DeviceId>) -> Result<(), String> {
        self.recognizer
            .check_invariants()
            .map_err(|e| e.to_string())?;
        if self.reenum_on_wake {
            for (&d, &st) in &self.registered {
                if !live_devices.contains(&d) {
                    return Err(format!("MultitouchAdapter leaked detached device {d:?}"));
                }
                if st != MtHandleState::Active {
                    return Err(format!("MultitouchAdapter handle {d:?} stuck stale"));
                }
            }
        }
        Ok(())
    }

    pub fn on_sleep(&mut self) {
        for st in self.registered.values_mut() {
            *st = MtHandleState::StaleAfterSleep;
        }
        self.recognizer.step(SwipeEvent::PowerReset);
    }

    pub fn on_wake(&mut self, live_devices: &BTreeSet<DeviceId>) {
        self.recognizer.step(SwipeEvent::PowerReset);
        if self.reenum_on_wake {
            self.registered.clear();
            for &d in live_devices {
                self.registered.insert(d, MtHandleState::Active);
            }
        }
    }

    pub fn on_hid_attach(&mut self, device: DeviceId) {
        self.registered.insert(device, MtHandleState::Active);
    }

    pub fn on_hid_detach(&mut self, device: DeviceId) {
        self.registered.remove(&device);
        self.recognizer.step(SwipeEvent::DeviceRemoved(device));
    }

    pub fn on_raw_physical_frame(
        &mut self,
        now_ms: u64,
        device: DeviceId,
        raw: &[PhysicalContact],
        abi_corrupted: bool,
    ) -> Option<SwipeDir> {
        if self.registered.get(&device) != Some(&MtHandleState::Active) {
            return None;
        }
        let touches: Vec<NormalizedTouch> = raw
            .iter()
            .filter_map(|c| {
                if abi_corrupted
                    || !c.x.is_finite()
                    || !c.y.is_finite()
                    || !(0.0..=1.0).contains(&c.x)
                    || !(0.0..=1.0).contains(&c.y)
                {
                    return None;
                }
                Some(NormalizedTouch {
                    id: c.id,
                    x: c.x,
                    y: c.y,
                    phase: c.phase,
                    resting: c.radius >= PALM_RADIUS_THRESHOLD,
                })
            })
            .collect();
        self.recognizer.step(SwipeEvent::Frame {
            now_ms,
            device,
            touches,
        })
    }
}
