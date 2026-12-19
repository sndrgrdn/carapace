#![cfg(test)]

use std::collections::BTreeMap;
use std::time::Duration;

use gary_wm_config::gary::GaryPalette;
use gary_wm_config::{Color, Config, WorkspaceNumber};
use gary_wm_core::coordinator::{Tile, Tracked};
use gary_wm_core::effect::{Effect, Level, Reply};
use gary_wm_core::event::Event;
use gary_wm_core::hotkeys::{Bindings, Decision, EventFlags, KeyCode, KeyInput, Keymap, KeymapCommand, TapMode};
use gary_wm_core::ports::{BorderRequest, WindowServer};
use gary_wm_core::recovery::{Entry, JournalDate, JournalFile, encode_journal};
use gary_wm_core::sim::{Driver, Item, Op, WorldConfig};
use gary_wm_core::swipe::{SwipeDeviceId, SwipeTouch, SwipeTouchId, SwipeTouchPhase};
use gary_wm_core::time::WallTime;
use gary_wm_core::timer::{TimerCommand, TimerId, TimerKind};
use gary_wm_types::Rect;

fn settle_for(d: &mut Driver, ms: u64) {
    let until = d.world.now.saturating_add(Duration::from_millis(ms));
    while d.world.now < until && d.deliver() {
        assert_eq!(d.wm.check_invariants(), Ok(()));
    }
}

#[test]
fn recovery_completed_hides_border_when_switched_displays_empty() {
    let mut d = Driver::new(WorldConfig::default());
    d.world.apply(Op::WriteConfig("workspaces = 2\n[borders]\nwidth = 3\n[animations]\nenabled = false\n".into()));
    d.world.apply(Op::GrantAccessibility);
    d.world.apply(Op::LaunchApp(Some("com.example.border".into())));
    d.world.apply(Op::OpenWindow(0, Rect::new(100.0, 100.0, 500.0, 400.0)));
    // Second app/window stays on workspace 1 and holds frontmost focus so the follower
    // does not switch to workspace 2 after recovery migrates wid onto workspace 2.
    d.world.apply(Op::LaunchApp(Some("com.example.front".into())));
    d.world.apply(Op::OpenWindow(1, Rect::new(620.0, 100.0, 500.0, 400.0)));
    let wid = d.world.window_ids_sorted()[0];
    let pid = WindowServer::window(&d.world, wid).unwrap().unwrap().pid.get();

    // Write a journal with empty active_workspaces (so switched_displays is empty) that
    // restores wid onto hidden workspace 2.
    let journal = JournalFile {
        pid: 4242,
        launched: JournalDate::from_wall(d.world.wall),
        boot_session_uuid: d.world.boot_session_uuid.clone(),
        active_workspaces: BTreeMap::new(),
        windows: vec![Entry {
            id: wid.get(),
            pid,
            bundle_id: Some("com.example.border".into()),
            first_seen: JournalDate::from_wall(d.world.wall),
            frame: Rect::new(100.0, 100.0, 500.0, 400.0),
            workspace: WorkspaceNumber::new(2),
        }],
    };
    let bytes = encode_journal(&journal).expect("encode journal");
    let info = d.world.launch_info();
    d.world.write_file(&info.journal_path, bytes);

    d.input(Event::Launched(Box::new(info)));

    // Delay the journal File::Read completion so BorderCreated completes FIRST while wid is
    // still on visible workspace 1, putting its border in BorderWindow::Shown.
    for entry in &mut d.world.outbox {
        if matches!(&entry.item, Item::Event(Event::Completed(gary_wm_core::event::Completion::File { .. }))) {
            entry.due = entry.due.saturating_add(Duration::from_millis(50));
        }
    }

    settle_for(&mut d, 600);
    assert_eq!(d.wm.virtual_workspaces().workspace_of(wid), WorkspaceNumber::new(2));
    assert!(
        d.wm.park_table().is_parked_or_settling(wid),
        "expected wid parked, state={:?}, logs={:?}",
        d.wm.park_table().state(wid),
        d.logs
    );
    assert!(
        d.world.border_requests.iter().any(|r| matches!(r, BorderRequest::Hide(_))),
        "border must be hidden after recovery migrates window to hidden workspace with switched_displays empty"
    );
    assert_eq!(d.wm.check_invariants(), Ok(()));
}

