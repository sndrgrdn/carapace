use super::adapters::PhysicalContact;
use super::{Adapter, BUILTIN_DEV, EXTERNAL_DEV, SwipeAction, SwipeApp, SwipeSnap};
use gary_wm_core::swipe::{
    INACTIVITY_TIMEOUT_MS, SwipeDir, SwipeEvent, SwipeTouchId as TouchId,
    SwipeTouchPhase as TouchPhase,
};
use tear_host::Failure;

impl SwipeApp {
    pub(super) fn apply(&mut self, action: SwipeAction) -> Result<SwipeSnap, Failure> {
        match action {
            SwipeAction::CleanThreeFingerSwipe {
                right,
                external_device,
                lag_frames,
            } => self.run_clean_swipe(right, external_device, lag_frames),
            SwipeAction::TwoFingerScrollWithRestingThumb {
                os_misses_resting,
                external_device,
            } => {
                let dev = self.pick_device(external_device);
                let ids = self.alloc_ids(3);
                for step in 0..12 {
                    self.now_ms += 16;
                    let mx = (step as f64) * 0.016;
                    let contacts = [
                        PhysicalContact::finger(ids[0], 0.30 + mx, 0.55),
                        PhysicalContact::finger(ids[1], 0.38 + mx, 0.56),
                        PhysicalContact {
                            os_marks_resting: !os_misses_resting,
                            radius: 15.0,
                            ..PhysicalContact::finger(ids[2], 0.20 + (step as f64) * 0.0005, 0.08)
                        },
                    ];
                    if self.deliver_frame(dev, &contacts, false, false).is_some() {
                        self.false_positives += 1;
                        self.last_error =
                            Some("false positive on 2-finger scroll + resting thumb".to_owned());
                    }
                }
                self.lift_all(dev, &ids);
            }
            SwipeAction::ThreeFingerVerticalSwipe => {
                let ids = self.alloc_ids(3);
                for step in 0..12 {
                    self.now_ms += 16;
                    let (dx, dy) = ((step as f64) * 0.012, (step as f64) * 0.025);
                    let contacts: Vec<_> = ids
                        .iter()
                        .enumerate()
                        .map(|(i, &id)| {
                            PhysicalContact::finger(id, 0.40 + dx + (i as f64) * 0.05, 0.30 + dy)
                        })
                        .collect();
                    if self
                        .deliver_frame(BUILTIN_DEV, &contacts, false, false)
                        .is_some()
                    {
                        self.false_positives += 1;
                        self.last_error =
                            Some("false positive on 3-finger vertical swipe".to_owned());
                    }
                }
                self.lift_all(BUILTIN_DEV, &ids);
            }
            SwipeAction::TwoFingerHorizontalSwipe => {
                let ids = self.alloc_ids(2);
                for step in 0..12 {
                    self.now_ms += 16;
                    let dx = (step as f64) * 0.02;
                    let contacts = [
                        PhysicalContact::finger(ids[0], 0.30 + dx, 0.50),
                        PhysicalContact::finger(ids[1], 0.36 + dx, 0.52),
                    ];
                    if self
                        .deliver_frame(BUILTIN_DEV, &contacts, false, false)
                        .is_some()
                    {
                        self.false_positives += 1;
                        self.last_error =
                            Some("false positive on 2-finger horizontal swipe".to_owned());
                    }
                }
                self.lift_all(BUILTIN_DEV, &ids);
            }
            SwipeAction::FourFingerHorizontalSwipe { lag_frames } => {
                let ids = self.alloc_ids(4);
                let lag = usize::from(lag_frames.min(4));
                for step in 0..12 {
                    self.now_ms += 16;
                    let contacts: Vec<_> = ids
                        .iter()
                        .enumerate()
                        .filter(|&(fi, _)| !(fi == 3 && step < lag))
                        .map(|(fi, &id)| {
                            PhysicalContact::finger(
                                id,
                                0.25 + (fi as f64) * 0.05 + (step as f64) * 0.015,
                                0.50,
                            )
                        })
                        .collect();
                    if self
                        .deliver_frame(BUILTIN_DEV, &contacts, false, false)
                        .is_some()
                    {
                        self.false_positives += 1;
                        self.last_error =
                            Some("false positive on 4-finger horizontal swipe".to_owned());
                    }
                }
                self.lift_all(BUILTIN_DEV, &ids);
            }
            SwipeAction::BottomEdgeThreeFingerSwipe { right } => {
                let ids = self.alloc_ids(3);
                let sign = if right { 1.0 } else { -1.0 };
                let expected = if right {
                    SwipeDir::Prev
                } else {
                    SwipeDir::Next
                };
                let mut fired = Vec::new();
                for step in 0..14 {
                    self.now_ms += 16;
                    let dx = (step as f64) * 0.015 * sign;
                    let contacts: Vec<_> = ids
                        .iter()
                        .enumerate()
                        .map(|(i, &id)| {
                            PhysicalContact::finger(
                                id,
                                (0.45 + dx + (i as f64) * 0.04).clamp(0.05, 0.95),
                                0.12,
                            )
                        })
                        .collect();
                    if let Some(d) = self.deliver_frame(BUILTIN_DEV, &contacts, false, false) {
                        fired.push(d);
                    }
                }
                self.lift_all(BUILTIN_DEV, &ids);
                if self.blocked {
                    if !fired.is_empty() {
                        self.false_positives += fired.len() as u64;
                    }
                } else if fired != [expected] {
                    self.missed_clean += 1;
                    self.last_error = Some(format!(
                        "bottom-edge 3-finger swipe expected [{expected:?}], got {fired:?}"
                    ));
                }
            }
            SwipeAction::SingleFingerBrush { external_device } => {
                let dev = self.pick_device(external_device);
                let id = self.alloc_ids(1)[0];
                self.now_ms += 16;
                if self
                    .deliver_frame(
                        dev,
                        &[PhysicalContact::finger(id, 0.72, 0.45)],
                        false,
                        false,
                    )
                    .is_some()
                {
                    self.false_positives += 1;
                    self.last_error = Some("false positive on single-finger brush".to_owned());
                }
            }
            SwipeAction::MidSwipeCancelled => {
                let ids = self.alloc_ids(3);
                for step in 0..3 {
                    self.now_ms += 16;
                    let c: Vec<_> = ids
                        .iter()
                        .map(|&id| PhysicalContact::finger(id, 0.40 + (step as f64) * 0.01, 0.50))
                        .collect();
                    let _ = self.deliver_frame(BUILTIN_DEV, &c, false, false);
                }
                self.now_ms += 16;
                let cancelled: Vec<_> = ids
                    .iter()
                    .map(|&id| PhysicalContact {
                        phase: TouchPhase::Cancelled,
                        ..PhysicalContact::finger(id, 0.43, 0.50)
                    })
                    .collect();
                let _ = self.deliver_frame(BUILTIN_DEV, &cancelled, false, false);
                if !self.recognizer_mut().is_idle() {
                    self.last_error = Some("recognizer not Idle after Cancelled phase".to_owned());
                }
            }
            SwipeAction::JitteryPartialSwipe => {
                let ids = self.alloc_ids(3);
                for step in 0..8 {
                    self.now_ms += 16;
                    let dx = if step < 4 { step } else { 7 - step } as f64 * 0.012;
                    let contacts: Vec<_> = ids
                        .iter()
                        .enumerate()
                        .map(|(i, &id)| {
                            PhysicalContact::finger(id, 0.45 + dx + (i as f64) * 0.04, 0.50)
                        })
                        .collect();
                    if self
                        .deliver_frame(BUILTIN_DEV, &contacts, false, false)
                        .is_some()
                    {
                        self.false_positives += 1;
                        self.last_error =
                            Some("false positive on jittery partial swipe".to_owned());
                    }
                }
                self.lift_all(BUILTIN_DEV, &ids);
            }
            SwipeAction::FastDoubleFlick { right } => {
                let ids = self.alloc_ids(3);
                let sign = if right { 1.0 } else { -1.0 };
                let mut fired = 0u64;
                for step in 0..18 {
                    self.now_ms += 12;
                    let dx = (step as f64) * 0.025 * sign;
                    let contacts: Vec<_> = ids
                        .iter()
                        .enumerate()
                        .map(|(i, &id)| {
                            PhysicalContact::finger(
                                id,
                                (0.50 + dx).clamp(0.02, 0.98),
                                0.50 + (i as f64) * 0.02,
                            )
                        })
                        .collect();
                    if self
                        .deliver_frame(BUILTIN_DEV, &contacts, false, false)
                        .is_some()
                    {
                        fired += 1;
                    }
                }
                self.lift_all(BUILTIN_DEV, &ids);
                if self.blocked && fired > 0 {
                    self.false_positives += fired;
                } else if !self.blocked && fired > 1 {
                    self.double_triggers += 1;
                    self.last_error = Some(format!("fast double flick fired {fired} times"));
                }
            }
            SwipeAction::DualTrackpadCrosstalk { right } => self.run_dual_crosstalk(right),
            SwipeAction::MidSwipeDisconnect => self.run_mid_swipe_disconnect(),
            SwipeAction::MidSwipeNativeSwallow => {
                let ids = self.alloc_ids(3);
                for step in 0..3 {
                    self.now_ms += 16;
                    let c: Vec<_> = ids
                        .iter()
                        .map(|&id| PhysicalContact::finger(id, 0.40 + (step as f64) * 0.01, 0.50))
                        .collect();
                    let _ = self.deliver_frame(BUILTIN_DEV, &c, false, false);
                }
                self.now_ms += INACTIVITY_TIMEOUT_MS + 10;
                let now = self.now_ms;
                self.recognizer_mut().step(SwipeEvent::Tick { now_ms: now });
            }
            SwipeAction::AttachExternalTrackpad => {
                if self.live_devices.insert(EXTERNAL_DEV) {
                    match &mut self.adapter {
                        Adapter::CgEvent(a) => a.on_device_change(true, EXTERNAL_DEV),
                        Adapter::Multitouch(a) => a.on_hid_attach(EXTERNAL_DEV),
                    }
                }
            }
            SwipeAction::DetachExternalTrackpad => {
                if self.live_devices.remove(&EXTERNAL_DEV) {
                    match &mut self.adapter {
                        Adapter::CgEvent(a) => a.on_device_change(false, EXTERNAL_DEV),
                        Adapter::Multitouch(a) => a.on_hid_detach(EXTERNAL_DEV),
                    }
                }
            }
            SwipeAction::TapTimeoutDisable => {
                if let Adapter::CgEvent(a) = &mut self.adapter {
                    a.on_tap_disabled();
                }
            }
            SwipeAction::SleepAndWake { bt_reattaches_late } => {
                self.run_sleep_wake(bt_reattaches_late);
            }
            SwipeAction::SetContextBlocked { blocked } => {
                self.blocked = blocked;
                self.recognizer_mut()
                    .step(SwipeEvent::ContextBlocked(blocked));
            }
            SwipeAction::MidSwipeContextBlock => self.run_mid_swipe_block(),
            SwipeAction::MidSwipeSleepWake => self.run_mid_swipe_sleep_wake(),
            SwipeAction::TouchIdRecycleAfterDroppedEnd => self.run_slot_recycle(),
            SwipeAction::ThreeFingerSwipeWithRestingPalm { os_misses_resting } => {
                self.run_swipe_with_palm(os_misses_resting);
            }
            SwipeAction::InjectAbiDriftFrame => {
                self.now_ms += 16;
                let bad = [
                    PhysicalContact::finger(TouchId(991), f64::NAN, 1.5),
                    PhysicalContact::finger(TouchId(992), -0.2, 0.5),
                    PhysicalContact::finger(TouchId(993), 0.9, 0.5),
                ];
                if self.deliver_frame(BUILTIN_DEV, &bad, false, true).is_some() {
                    self.false_positives += 1;
                    self.last_error = Some("false positive on corrupted ABI frame".to_owned());
                }
            }
            SwipeAction::AdvanceIdle300ms => {
                self.now_ms += 300;
                let now = self.now_ms;
                self.recognizer_mut().step(SwipeEvent::Tick { now_ms: now });
            }
        }
        Ok(self.snap())
    }

