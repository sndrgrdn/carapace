//! Head-to-head Tear models comparing macOS 3-finger workspace swipe capture architectures:
//!
//! 1. `swipe-cgevent-gesture`: `CGEventTap` (type 29 / `NSEventTypeGesture`) -> `NSEvent`/`NSTouch`
//!    adapter feeding an explicit per-device `SwipeRecognizer` state machine.
//! 2. `swipe-multitouch-device`: private `MultitouchSupport.framework` (`MTDeviceCreateList` +
//!    `IOHIDManager` hotplug + wake re-enumeration) adapter feeding the same `SwipeRecognizer`.

mod adapters;
mod scenarios;
pub mod transition;

pub use transition::SwipeTransitionTest;

use std::collections::BTreeSet;

use adapters::{CgEventAdapter, MultitouchAdapter, PhysicalContact};
use gary_wm_core::swipe::{
    SwipeDeviceId as DeviceId, SwipeDir, SwipeRecognizer, SwipeTouchId as TouchId,
    SwipeTouchPhase as TouchPhase,
};
use serde::{Deserialize, Serialize};
use tear_host::{Choice, Failure, Host, HostCtx, Hosts, Test, TestInfo, World};

const SWIPE_CGEVENT_BUG: &str = "cgevent-no-tap-reenable";
const SWIPE_MT_BUG: &str = "mt-no-wake-reenum";
const BUILTIN_DEV: DeviceId = DeviceId(1);
const EXTERNAL_DEV: DeviceId = DeviceId(2);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SwipeAction {
    CleanThreeFingerSwipe {
        right: bool,
        external_device: bool,
        lag_frames: u8,
    },
    TwoFingerScrollWithRestingThumb {
        os_misses_resting: bool,
        external_device: bool,
    },
    ThreeFingerVerticalSwipe,
    TwoFingerHorizontalSwipe,
    FourFingerHorizontalSwipe {
        lag_frames: u8,
    },
    BottomEdgeThreeFingerSwipe {
        right: bool,
    },
    MidSwipeCancelled,
    SingleFingerBrush {
        external_device: bool,
    },
    JitteryPartialSwipe,
    FastDoubleFlick {
        right: bool,
    },
    DualTrackpadCrosstalk {
        right: bool,
    },
    MidSwipeDisconnect,
    MidSwipeNativeSwallow,
    AttachExternalTrackpad,
    DetachExternalTrackpad,
    TapTimeoutDisable,
    SleepAndWake {
        bt_reattaches_late: bool,
    },
    SetContextBlocked {
        blocked: bool,
    },
    MidSwipeContextBlock,
    MidSwipeSleepWake,
    TouchIdRecycleAfterDroppedEnd,
    ThreeFingerSwipeWithRestingPalm {
        os_misses_resting: bool,
    },
    InjectAbiDriftFrame,
    AdvanceIdle300ms,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct SwipeSnap {
    pub switches: u64,
    pub false_positives: u64,
    pub missed_clean: u64,
    pub double_triggers: u64,
    pub external_attached: bool,
    pub blocked: bool,
}

enum Adapter {
    CgEvent(CgEventAdapter),
    Multitouch(MultitouchAdapter),
}

pub struct SwipeApp {
    adapter: Adapter,
    now_ms: u64,
    next_touch: u64,
    live_devices: BTreeSet<DeviceId>,
    blocked: bool,
    switches: u64,
    false_positives: u64,
    missed_clean: u64,
    double_triggers: u64,
    last_error: Option<String>,
}

impl SwipeApp {
    fn open(adapter: Adapter) -> Self {
        let mut live_devices = BTreeSet::new();
        live_devices.insert(BUILTIN_DEV);
        Self {
            adapter,
            now_ms: 1000,
            next_touch: 1,
            live_devices,
            blocked: false,
            switches: 0,
            false_positives: 0,
            missed_clean: 0,
            double_triggers: 0,
            last_error: None,
        }
    }

    fn snap(&self) -> SwipeSnap {
        SwipeSnap {
            switches: self.switches,
            false_positives: self.false_positives,
            missed_clean: self.missed_clean,
            double_triggers: self.double_triggers,
            external_attached: self.live_devices.contains(&EXTERNAL_DEV),
            blocked: self.blocked,
        }
    }

    fn alloc_ids(&mut self, n: usize) -> Vec<TouchId> {
        (0..n)
            .map(|_| {
                let id = TouchId(self.next_touch);
                self.next_touch += 1;
                id
            })
            .collect()
    }

    fn recognizer_mut(&mut self) -> &mut SwipeRecognizer {
        match &mut self.adapter {
            Adapter::CgEvent(a) => &mut a.recognizer,
            Adapter::Multitouch(a) => &mut a.recognizer,
        }
    }

    fn deliver_frame(
        &mut self,
        device: DeviceId,
        contacts: &[PhysicalContact],
        native_swallowed: bool,
        abi_corrupted: bool,
    ) -> Option<SwipeDir> {
        let dir = match &mut self.adapter {
            Adapter::CgEvent(a) => {
                a.on_raw_physical_frame(self.now_ms, device, contacts, native_swallowed)
            }
            Adapter::Multitouch(a) => {
                a.on_raw_physical_frame(self.now_ms, device, contacts, abi_corrupted)
            }
        };
        if dir.is_some() {
            self.switches += 1;
        }
        dir
    }

    fn lift_all(&mut self, device: DeviceId, ids: &[TouchId]) {
        self.now_ms += 16;
        let ended: Vec<_> = ids
            .iter()
            .map(|&id| PhysicalContact {
                phase: TouchPhase::Ended,
                ..PhysicalContact::finger(id, 0.5, 0.5)
            })
            .collect();
        let _ = self.deliver_frame(device, &ended, false, false);
    }

    fn pick_device(&self, prefer_external: bool) -> DeviceId {
        if prefer_external && self.live_devices.contains(&EXTERNAL_DEV) {
            EXTERNAL_DEV
        } else {
            BUILTIN_DEV
        }
    }

    fn check(&self) -> Result<(), Failure> {
        if let Some(err) = &self.last_error {
            return Err(Failure::assert("swipe-contract", err.clone()));
        }
        if self.false_positives != 0 {
            return Err(Failure::assert(
                "zero-false-positives",
                format!("false_positives={}", self.false_positives),
            ));
        }
        if self.double_triggers != 0 {
            return Err(Failure::assert(
                "no-double-triggers",
                format!("double_triggers={}", self.double_triggers),
            ));
        }
        if self.missed_clean != 0 {
            return Err(Failure::assert(
                "clean-swipe-liveness",
                format!("missed_clean={}", self.missed_clean),
            ));
        }
        let inv = match &self.adapter {
            Adapter::CgEvent(a) => a.check_invariants(),
            Adapter::Multitouch(a) => a.check_invariants(&self.live_devices),
        };
        if let Err(e) = inv {
            return Err(Failure::assert("adapter-invariants", e));
        }
        Ok(())
    }
}

fn swipe_choices() -> Vec<Choice<SwipeAction>> {
    vec![
        Choice::exact(SwipeAction::CleanThreeFingerSwipe {
            right: true,
            external_device: false,
            lag_frames: 0,
        })
        .weight(3),
        Choice::exact(SwipeAction::CleanThreeFingerSwipe {
            right: false,
            external_device: false,
            lag_frames: 3,
        })
        .weight(3),
        Choice::exact(SwipeAction::CleanThreeFingerSwipe {
            right: true,
            external_device: true,
            lag_frames: 2,
        })
        .weight(3),
        Choice::exact(SwipeAction::CleanThreeFingerSwipe {
            right: false,
            external_device: true,
            lag_frames: 4,
        })
        .weight(2),
        Choice::exact(SwipeAction::TwoFingerScrollWithRestingThumb {
            os_misses_resting: false,
            external_device: false,
        })
        .weight(2),
        Choice::exact(SwipeAction::TwoFingerScrollWithRestingThumb {
            os_misses_resting: true,
            external_device: true,
        })
        .weight(2),
        Choice::exact(SwipeAction::ThreeFingerVerticalSwipe).weight(2),
        Choice::exact(SwipeAction::TwoFingerHorizontalSwipe),
        Choice::exact(SwipeAction::FourFingerHorizontalSwipe { lag_frames: 2 }).weight(2),
        Choice::exact(SwipeAction::FourFingerHorizontalSwipe { lag_frames: 4 }).weight(2),
        Choice::exact(SwipeAction::BottomEdgeThreeFingerSwipe { right: true }).weight(2),
        Choice::exact(SwipeAction::BottomEdgeThreeFingerSwipe { right: false }),
        Choice::exact(SwipeAction::MidSwipeCancelled),
        Choice::exact(SwipeAction::SingleFingerBrush {
            external_device: false,
        })
        .weight(2),
        Choice::exact(SwipeAction::SingleFingerBrush {
            external_device: true,
        }),
        Choice::exact(SwipeAction::JitteryPartialSwipe),
        Choice::exact(SwipeAction::FastDoubleFlick { right: true }).weight(2),
        Choice::exact(SwipeAction::FastDoubleFlick { right: false }),
        Choice::exact(SwipeAction::DualTrackpadCrosstalk { right: true }).weight(2),
        Choice::exact(SwipeAction::MidSwipeDisconnect).weight(2),
        Choice::exact(SwipeAction::MidSwipeNativeSwallow).weight(2),
        Choice::exact(SwipeAction::AttachExternalTrackpad).weight(2),
        Choice::exact(SwipeAction::DetachExternalTrackpad),
        Choice::exact(SwipeAction::TapTimeoutDisable).weight(2),
        Choice::exact(SwipeAction::SleepAndWake {
            bt_reattaches_late: false,
        })
        .weight(2),
        Choice::exact(SwipeAction::SleepAndWake {
            bt_reattaches_late: true,
        })
        .weight(2),
        Choice::exact(SwipeAction::SetContextBlocked { blocked: true }),
        Choice::exact(SwipeAction::SetContextBlocked { blocked: false }).weight(2),
        Choice::exact(SwipeAction::MidSwipeContextBlock).weight(2),
        Choice::exact(SwipeAction::MidSwipeSleepWake).weight(2),
        Choice::exact(SwipeAction::TouchIdRecycleAfterDroppedEnd).weight(2),
        Choice::exact(SwipeAction::ThreeFingerSwipeWithRestingPalm {
            os_misses_resting: false,
        })
        .weight(2),
        Choice::exact(SwipeAction::ThreeFingerSwipeWithRestingPalm {
            os_misses_resting: true,
        })
        .weight(2),
        Choice::exact(SwipeAction::InjectAbiDriftFrame),
        Choice::exact(SwipeAction::AdvanceIdle300ms),
    ]
}

pub struct SwipeCgEventHost;
impl Host for SwipeCgEventHost {
    type App = SwipeApp;
    type Action = SwipeAction;
    type Reply = SwipeSnap;
    type Snap = SwipeSnap;

    fn open(&self, ctx: &HostCtx) -> Result<SwipeApp, Failure> {
        let bug = ctx.bug.as_deref() == Some(SWIPE_CGEVENT_BUG);
        Ok(SwipeApp::open(Adapter::CgEvent(CgEventAdapter::new(bug))))
    }

    fn act(
        &self,
        app: &mut SwipeApp,
        action: SwipeAction,
        _ctx: &HostCtx,
    ) -> Result<SwipeSnap, Failure> {
        app.apply(action)
    }

    fn observe(&self, app: &SwipeApp, _ctx: &HostCtx) -> Option<SwipeSnap> {
        Some(app.snap())
    }
}

pub struct SwipeCgEventTest;
impl Test for SwipeCgEventTest {
    type State = ();
    type Action = SwipeAction;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "swipe-cgevent-gesture".to_owned(),
            description: Some(
                "3-finger swipe model: CGEvent type 29 + NSEvent/NSTouch adapter + SwipeRecognizer"
                    .to_owned(),
            ),
            max_steps: Some(30),
            bug: Some(SWIPE_CGEVENT_BUG.to_owned()),
            services: None,
            hosts: vec!["swipe".to_owned()],
            concurrency: None,
            allow_pending: None,
            processes: None,
            cover: None,
        }
    }

    fn hosts(&self) -> Hosts {
        Hosts::new().host("swipe", SwipeCgEventHost)
    }

    fn state(&self) {}

    fn choices(&self, _w: &World<'_, ()>) -> Vec<Choice<SwipeAction>> {
        swipe_choices()
    }

    fn act(&self, w: &mut World<'_, ()>, action: SwipeAction) -> Result<(), Failure> {
        w.send("swipe", action);
        Ok(())
    }

    fn check(&self, w: &World<'_, ()>) -> Result<(), Failure> {
        w.app::<SwipeApp>("swipe").check()
    }
}