#[test]
fn backward_wall_time_jump_does_not_disable_cross_display_adoption() {
    let mut d = Driver::new(WorldConfig {
        displays: vec![Rect::new(0.0, 0.0, 1512.0, 982.0), Rect::new(1512.0, 0.0, 1920.0, 1080.0)],
        trusted: true,
        ..WorldConfig::default()
    });
    d.world.apply(Op::WriteConfig(
        "workspaces = 2\n[animations]\nenabled = false\n[workspace-to-display]\n2 = 'secondary'\n".into(),
    ));
    d.world.apply(Op::LaunchApp(Some("com.example.adopt".into())));
    d.world.apply(Op::OpenWindow(0, Rect::new(1600.0, 100.0, 600.0, 400.0)));
    d.launch();
    settle_for(&mut d, 600);
    let existing = d.world.window_ids_sorted()[0];
    assert_eq!(d.wm.virtual_workspaces().workspace_of(existing), WorkspaceNumber::new(2));

    // Step WallTime backward by 1 hour (simulating NTP / manual clock step) while monotonic
    // time continues moving forward normally.
    d.world.wall = WallTime::from_micros(d.world.wall.as_micros() - 3_600_000_000);
    d.world.advance(Duration::from_millis(50));

    // Open a new window on display 1 while display 2 is focused; adoption must still trigger!
    d.world.apply(Op::OpenWindow(0, Rect::new(100.0, 100.0, 500.0, 400.0)));
    settle_for(&mut d, 600);
    let created = *d.world.window_ids_sorted().iter().find(|&&id| id != existing).expect("new window");
    assert_eq!(
        d.wm.virtual_workspaces().workspace_of(created),
        WorkspaceNumber::new(2),
        "new window must be adopted onto focused secondary display despite backward wall-clock jump"
    );
    assert!(d.logs.iter().any(|l| l.message.contains("adopt: moved new window")), "expected adoption log entry");
    assert_eq!(d.wm.check_invariants(), Ok(()));
}

#[test]
fn keymap_resets_predicted_mode_on_load_and_set_mode() {
    let cfg_with_foo = Config::parse(
        "[mode.main]\nalt-a = ['mode foo', 'reload-config']\nalt-c = 'workspace 1'\n[mode.foo]\nalt-b = 'workspace 2'\n[mode.bar]\nalt-d = 'workspace 3'\n",
    )
    .expect("valid config with foo");
    let cfg_without_foo = Config::parse("[mode.main]\nalt-c = 'workspace 1'\n").expect("valid config without foo");

    let mut km = Keymap::default();
    let _ = km.apply(KeymapCommand::Load(Bindings::from_config(&cfg_with_foo)));
    assert_eq!(km.check_invariants(), Ok(()));

    // Pressing alt-a predicts mode "foo" with outstanding = 1.
    let dec = km.decide(KeyInput::KeyDown {
        code: KeyCode::of(gary_wm_config::Key::A),
        flags: EventFlags(EventFlags::ALTERNATE),
        autorepeat: false,
    });
    assert!(matches!(dec, Decision::Swallow(m) if m.mode_after.as_deref() == Some("foo")));
    assert_eq!(km.tap_mode(), "foo");
    assert!(matches!(km.tap(), TapMode::Predicted { mode, .. } if mode == "foo"));
    assert_eq!(km.check_invariants(), Ok(()));

    // Reloading a config that drops mode "foo" BEFORE BatchDispatched must reset TapMode::Predicted
    // so check_invariants passes and subsequent keys match "main".
    let _ = km.apply(KeymapCommand::Load(Bindings::from_config(&cfg_without_foo)));
    assert_eq!(km.tap(), &TapMode::Settled);
    assert_eq!(km.tap_mode(), "main");
    assert_eq!(km.check_invariants(), Ok(()));

    let dec_c = km.decide(KeyInput::KeyDown {
        code: KeyCode::of(gary_wm_config::Key::C),
        flags: EventFlags(EventFlags::ALTERNATE),
        autorepeat: false,
    });
    assert!(matches!(dec_c, Decision::Swallow(_)), "main binding must still match after Load");

    // Late BatchDispatched after Load is a harmless no-op.
    assert_eq!(km.apply(KeymapCommand::BatchDispatched), None);
    assert_eq!(km.tap(), &TapMode::Settled);
    assert_eq!(km.check_invariants(), Ok(()));

    // SetMode while a single prediction is outstanding settles TapMode so tap_mode reflects the
    // authoritative mode immediately.
    let _ = km.apply(KeymapCommand::Load(Bindings::from_config(&cfg_with_foo)));
    let dec2 = km.decide(KeyInput::KeyDown {
        code: KeyCode::of(gary_wm_config::Key::A),
        flags: EventFlags(EventFlags::ALTERNATE),
        autorepeat: false,
    });
    assert!(matches!(dec2, Decision::Swallow(_)));
    assert_eq!(km.tap_mode(), "foo");
    let ch = km.apply(KeymapCommand::SetMode("bar".into()));
    assert!(ch.is_some());
    assert_eq!(km.tap(), &TapMode::Settled);
    assert_eq!(km.tap_mode(), "bar");
    assert_eq!(km.check_invariants(), Ok(()));
}