    fn run_clean_swipe(&mut self, right: bool, external_device: bool, lag_frames: u8) {
        let dev = self.pick_device(external_device);
        let ids = self.alloc_ids(3);
        let sign = if right { 1.0 } else { -1.0 };
        let expected = if right {
            SwipeDir::Prev
        } else {
            SwipeDir::Next
        };
        let mut fired = Vec::new();
        let lag = usize::from(lag_frames.min(4));
        for step in 0..14usize {
            self.now_ms += 16;
            let contacts: Vec<_> = ids
                .iter()
                .enumerate()
                .filter_map(|(fi, &id)| {
                    let land_step = (fi * lag) / 2;
                    let moved = step.checked_sub(land_step)? as f64 * 0.015 * sign;
                    Some(PhysicalContact::finger(
                        id,
                        (0.50_f64 + moved).clamp(0.05, 0.95),
                        0.50 + (fi as f64) * 0.02,
                    ))
                })
                .collect();
            if let Some(d) = self.deliver_frame(dev, &contacts, false, false) {
                fired.push(d);
            }
        }
        self.lift_all(dev, &ids);
        if self.blocked {
            if !fired.is_empty() {
                self.false_positives += fired.len() as u64;
                self.last_error = Some("fired clean swipe while context blocked".to_owned());
            }
        } else if fired.is_empty() {
            self.missed_clean += 1;
            self.last_error = Some(format!("missed clean 3-finger swipe on {dev:?}"));
        } else if fired.len() > 1 {
            self.double_triggers += 1;
            self.last_error = Some(format!("double-triggered clean swipe: {fired:?}"));
        } else if fired[0] != expected {
            self.last_error = Some(format!(
                "wrong direction: got {:?}, expected {expected:?}",
                fired[0]
            ));
        }
    }

