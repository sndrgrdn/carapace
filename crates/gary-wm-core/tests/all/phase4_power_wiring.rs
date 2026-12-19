#![cfg(test)]

use gary_wm_core::effect::{Effect, Reply};
use gary_wm_core::event::{Event, Input};
use gary_wm_core::parking::{self, ParkState};
use gary_wm_core::ports::{Displays, FileOp, FileRequest, FocusRequest, FrameRequest, Request, WindowServer};
use gary_wm_core::power::{
    INACCESSIBLE_GRACE, LOGOUT_BURST_WINDOW, LogoutState, PowerEvent, SleepWakePhase, WAKE_TOPOLOGY_SETTLE_POLL,
};
use gary_wm_core::recovery::decode_journal;
use gary_wm_core::sim::{Driver, Op, WorldConfig};
use gary_wm_core::timer::{TimerCommand, TimerKind};
use gary_wm_frames::WriteState;
use gary_wm_types::{Rect, WindowId};
use std::time::Duration;

const A: Rect = Rect::new(100.0, 100.0, 600.0, 400.0);
const B: Rect = Rect::new(200.0, 140.0, 600.0, 400.0);
const C: Rect = Rect::new(240.0, 180.0, 600.0, 400.0);
const D: Rect = Rect::new(280.0, 220.0, 600.0, 400.0);
const JOURNAL_PATH: &str = "/Users/sim/Library/Application Support/gary-wm/journal.json";

fn started(toml: &str) -> Driver {
    let mut d = Driver::new(WorldConfig::default());
    d.world.apply(Op::WriteConfig(toml.into()));
    d.launch();
    settle(&mut d, 500);
    d
}

fn settle(d: &mut Driver, ms: u64) {
    let end = d.world.now.saturating_add(Duration::from_millis(ms));
    for _ in 0..400 {
        let Some(due) = d.world.outbox.iter().map(|p| p.due).min() else { break };
        if due > end {
            break;
        }
        d.deliver();
    }
    if d.world.now < end {
        d.world.advance(end.saturating_since(d.world.now));
    }
}

fn open(d: &mut Driver, frames: &[Rect]) -> Vec<WindowId> {
    for (i, &f) in frames.iter().enumerate() {
        d.world.apply(Op::LaunchApp(Some(format!("com.example.app{i}"))));
        d.world.apply(Op::OpenWindow(i, f));
    }
    settle(d, 2000);
    d.wm.coordinator().windows().ids().collect()
}

fn frame(d: &Driver, id: WindowId) -> Rect {
    d.world.window(id).unwrap().unwrap().frame
}

fn has_wake_poll_arm(effects: &[Effect]) -> bool {
    effects.iter().any(|e| {
        matches!(
            e,
            Effect::Timer(TimerCommand::Arm { id, after })
                if id.kind == TimerKind::WakeSettle && *after == WAKE_TOPOLOGY_SETTLE_POLL
        )
    })
}

fn has_frame_pass(effects: &[Effect]) -> bool {
    effects.iter().any(|e| matches!(e, Effect::Request(Request::Frames(FrameRequest::Apply(_)))))
}

