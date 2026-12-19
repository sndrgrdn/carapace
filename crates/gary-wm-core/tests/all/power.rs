#![cfg(test)]

use std::collections::BTreeSet;
use std::time::Duration;

use gary_wm_core::model::{DisplayInfo, DisplayUuid, SpaceInfo, SpaceKind};
use gary_wm_core::power::{
    INACCESSIBLE_GRACE, LOGOUT_BURST_WINDOW, LogoutGuard, LogoutState, PowerEvent, SleepWake, SleepWakeAction,
    SleepWakePhase, SuspensionReason, TopologySignature,
};
use gary_wm_core::time::{Instant, WallTime};
use gary_wm_core::timer::Tokens;
use gary_wm_types::{Pid, Rect, SpaceId};

fn pid(n: i32) -> Pid {
    Pid::new(n).unwrap()
}

fn sid(n: u64) -> SpaceId {
    SpaceId::new(n).unwrap()
}

fn t(secs: u64) -> Instant {
    Instant::from_nanos(secs.saturating_mul(1_000_000_000))
}

fn wall_secs(secs: i64) -> WallTime {
    WallTime::from_micros(secs.saturating_mul(1_000_000))
}

fn display(uuid: &str, name: &str, main: bool, frame: Rect, visible_area: Rect) -> DisplayInfo {
    let user_space = SpaceInfo { id: sid(1), kind: SpaceKind::User };
    DisplayInfo {
        uuid: DisplayUuid::new(uuid),
        id: 1,
        frame,
        visible_area,
        main,
        spaces: vec![user_space],
        current: Some(user_space.id),
        name: name.to_owned(),
        backing_scale: 2.0,
    }
}

fn std_display(uuid: &str, name: &str, main: bool, x: f64, y: f64, w: f64, h: f64) -> DisplayInfo {
    display(uuid, name, main, Rect::new(x, y, w, h), Rect::new(x, y + 25.0, w, h - 25.0))
}

fn main_display() -> DisplayInfo {
    std_display("D1", "Built-in", true, 0.0, 0.0, 1440.0, 900.0)
}

fn ext_display() -> DisplayInfo {
    std_display("D2", "Studio", false, 1440.0, 0.0, 2560.0, 1440.0)
}

#[test]
fn sleep_wake_overlapping_reasons_stay_suspended_until_all_cleared() {
    let mut sw = SleepWake::new();
    assert!(!sw.is_layout_suspended());
    assert!(!sw.retire_inaccessible_paused(t(0)));

    assert_eq!(sw.step_power(PowerEvent::WillSleep), vec![SleepWakeAction::SuspendLayout]);
    assert!(sw.is_layout_suspended());
    assert!(sw.retire_inaccessible_paused(t(1)));

    assert!(sw.step_power(PowerEvent::ScreenLocked).is_empty());
    assert_eq!(
        sw.phase(),
        &SleepWakePhase::Suspended {
            reasons: BTreeSet::from([SuspensionReason::SystemSleep, SuspensionReason::ScreenLocked]),
        }
    );

    assert!(sw.step_power(PowerEvent::DidWake).is_empty());
    assert!(sw.is_layout_suspended());
    assert!(sw.retire_inaccessible_paused(t(10)));
    assert_eq!(sw.phase(), &SleepWakePhase::Suspended { reasons: BTreeSet::from([SuspensionReason::ScreenLocked]) });

    let d = main_display();
    assert!(sw.step_wake_observation(t(11), std::slice::from_ref(&d), false, true).is_empty());
    assert!(sw.is_layout_suspended());

    assert_eq!(sw.step_power(PowerEvent::ScreenUnlocked), vec![SleepWakeAction::ArmWakePoll]);
    assert_eq!(
        sw.phase(),
        &SleepWakePhase::SettlingWake { last_match: None, ax_canary_passed: false, poll_timer: None }
    );
    assert!(sw.is_layout_suspended());
    assert_eq!(sw.check_invariants(&Tokens::new()), Ok(()));
}