#[test]
fn co_held_sibling_tabs_settle_on_takeover_and_departing_final_release() {
    let mut d = Driver::new(WorldConfig::default());
    d.world.apply(Op::WriteConfig("workspaces = 1\n[animations]\nenabled = false\n".into()));
    d.world.apply(Op::GrantAccessibility);
    d.world.apply(Op::LaunchApp(Some("com.example.tabs".into())));
    d.world.apply(Op::OpenWindow(0, Rect::new(50.0, 50.0, 600.0, 400.0)));
    d.launch();
    settle_for(&mut d, 600);

    let host = d.world.window_ids_sorted()[0];
    let host_frame = d.wm.coordinator().windows().get(host).expect("host").frame;

    // Open TWO same-PID, same-frame newcomers so both become Tile::Held { host }.
    d.world.apply(Op::OpenWindow(0, host_frame));
    d.world.apply(Op::OpenWindow(0, host_frame));
    settle_for(&mut d, 50);

    let ids = d.world.window_ids_sorted();
    assert_eq!(ids.len(), 3);
    let (n1, n2) = (ids[1], ids[2]);
    assert!(
        matches!(
            d.wm.coordinator().tracked_windows().find(|(id, _)| *id == n1),
            Some((_, Tracked::Tiling(Tile::Held { host: h, .. }))) if *h == host
        ),
        "n1 should be held on host"
    );
    assert!(
        matches!(
            d.wm.coordinator().tracked_windows().find(|(id, _)| *id == n2),
            Some((_, Tracked::Tiling(Tile::Held { host: h, .. }))) if *h == host
        ),
        "n2 should be co-held on host"
    );

    // Minimize host: n1 takes over host's tile, and n2 must immediately settle standalone rather
    // than remaining Tile::Held pointing at Untiled host.
    d.world.apply(Op::Minimize(0, true));
    settle_for(&mut d, 200);
    assert_eq!(d.wm.check_invariants(), Ok(()));
    assert!(d.wm.coordinator().workspace_of(n1).is_some(), "n1 should take over tile");
    assert!(d.wm.coordinator().workspace_of(n2).is_some(), "co-held sibling n2 should settle and tile");
    assert!(!d.wm.coordinator().tracked_windows().any(|(_, t)| matches!(t, Tracked::Tiling(Tile::Held { .. }))));

    // Also verify departing final release (settle_cycles == 1) settles any held tab cleanly.
    let mut d2 = Driver::new(WorldConfig::default());
    d2.world.apply(Op::WriteConfig("workspaces = 1\n[animations]\nenabled = false\n".into()));
    d2.world.apply(Op::GrantAccessibility);
    d2.world.apply(Op::LaunchApp(Some("com.example.dep".into())));
    d2.world.apply(Op::OpenWindow(0, Rect::new(50.0, 50.0, 600.0, 400.0)));
    d2.launch();
    settle_for(&mut d2, 600);
    let h2 = d2.world.window_ids_sorted()[0];
    let h2_frame = d2.wm.coordinator().windows().get(h2).expect("h2").frame;

    // Open a newcomer while AX times out so it stays Classifying while h2 minimizes and enters Departing.
    d2.world.apply(Op::Inject(gary_wm_core::sim::Fault::AppAx(0, gary_wm_core::sim::AxMode::TimesOut)));
    d2.world.apply(Op::OpenWindow(0, h2_frame));
    settle_for(&mut d2, 5);
    d2.world.apply(Op::Minimize(0, true));
    settle_for(&mut d2, 5);
    assert!(d2.wm.coordinator().departing_deadline(h2).is_some());

    // Wait past TAB_HANDOFF_SETTLE so h2 hits departing final release while invariants hold.
    d2.world.apply(Op::Inject(gary_wm_core::sim::Fault::AppAx(0, gary_wm_core::sim::AxMode::Responsive)));
    settle_for(&mut d2, 1500);
    assert_eq!(d2.wm.check_invariants(), Ok(()));
}