    fn run_dual_crosstalk(&mut self, right: bool) {
        if !self.live_devices.contains(&EXTERNAL_DEV) {
            return;
        }
        let ids = [TouchId(1), TouchId(2), TouchId(3)];
        let sign = if right { 1.0 } else { -1.0 };
        let mut fired = 0u64;
        for step in 0..12 {
            self.now_ms += 16;
            let dx = (step as f64) * 0.016 * sign;
            let ext: Vec<_> = ids
                .iter()
                .enumerate()
                .map(|(i, &id)| {
                    PhysicalContact::finger(
                        id,
                        (0.50 + dx).clamp(0.05, 0.95),
                        0.50 + (i as f64) * 0.02,
                    )
                })
                .collect();
            if self
                .deliver_frame(EXTERNAL_DEV, &ext, false, false)
                .is_some()
            {
                fired += 1;
            }
            let palm = [PhysicalContact {
                os_marks_resting: true,
                radius: 16.0,
                ..PhysicalContact::finger(TouchId(1), 0.10, 0.10)
            }];
            if self
                .deliver_frame(BUILTIN_DEV, &palm, false, false)
                .is_some()
            {
                fired += 1;
            }
        }
        self.lift_all(EXTERNAL_DEV, &ids);
        self.lift_all(BUILTIN_DEV, &[TouchId(1)]);
        if !self.blocked && fired != 1 {
            self.last_error = Some(format!(
                "dual-trackpad crosstalk expected 1 switch, got {fired}"
            ));
        }
    }