#[test]
fn sleep_wake_settling_resets_on_empty_asleep_or_change_and_requires_ax_canary() {
    let mut sw = SleepWake::new();
    let tokens = Tokens::new();
    assert_eq!(sw.step_power(PowerEvent::WillSleep), vec![SleepWakeAction::SuspendLayout]);
    assert_eq!(sw.step_power(PowerEvent::DidWake), vec![SleepWakeAction::ArmWakePoll]);

    let d1 = main_display();
    let d1_resized = std_display("D1", "Built-in", true, 0.0, 0.0, 1728.0, 1117.0);
    let d2 = ext_display();

    assert_eq!(sw.step_wake_observation(t(2), &[], false, true), vec![SleepWakeAction::ArmWakePoll]);
    assert_eq!(
        sw.phase(),
        &SleepWakePhase::SettlingWake { last_match: None, ax_canary_passed: false, poll_timer: None }
    );

    assert_eq!(
        sw.step_wake_observation(t(3), std::slice::from_ref(&d1), false, false),
        vec![SleepWakeAction::ArmWakePoll]
    );
    assert!(matches!(
        sw.phase(),
        SleepWakePhase::SettlingWake { last_match: Some((_, c)), ax_canary_passed: false, .. } if c.get() == 1
    ));

    assert_eq!(
        sw.step_wake_observation(t(4), std::slice::from_ref(&d1), true, true),
        vec![SleepWakeAction::ArmWakePoll]
    );
    assert_eq!(
        sw.phase(),
        &SleepWakePhase::SettlingWake { last_match: None, ax_canary_passed: false, poll_timer: None }
    );

    assert_eq!(
        sw.step_wake_observation(t(5), std::slice::from_ref(&d1), false, false),
        vec![SleepWakeAction::ArmWakePoll]
    );
    assert_eq!(
        sw.step_wake_observation(t(6), std::slice::from_ref(&d1_resized), false, false),
        vec![SleepWakeAction::ArmWakePoll]
    );
    assert!(matches!(
        sw.phase(),
        SleepWakePhase::SettlingWake { last_match: Some((_, c)), ax_canary_passed: false, .. } if c.get() == 1
    ));

    let dual = [d1_resized, d2];
    assert_eq!(sw.step_wake_observation(t(7), &dual, false, false), vec![SleepWakeAction::ArmWakePoll]);
    assert_eq!(sw.step_wake_observation(t(8), &dual, false, false), vec![SleepWakeAction::ArmWakePoll]);
    assert!(matches!(
        sw.phase(),
        SleepWakePhase::SettlingWake { last_match: Some((_, c)), ax_canary_passed: false, .. } if c.get() == 2
    ));
    assert!(sw.is_layout_suspended());
    assert_eq!(sw.check_invariants(&tokens), Ok(()));

    assert_eq!(sw.step_wake_observation(t(100), &dual, false, true), vec![SleepWakeAction::ResumeAndReassertParked]);
    assert_eq!(sw.phase(), &SleepWakePhase::Awake { grace_until: Some(t(100).saturating_add(INACCESSIBLE_GRACE)) });
    assert!(!sw.is_layout_suspended());
    assert!(sw.retire_inaccessible_paused(t(100)));
    assert!(sw.retire_inaccessible_paused(t(100).saturating_add(INACCESSIBLE_GRACE - Duration::from_nanos(1))));
    assert!(!sw.retire_inaccessible_paused(t(100).saturating_add(INACCESSIBLE_GRACE)));
    assert_eq!(sw.check_invariants(&tokens), Ok(()));
}

#[test]
fn sleep_wake_resuspend_during_settling_discards_partial_progress() {
    let mut sw = SleepWake::new();
    let d = main_display();
    assert_eq!(sw.step_power(PowerEvent::ScreensDidSleep), vec![SleepWakeAction::SuspendLayout]);
    assert_eq!(sw.step_power(PowerEvent::ScreensDidWake), vec![SleepWakeAction::ArmWakePoll]);
    assert_eq!(
        sw.step_wake_observation(t(2), std::slice::from_ref(&d), false, true),
        vec![SleepWakeAction::ArmWakePoll]
    );
    assert_eq!(sw.step_power(PowerEvent::SessionResigned), vec![SleepWakeAction::SuspendLayout]);
    assert_eq!(sw.step_power(PowerEvent::SessionBecameActive), vec![SleepWakeAction::ArmWakePoll]);
    assert_eq!(
        sw.phase(),
        &SleepWakePhase::SettlingWake { last_match: None, ax_canary_passed: false, poll_timer: None }
    );
    assert_eq!(sw.check_invariants(&Tokens::new()), Ok(()));
}