#[test]
fn sleep_lock_suspends_layout_clears_covers_and_wake_reasserts_drifted_parked_windows() {
    let mut d = started("workspaces = 2\n[animations]\nenabled = false\n");
    let ids = open(&mut d, &[A]);
    let w0 = ids[0];

    let sw2 = d.command("workspace 2");
    assert_eq!(d.reply(sw2), Some(&Reply::Ok("workspace 2".into())));
    settle(&mut d, 500);

    let display = d.world.displays().unwrap().into_iter().next().unwrap();
    let planned = match d.wm.park_table().state(w0) {
        Some(ParkState::Parked { planned, .. } | ParkState::Settling { planned, .. }) => *planned,
        other => panic!("expected w0 parked before sleep, got {other:?}"),
    };
    assert!(parking::is_parked_at(frame(&d, w0), &planned, &display));
    assert_eq!(d.world.covers.len(), 1);
    assert_eq!(d.wm.frames().gate().state(), WriteState::Layout);

    let from_sleep = d.effects.len();
    d.input(Event::Power(PowerEvent::WillSleep));
    d.input(Event::Power(PowerEvent::ScreenLocked));
    assert!(d.wm.sleep_wake().is_layout_suspended());
    assert_eq!(d.wm.frames().gate().state(), WriteState::Overview);
    assert!(d.world.covers.is_empty(), "sleep/lock must clear corner covers");
    assert!(d.effects[from_sleep..].iter().any(|e| matches!(e, Effect::Covers(c) if c.is_empty())));

    let drifted = Rect::new(150.0, 150.0, 600.0, 400.0);
    let from_drift = d.effects.len();
    d.world.apply(Op::MoveWindow(0, drifted));
    settle(&mut d, 200);
    assert!(!has_frame_pass(&d.effects[from_drift..]), "no layout or park writes while suspended");
    assert_eq!(frame(&d, w0), drifted);
    assert_eq!(d.wm.virtual_workspaces().workspace_of(w0).map(|w| w.get()), Some(1));

    let from_did_wake = d.effects.len();
    d.input(Event::Power(PowerEvent::DidWake));
    assert!(d.wm.sleep_wake().is_layout_suspended(), "still suspended while screen locked");
    assert!(!has_wake_poll_arm(&d.effects[from_did_wake..]));

    d.world.displays_asleep = true;
    d.world.ax_canary = false;
    let from_unlock = d.effects.len();
    d.input(Event::Power(PowerEvent::ScreenUnlocked));
    assert!(matches!(d.wm.sleep_wake().phase(), SleepWakePhase::SettlingWake { .. }));
    assert!(has_wake_poll_arm(&d.effects[from_unlock..]));
    assert!(d.wm.sleep_wake().is_layout_suspended());

    settle(&mut d, 250);
    assert!(matches!(d.wm.sleep_wake().phase(), SleepWakePhase::SettlingWake { .. }), "asleep displays block wake");

    d.world.displays_asleep = false;
    d.world.displays_empty = true;
    settle(&mut d, 250);
    assert!(matches!(d.wm.sleep_wake().phase(), SleepWakePhase::SettlingWake { .. }), "empty displays block wake");

    d.world.displays_empty = false;
    settle(&mut d, 250);
    assert!(
        matches!(d.wm.sleep_wake().phase(), SleepWakePhase::SettlingWake { .. }),
        "single matching topology is not enough"
    );

    settle(&mut d, 250);
    assert!(
        matches!(d.wm.sleep_wake().phase(), SleepWakePhase::SettlingWake { .. }),
        "2 matching topologies still require ax_canary = true"
    );
    assert_eq!(frame(&d, w0), drifted);

    d.world.ax_canary = true;
    let from_resume = d.effects.len();
    settle(&mut d, 500);
    assert!(matches!(d.wm.sleep_wake().phase(), SleepWakePhase::Awake { grace_until: Some(_) }));
    assert!(!d.wm.sleep_wake().is_layout_suspended());
    assert_eq!(d.wm.frames().gate().state(), WriteState::Layout);
    assert!(has_frame_pass(&d.effects[from_resume..]), "wake must reassert parked frames");
    assert!(
        parking::is_parked_at(frame(&d, w0), &planned, &display),
        "drifted hidden window must be actively re-parked after wake: got {:?}",
        frame(&d, w0)
    );
    assert_eq!(d.world.covers.len(), 1, "corner covers must be restored after wake");
    assert_eq!(d.wm.check_invariants(), Ok(()));
}

#[test]
fn wake_retirement_grace_protects_inaccessible_windows_for_30s_then_resumes() {
    let mut d = started("workspaces = 1\n[animations]\nenabled = false\n");
    let ids = open(&mut d, &[A, B]);
    let (w0, w1) = (ids[0], ids[1]);

    d.input(Event::Power(PowerEvent::ScreensDidSleep));
    d.input(Event::Power(PowerEvent::ScreensDidWake));
    settle(&mut d, 600);
    assert!(!d.wm.sleep_wake().is_layout_suspended());
    assert!(d.wm.sleep_wake().retire_inaccessible_paused(d.world.now));

    d.world.inaccessible_windows.insert(w0);
    d.input(Event::NotificationsDropped { dropped: 1 });
    settle(&mut d, 500);
    assert!(
        d.wm.coordinator().windows().contains(w0),
        "inaccessible window must not be retired during 30 s post-wake grace"
    );
    assert!(d.wm.coordinator().windows().contains(w1));

    d.world.apply(Op::QuitApp(1));
    settle(&mut d, 500);
    assert!(
        !d.wm.coordinator().windows().contains(w1),
        "explicit app termination must still retire its windows during grace"
    );
    assert!(d.wm.coordinator().windows().contains(w0));

    d.world.advance(Duration::from_secs(25));
    assert!(d.wm.sleep_wake().retire_inaccessible_paused(d.world.now));
    d.input(Event::NotificationsDropped { dropped: 1 });
    settle(&mut d, 200);
    assert!(d.wm.coordinator().windows().contains(w0), "still inside 30 s grace");

    d.world.advance(Duration::from_secs(6));
    assert!(!d.wm.sleep_wake().retire_inaccessible_paused(d.world.now));
    d.input(Event::NotificationsDropped { dropped: 1 });
    settle(&mut d, 200);
    assert!(
        !d.wm.coordinator().windows().contains(w0),
        "inaccessible window must retire normally once 30 s grace expires"
    );
    assert_eq!(d.wm.check_invariants(), Ok(()));
}