    fn run_mid_swipe_disconnect(&mut self) {
        if !self.live_devices.contains(&EXTERNAL_DEV) {
            return;
        }
        let ids = self.alloc_ids(3);
        for step in 0..3 {
            self.now_ms += 16;
            let c: Vec<_> = ids
                .iter()
                .map(|&id| PhysicalContact::finger(id, 0.40 + (step as f64) * 0.01, 0.50))
                .collect();
            let _ = self.deliver_frame(EXTERNAL_DEV, &c, false, false);
        }
        self.live_devices.remove(&EXTERNAL_DEV);
        match &mut self.adapter {
            Adapter::CgEvent(a) => a.on_device_change(false, EXTERNAL_DEV),
            Adapter::Multitouch(a) => a.on_hid_detach(EXTERNAL_DEV),
        }
    }

    fn run_sleep_wake(&mut self, bt_reattaches_late: bool) {
        let had_ext = self.live_devices.contains(&EXTERNAL_DEV);
        match &mut self.adapter {
            Adapter::CgEvent(a) => a.on_power(true),
            Adapter::Multitouch(a) => a.on_sleep(),
        }
        if had_ext && bt_reattaches_late {
            self.live_devices.remove(&EXTERNAL_DEV);
        }
        self.now_ms += 5000;
        let live = self.live_devices.clone();
        match &mut self.adapter {
            Adapter::CgEvent(a) => a.on_power(false),
            Adapter::Multitouch(a) => a.on_wake(&live),
        }
        if had_ext && bt_reattaches_late {
            self.now_ms += 900;
            self.live_devices.insert(EXTERNAL_DEV);
            match &mut self.adapter {
                Adapter::CgEvent(a) => a.on_device_change(true, EXTERNAL_DEV),
                Adapter::Multitouch(a) => a.on_hid_attach(EXTERNAL_DEV),
            }
        }
    }