#[test]
fn sleep_wake_note_time_gap_extends_grace_across_silent_sleep() {
    let mut sw = SleepWake::new();
    sw.note_time_gap(wall_secs(100), wall_secs(130), t(10));
    assert!(!sw.retire_inaccessible_paused(t(10)));

    sw.note_time_gap(wall_secs(200), wall_secs(100), t(10));
    assert!(!sw.retire_inaccessible_paused(t(10)));

    sw.note_time_gap(wall_secs(100), WallTime::from_micros(130_000_001), t(10));
    assert_eq!(sw.phase(), &SleepWakePhase::Awake { grace_until: Some(t(40)) });
    assert!(sw.retire_inaccessible_paused(t(10)));
    assert!(sw.retire_inaccessible_paused(t(39)));
    assert!(!sw.retire_inaccessible_paused(t(40)));

    sw.note_time_gap(wall_secs(0), wall_secs(90), t(5));
    assert_eq!(sw.phase(), &SleepWakePhase::Awake { grace_until: Some(t(40)) });

    assert_eq!(sw.step_power(PowerEvent::WillSleep), vec![SleepWakeAction::SuspendLayout]);
    let suspended = sw.clone();
    sw.note_time_gap(wall_secs(0), wall_secs(120), t(60));
    assert_eq!(sw, suspended);
}

#[test]
fn topology_signature_detects_identical_monitor_loss_and_attribute_changes() {
    let d1 = main_display();
    let d2 = ext_display();
    assert_ne!(
        TopologySignature::from_displays(&[d1.clone(), d1.clone()]),
        TopologySignature::from_displays(std::slice::from_ref(&d1))
    );
    assert_eq!(
        TopologySignature::from_displays(&[d1.clone(), d2.clone()]),
        TopologySignature::from_displays(&[d2, d1])
    );
}

#[test]
fn logout_guard_threshold_dedup_expiry_and_reset() {
    let mut guard = LogoutGuard::new();
    assert_eq!(guard.state(), LogoutState::Normal);
    assert!(!guard.is_burst_active(t(0)));

    assert!(!guard.note_app_terminated(t(10), pid(101)));
    assert!(!guard.note_app_terminated(t(15), pid(102)));
    assert!(!guard.note_app_terminated(t(16), pid(101)));
    assert!(!guard.note_app_terminated(t(17), pid(102)));
    assert_eq!(guard.state(), LogoutState::Normal);
    assert_eq!(guard.recent().len(), 2);

    assert!(guard.note_app_terminated(t(20), pid(103)));
    assert_eq!(guard.state(), LogoutState::BurstDetected { since: t(20) });
    assert!(guard.is_burst_active(t(20)));
    assert!(guard.is_burst_active(t(20).saturating_add(LOGOUT_BURST_WINDOW - Duration::from_nanos(1))));
    assert!(!guard.is_burst_active(t(20).saturating_add(LOGOUT_BURST_WINDOW)));

    guard.expire(t(20).saturating_add(LOGOUT_BURST_WINDOW));
    assert_eq!(guard.state(), LogoutState::Normal);
    assert!(guard.recent().is_empty());
    assert_eq!(guard.check_invariants(), Ok(()));

    assert!(!guard.note_app_terminated(t(100), pid(201)));
    assert!(!guard.note_app_terminated(t(110), pid(202)));
    assert!(!guard.note_app_terminated(t(130), pid(203)));
    assert_eq!(guard.state(), LogoutState::Normal);
    assert_eq!(guard.recent().len(), 2);

    assert!(guard.note_app_terminated(t(131), pid(204)));
    assert_eq!(guard.state(), LogoutState::BurstDetected { since: t(131) });
    guard.reset();
    assert_eq!(guard.state(), LogoutState::Normal);
    assert!(guard.recent().is_empty());
    assert!(!guard.is_burst_active(t(131)));
    assert_eq!(guard.check_invariants(), Ok(()));
}