#[test]
fn silent_wall_clock_gap_arms_30s_retirement_grace() {
    let mut d = started("workspaces = 1\n[animations]\nenabled = false\n");
    let ids = open(&mut d, &[A]);
    let w0 = ids[0];
    assert!(!d.wm.sleep_wake().retire_inaccessible_paused(d.world.now));

    d.world.wall = d.world.wall.saturating_add(INACCESSIBLE_GRACE + Duration::from_secs(5));
    d.world.inaccessible_windows.insert(w0);
    d.step(Input { now: d.world.now, wall: d.world.wall, event: Event::NotificationsDropped { dropped: 1 } });
    assert!(d.wm.sleep_wake().retire_inaccessible_paused(d.world.now));
    assert!(
        d.wm.coordinator().windows().contains(w0),
        "wall-clock gap > 30 s must arm retirement grace before rescan drops windows"
    );

    d.world.advance(Duration::from_secs(20));
    d.input(Event::ActiveSpaceChanged);
    assert!(d.wm.sleep_wake().retire_inaccessible_paused(d.world.now));
    d.world.advance(Duration::from_secs(11));
    assert!(!d.wm.sleep_wake().retire_inaccessible_paused(d.world.now));
    d.input(Event::NotificationsDropped { dropped: 1 });
    settle(&mut d, 200);
    assert!(!d.wm.coordinator().windows().contains(w0));
    assert_eq!(d.wm.check_invariants(), Ok(()));
}

#[test]
fn logout_guard_freezes_journal_during_3_app_burst_and_resets_on_user_command() {
    let mut d = started("workspaces = 1\n[animations]\nenabled = false\n");
    let _ids = open(&mut d, &[A, B, C, D]);
    settle(&mut d, 1000);

    let initial_bytes = d.world.read_file(JOURNAL_PATH).expect("journal written").to_vec();
    let initial_journal = decode_journal(&initial_bytes).expect("valid initial journal");
    assert_eq!(initial_journal.windows.len(), 4);

    let from_burst = d.effects.len();
    for _ in 0..3 {
        d.world.apply(Op::QuitApp(0));
    }
    settle(&mut d, 100);
    assert!(d.wm.logout_guard().is_burst_active(d.world.now));
    assert!(matches!(d.wm.logout_guard().state(), LogoutState::BurstDetected { .. }));

    settle(&mut d, 1500);
    let journal_writes_during_burst: Vec<_> = d.effects[from_burst..]
        .iter()
        .filter(|e| {
            matches!(
                e,
                Effect::Request(Request::File(FileRequest { path, op: FileOp::Write(_) | FileOp::Remove, .. }))
                    if path == JOURNAL_PATH
            )
        })
        .collect();
    assert!(
        journal_writes_during_burst.is_empty(),
        "logout burst must freeze destructive journal writes/removals, got {journal_writes_during_burst:?}"
    );
    assert_eq!(
        d.world.read_file(JOURNAL_PATH),
        Some(initial_bytes.as_slice()),
        "journal.json must keep pre-logout frames during burst"
    );

    let from_cmd = d.effects.len();
    let cmd = d.command("list-workspaces");
    assert!(matches!(d.reply(cmd), Some(Reply::Ok(_))));
    assert!(!d.wm.logout_guard().is_burst_active(d.world.now));
    assert_eq!(d.wm.logout_guard().state(), LogoutState::Normal);

    settle(&mut d, 1000);
    let after_cmd_writes = d.effects[from_cmd..].iter().any(|e| {
        matches!(
            e,
            Effect::Request(Request::File(FileRequest { path, op: FileOp::Write(_) | FileOp::Remove, .. }))
                if path == JOURNAL_PATH
        )
    });
    assert!(after_cmd_writes, "normal journal writes must resume after user command resets logout guard");
    let updated = decode_journal(d.world.read_file(JOURNAL_PATH).expect("journal still present for 1 window"))
        .expect("valid updated journal");
    assert_eq!(updated.windows.len(), 1);
    assert_eq!(d.wm.check_invariants(), Ok(()));
}