    fn run_mid_swipe_block(&mut self) {
        let ids = self.alloc_ids(3);
        for step in 0..10 {
            self.now_ms += 16;
            if step == 3 {
                self.blocked = true;
                self.recognizer_mut().step(SwipeEvent::ContextBlocked(true));
            }
            let c: Vec<_> = ids
                .iter()
                .enumerate()
                .map(|(i, &id)| {
                    PhysicalContact::finger(
                        id,
                        0.30 + (step as f64) * 0.018 + (i as f64) * 0.04,
                        0.50,
                    )
                })
                .collect();
            if self.deliver_frame(BUILTIN_DEV, &c, false, false).is_some() && step >= 3 {
                self.false_positives += 1;
                self.last_error = Some("fired swipe after mid-swipe context block".to_owned());
            }
        }
        self.lift_all(BUILTIN_DEV, &ids);
        self.blocked = false;
        self.recognizer_mut()
            .step(SwipeEvent::ContextBlocked(false));
    }

    fn run_mid_swipe_sleep_wake(&mut self) {
        let ids = self.alloc_ids(3);
        for step in 0..3 {
            self.now_ms += 16;
            let c: Vec<_> = ids
                .iter()
                .enumerate()
                .map(|(i, &id)| {
                    PhysicalContact::finger(
                        id,
                        0.40 + (step as f64) * 0.01 + (i as f64) * 0.04,
                        0.50,
                    )
                })
                .collect();
            let _ = self.deliver_frame(BUILTIN_DEV, &c, false, false);
        }
        match &mut self.adapter {
            Adapter::CgEvent(a) => a.on_power(true),
            Adapter::Multitouch(a) => a.on_sleep(),
        }
        self.now_ms += 3000;
        let live = self.live_devices.clone();
        match &mut self.adapter {
            Adapter::CgEvent(a) => a.on_power(false),
            Adapter::Multitouch(a) => a.on_wake(&live),
        }
        if !self.recognizer_mut().is_idle() {
            self.last_error =
                Some("recognizer stuck non-Idle after mid-swipe sleep/wake".to_owned());
        }
    }

    fn run_slot_recycle(&mut self) {
        let reused = [TouchId(1), TouchId(2), TouchId(3)];
        self.now_ms += 16;
        let first: Vec<_> = reused
            .iter()
            .enumerate()
            .map(|(i, &id)| PhysicalContact::finger(id, 0.15 + (i as f64) * 0.04, 0.50))
            .collect();
        let _ = self.deliver_frame(BUILTIN_DEV, &first, false, false);
        self.now_ms += 48;
        let second_ids = match &self.adapter {
            Adapter::CgEvent(_) => self.alloc_ids(3),
            Adapter::Multitouch(_) => reused.to_vec(),
        };
        let second: Vec<_> = second_ids
            .iter()
            .enumerate()
            .map(|(i, &id)| PhysicalContact::finger(id, 0.80 + (i as f64) * 0.04, 0.50))
            .collect();
        if self
            .deliver_frame(BUILTIN_DEV, &second, false, false)
            .is_some()
        {
            self.false_positives += 1;
            self.last_error = Some(
                "false positive on stationary touch-down after dropped Ended (slot ID recycle)"
                    .to_owned(),
            );
        }
        self.lift_all(BUILTIN_DEV, &second_ids);
    }

    fn run_swipe_with_palm(&mut self, os_misses_resting: bool) {
        let ids = self.alloc_ids(4);
        let mut fired = 0u64;
        for step in 0..14 {
            self.now_ms += 16;
            let dx = (step as f64) * 0.015;
            let contacts = [
                PhysicalContact::finger(ids[0], 0.30 + dx, 0.55),
                PhysicalContact::finger(ids[1], 0.35 + dx, 0.57),
                PhysicalContact::finger(ids[2], 0.40 + dx, 0.55),
                PhysicalContact {
                    os_marks_resting: !os_misses_resting,
                    radius: 16.0,
                    ..PhysicalContact::finger(ids[3], 0.12, 0.06)
                },
            ];
            if self
                .deliver_frame(BUILTIN_DEV, &contacts, false, false)
                .is_some()
            {
                fired += 1;
            }
        }
        self.lift_all(BUILTIN_DEV, &ids);
        if self.blocked && fired > 0 {
            self.false_positives += fired;
        } else if !self.blocked && fired != 1 {
            self.missed_clean += 1;
            self.last_error = Some(format!(
                "3-finger swipe with resting palm (os_misses_resting={os_misses_resting}) fired {fired}"
            ));
        }
    }
}