pub struct SwipeMultitouchHost;
impl Host for SwipeMultitouchHost {
    type App = SwipeApp;
    type Action = SwipeAction;
    type Reply = SwipeSnap;
    type Snap = SwipeSnap;

    fn open(&self, ctx: &HostCtx) -> Result<SwipeApp, Failure> {
        let bug = ctx.bug.as_deref() == Some(SWIPE_MT_BUG);
        Ok(SwipeApp::open(Adapter::Multitouch(MultitouchAdapter::new(
            &[BUILTIN_DEV],
            bug,
        ))))
    }

    fn act(
        &self,
        app: &mut SwipeApp,
        action: SwipeAction,
        _ctx: &HostCtx,
    ) -> Result<SwipeSnap, Failure> {
        app.apply(action)
    }

    fn observe(&self, app: &SwipeApp, _ctx: &HostCtx) -> Option<SwipeSnap> {
        Some(app.snap())
    }
}

pub struct SwipeMultitouchTest;
impl Test for SwipeMultitouchTest {
    type State = ();
    type Action = SwipeAction;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "swipe-multitouch-device".to_owned(),
            description: Some(
                "3-finger swipe model: MultitouchSupport.framework + IOHID hotplug + SwipeRecognizer"
                    .to_owned(),
            ),
            max_steps: Some(30),
            bug: Some(SWIPE_MT_BUG.to_owned()),
            services: None,
            hosts: vec!["swipe".to_owned()],
            concurrency: None,
            allow_pending: None,
            processes: None,
            cover: None,
        }
    }

    fn hosts(&self) -> Hosts {
        Hosts::new().host("swipe", SwipeMultitouchHost)
    }

    fn state(&self) {}

    fn choices(&self, _w: &World<'_, ()>) -> Vec<Choice<SwipeAction>> {
        swipe_choices()
    }

    fn act(&self, w: &mut World<'_, ()>, action: SwipeAction) -> Result<(), Failure> {
        w.send("swipe", action);
        Ok(())
    }

    fn check(&self, w: &World<'_, ()>) -> Result<(), Failure> {
        w.app::<SwipeApp>("swipe").check()
    }
}