#[test]
fn logout_guard_expires_automatically_after_window_and_preserves_invariants() {
    let mut d = started("workspaces = 1\n[animations]\nenabled = false\n");
    let _ids = open(&mut d, &[A, B, C, D]);
    settle(&mut d, 1000);

    for _ in 0..3 {
        d.world.apply(Op::QuitApp(0));
    }
    settle(&mut d, 100);
    assert!(d.wm.logout_guard().is_burst_active(d.world.now));

    d.world.advance(Duration::from_secs(20));
    d.input(Event::ActiveSpaceChanged);
    assert!(d.wm.logout_guard().is_burst_active(d.world.now));
    d.world.advance(LOGOUT_BURST_WINDOW - Duration::from_secs(19));
    d.input(Event::ActiveSpaceChanged);
    assert_eq!(d.wm.logout_guard().state(), LogoutState::Normal);
    settle(&mut d, 1000);

    let updated = decode_journal(d.world.read_file(JOURNAL_PATH).expect("journal present for remaining window"))
        .expect("valid updated journal");
    assert_eq!(updated.windows.len(), 1);
    assert_eq!(d.wm.check_invariants(), Ok(()));
}

#[test]
fn transient_screen_parameters_during_settling_wake_does_not_orphan_displays() {
    let cfg = WorldConfig {
        displays: vec![Rect::new(0.0, 0.0, 1512.0, 982.0), Rect::new(1512.0, 0.0, 1440.0, 900.0)],
        ..WorldConfig::default()
    };
    let mut d = Driver::new(cfg);
    d.world.apply(Op::WriteConfig("workspaces = 2\n[animations]\nenabled = false\n".into()));
    d.launch();
    settle(&mut d, 500);

    let _ids = open(&mut d, &[A, Rect::new(1600.0, 100.0, 600.0, 400.0)]);
    let before_displays = d.wm.virtual_workspaces().displays().clone();
    assert_eq!(before_displays.len(), 2);

    d.input(Event::Power(PowerEvent::WillSleep));
    d.input(Event::Power(PowerEvent::DidWake));
    assert!(matches!(d.wm.sleep_wake().phase(), SleepWakePhase::SettlingWake { .. }));

    d.world.displays_empty = true;
    d.input(Event::ScreenParametersChanged);
    settle(&mut d, 250);
    assert_eq!(
        d.wm.virtual_workspaces().displays(),
        &before_displays,
        "transient ScreenParametersChanged during SettlingWake must not mutate or orphan displays"
    );

    d.world.displays_empty = false;
    settle(&mut d, 600);
    assert!(!d.wm.sleep_wake().is_layout_suspended());
    assert_eq!(d.wm.virtual_workspaces().displays(), &before_displays);
    assert_eq!(d.wm.check_invariants(), Ok(()));
}