#[test]
fn relocate_window_cancelling_departing_tab_release_arms_refocus_fallback() {
    let mut d = Driver::new(WorldConfig::default());
    d.world.apply(Op::WriteConfig("workspaces = 2\n[animations]\nenabled = false\n".into()));
    d.world.apply(Op::GrantAccessibility);
    d.world.apply(Op::LaunchApp(Some("com.example.a".into())));
    d.world.apply(Op::LaunchApp(Some("com.example.b".into())));
    d.world.apply(Op::OpenWindow(0, Rect::new(50.0, 50.0, 500.0, 400.0)));
    d.world.apply(Op::OpenWindow(1, Rect::new(600.0, 50.0, 500.0, 400.0)));
    d.launch();
    settle_for(&mut d, 600);

    let ids = d.world.window_ids_sorted();
    let (w0, w1) = (ids[0], ids[1]);
    // Ensure w1 is focused first so a subsequent `focus left` actively claims w0 without
    // setting `ignored` on w0.
    let _ = d.command("focus right");
    settle_for(&mut d, 50);
    assert_eq!(WindowServer::focused_window(&d.world), Some(w1));

    // Open a newcomer from app 0 at w0's exact frame while app 0's AX times out so the newcomer
    // stays Classifying when w0 minimizes -> w0 enters Departing and FocusTracker enters WaitingTabRelease.
    let w0_frame = d.wm.coordinator().windows().get(w0).expect("w0").frame;
    d.world.apply(Op::Inject(gary_wm_core::sim::Fault::AppAx(0, gary_wm_core::sim::AxMode::TimesOut)));
    d.world.apply(Op::OpenWindow(0, w0_frame));
    settle_for(&mut d, 5);
    // Re-activate w1 (tiled on the right) so `focus left` actively claims w0 right before minimize.
    d.world.apply(Op::ActivateApp(1));
    settle_for(&mut d, 5);
    let focus_cmd = d.command("focus left");
    assert!(d.reply(focus_cmd).is_some_and(Reply::is_ok), "focus reply={:?}", d.reply(focus_cmd));
    d.world.apply(Op::Minimize(0, true));
    settle_for(&mut d, 5);
    assert!(
        d.wm.coordinator().departing_deadline(w0).is_some(),
        "w0 should be Departing while same-frame newcomer is classifying"
    );

    // Relocate w0 to workspace 2 (Follow::Stay): cancels w0's TabRelease and must arm
    // TimerKind::RefocusCheck via check_release_fallback rather than stranding WaitingTabRelease.
    let from = d.effects.len();
    let id = d.command("move-window-to-workspace 2");
    assert!(d.reply(id).is_some_and(Reply::is_ok), "reply={:?}", d.reply(id));
    assert_eq!(d.wm.check_invariants(), Ok(()));
    assert!(
        d.effects[from..].iter().any(|e| matches!(
            e,
            Effect::Timer(TimerCommand::Arm { id: TimerId { kind: TimerKind::RefocusCheck, .. }, .. })
        )),
        "relocate_window cancelling TabRelease must arm RefocusCheck fallback timer"
    );

    // Let fallback timer fire and confirm focus lands on w1 with all invariants holding.
    d.world.apply(Op::Inject(gary_wm_core::sim::Fault::AppAx(0, gary_wm_core::sim::AxMode::Responsive)));
    settle_for(&mut d, 1500);
    assert_eq!(WindowServer::focused_window(&d.world), Some(w1));
    assert_eq!(d.wm.check_invariants(), Ok(()));
}

#[test]
fn theme_set_gary_color_resolves_live_updates_on_palette_reload_and_warns_on_missing() {
    let mut d = Driver::new(WorldConfig::default());
    d.world.apply(Op::GrantAccessibility);

    let mut cfg = Config::parse("[borders]\nwidth = 2\n").expect("cfg");
    cfg.gary_palette = GaryPalette::parse("accent = \"#123456\"\n");
    let mut info = d.world.launch_info();
    info.config = Ok(cfg.clone());
    d.input(Event::Launched(Box::new(info)));
    settle_for(&mut d, 400);

    let id = d.command("theme set active-color gary:accent/0.67");
    settle_for(&mut d, 100);
    assert_eq!(d.reply(id), Some(&Reply::Ok(String::new())));
    let expected_1 = Color { alpha: 0.67, ..Color::from_hex("#123456").unwrap() };
    assert_eq!(d.wm.look().active_color, expected_1);

    // Updating gary_palette via ConfigChanged re-resolves the live override immediately.
    let mut cfg2 = cfg;
    cfg2.gary_palette = GaryPalette::parse("accent = \"#abcdef\"\n");
    d.input(Event::ConfigChanged(Box::new(Ok(cfg2))));
    settle_for(&mut d, 100);
    let expected_2 = Color { alpha: 0.67, ..Color::from_hex("#abcdef").unwrap() };
    assert_eq!(d.wm.look().active_color, expected_2);

    // Missing gary:<key> falls back to system accent and emits a warning.
    let logs_before = d.logs.len();
    let id = d.command("theme set inactive-color gary:nonexistent");
    settle_for(&mut d, 100);
    assert_eq!(d.reply(id), Some(&Reply::Ok(String::new())));
    assert_eq!(d.wm.look().inactive_color, d.world.appearance().accent);
    assert!(
        d.logs[logs_before..].iter().any(|l| l.level == Level::Warning && l.message.contains("nonexistent")),
        "expected warning for missing gary palette key, logs: {:?}",
        &d.logs[logs_before..]
    );
    assert_eq!(d.wm.check_invariants(), Ok(()));
}

#[test]
fn swipe_recognizer_single_arm_timer_avoids_per_frame_churn() {
    let mut d = Driver::new(WorldConfig::default());
    d.world.apply(Op::WriteConfig("workspaces = 3\n[animations]\nenabled = false\n[swipe]\nenabled = true\n".into()));
    d.world.apply(Op::GrantAccessibility);
    d.launch();
    settle_for(&mut d, 400);

    let device = SwipeDeviceId(7);
    let ids = [SwipeTouchId(1), SwipeTouchId(2), SwipeTouchId(3)];
    let from = d.effects.len();

    // Send 20 frames at 120Hz (8ms each = 160ms total, under 250ms timeout).
    for step in 0..20 {
        d.world.advance(Duration::from_millis(8));
        let touches = ids
            .iter()
            .enumerate()
            .map(|(i, &id)| SwipeTouch {
                id,
                x: 0.50 + f64::from(step) * 0.001,
                y: 0.50 + (i as f64) * 0.02,
                phase: SwipeTouchPhase::Active,
                resting: false,
            })
            .collect();
        d.input(Event::SwipeFrame { device, touches });
        assert_eq!(d.wm.check_invariants(), Ok(()));
    }

    let arms = d.effects[from..]
        .iter()
        .filter(|e| {
            matches!(e, Effect::Timer(TimerCommand::Arm { id: TimerId { kind: TimerKind::SwipeTimeout, .. }, .. }))
        })
        .count();
    let cancels = d.effects[from..]
        .iter()
        .filter(|e| matches!(e, Effect::Timer(TimerCommand::Cancel(TimerId { kind: TimerKind::SwipeTimeout, .. }))))
        .count();
    assert_eq!(arms, 1, "20 frames under 250ms must arm SwipeTimeout exactly once");
    assert_eq!(cancels, 0, "20 frames under 250ms must never cancel/re-arm SwipeTimeout");

    // Lifting all touches cancels the single armed timer cleanly.
    let lift_from = d.effects.len();
    d.world.advance(Duration::from_millis(8));
    let ended = ids
        .iter()
        .map(|&id| SwipeTouch { id, x: 0.52, y: 0.50, phase: SwipeTouchPhase::Ended, resting: false })
        .collect();
    d.input(Event::SwipeFrame { device, touches: ended });
    let lift_cancels = d.effects[lift_from..]
        .iter()
        .filter(|e| matches!(e, Effect::Timer(TimerCommand::Cancel(TimerId { kind: TimerKind::SwipeTimeout, .. }))))
        .count();
    assert_eq!(lift_cancels, 1);
    assert_eq!(d.wm.check_invariants(), Ok(()));
}