#[test]
fn app_activated_and_workspace_commands_while_suspended_do_not_switch_or_focus() {
    let mut d = started("workspaces = 2\nfollow-app-activation = true\n[animations]\nenabled = false\n");
    let ids = open(&mut d, &[A]);
    let w0 = ids[0];

    let sw2 = d.command("workspace 2");
    assert_eq!(d.reply(sw2), Some(&Reply::Ok("workspace 2".into())));
    settle(&mut d, 500);
    d.world.apply(Op::LaunchApp(Some("com.example.second".into())));
    d.world.apply(Op::OpenWindow(1, B));
    settle(&mut d, 1000);

    assert_eq!(d.wm.virtual_workspaces().focused_workspace().map(|w| w.get()), Some(2));
    assert!(d.wm.park_table().is_parked_or_settling(w0));

    d.input(Event::Power(PowerEvent::WillSleep));
    assert!(d.wm.sleep_wake().is_layout_suspended());

    let from_act = d.effects.len();
    d.world.apply(Op::ActivateApp(0));
    settle(&mut d, 600);
    assert_eq!(
        d.wm.virtual_workspaces().focused_workspace().map(|w| w.get()),
        Some(2),
        "AppActivated while suspended must not switch workspaces"
    );
    assert!(
        !d.effects[from_act..]
            .iter()
            .any(|e| matches!(e, Effect::Request(Request::Focus(FocusRequest::Window { .. })))),
        "AppActivated while suspended must not send focus requests"
    );
    assert!(!has_frame_pass(&d.effects[from_act..]));

    let cmd = d.command("workspace 1");
    assert_eq!(d.reply(cmd), Some(&Reply::Error("layout is suspended".into())));
    assert_eq!(d.wm.virtual_workspaces().focused_workspace().map(|w| w.get()), Some(2));
    assert_eq!(d.wm.check_invariants(), Ok(()));
}

#[test]
fn display_topology_change_during_sleep_unparks_parked_floating_window_on_resume() {
    let mut d = started("workspaces = 2\n[workspace-to-display]\n2 = 'secondary'\n[animations]\nenabled = false\n");
    let sw2 = d.command("workspace 2");
    assert_eq!(d.reply(sw2), Some(&Reply::Ok("workspace 2".into())));
    settle(&mut d, 200);

    let ids = open(&mut d, &[A]);
    let wf = ids[0];

    let float_cmd = d.command("layout floating");
    assert!(matches!(d.reply(float_cmd), Some(Reply::Ok(_))));
    settle(&mut d, 200);
    assert_eq!(d.wm.coordinator().is_floating(wf), Some(true));

    let sw1 = d.command("workspace 1");
    assert_eq!(d.reply(sw1), Some(&Reply::Ok("workspace 1".into())));
    settle(&mut d, 500);
    assert!(d.wm.park_table().is_parked_or_settling(wf));

    d.input(Event::Power(PowerEvent::WillSleep));
    d.world.apply(Op::ConnectDisplay(Rect::new(1512.0, 0.0, 1440.0, 900.0)));
    settle(&mut d, 50);
    assert_eq!(d.wm.virtual_workspaces().displays().len(), 1, "display connect deferred while sleeping");

    d.input(Event::Power(PowerEvent::DidWake));
    settle(&mut d, 700);
    assert!(!d.wm.sleep_wake().is_layout_suspended());
    assert_eq!(d.wm.virtual_workspaces().displays().len(), 2);
    assert!(d.wm.virtual_workspaces().is_window_visible(wf));
    assert!(
        !d.wm.park_table().is_parked_or_settling(wf),
        "floating window on newly visible workspace must be unparked on resume"
    );
    let wf_frame = frame(&d, wf);
    let displays = d.world.displays().unwrap();
    assert!(
        displays.iter().any(|disp| !wf_frame.intersection(disp.visible_area).is_empty()),
        "unparked floating window must sit on a visible display, got {wf_frame:?}"
    );

    d.input(Event::Power(PowerEvent::WillSleep));
    d.world.apply(Op::DisconnectDisplay(1));
    settle(&mut d, 50);
    assert_eq!(d.wm.virtual_workspaces().displays().len(), 2, "display disconnect deferred while sleeping");

    d.input(Event::Power(PowerEvent::DidWake));
    settle(&mut d, 700);
    assert!(!d.wm.sleep_wake().is_layout_suspended());
    assert_eq!(d.wm.virtual_workspaces().displays().len(), 1);
    let remaining = d.world.displays().unwrap().into_iter().next().unwrap();
    if d.wm.virtual_workspaces().is_window_visible(wf) {
        assert!(!d.wm.park_table().is_parked_or_settling(wf));
        assert!(!frame(&d, wf).intersection(remaining.visible_area).is_empty());
    } else {
        let ws_of_wf = d.wm.virtual_workspaces().workspace_of(wf).unwrap();
        let show = d.command(&format!("workspace {ws_of_wf}"));
        assert!(matches!(d.reply(show), Some(Reply::Ok(_))));
        settle(&mut d, 500);
        assert!(!d.wm.park_table().is_parked_or_settling(wf));
        assert!(!frame(&d, wf).intersection(remaining.visible_area).is_empty());
    }
    assert_eq!(d.wm.check_invariants(), Ok(()));
}
