#![cfg(test)]
use gary_wm_core::coordinator::{Tile, Tracked};
use gary_wm_core::effect::{Effect, LinkCommand, Reply};
use gary_wm_core::event::{CommandOrigin, Event, TerminateCause};
use gary_wm_core::lifecycle::{Enablement, Lifecycle};
use gary_wm_core::model::DockSettings;
use gary_wm_core::parking;
use gary_wm_core::ports::{Apps, Displays, FrameRequest, Request, WindowServer};
use gary_wm_core::root::BusyOwner;
use gary_wm_core::sim::{AxMode, Driver, Fault, Item, Op, World, WorldConfig};
use gary_wm_core::timer::{TimerId, TimerKind};
use gary_wm_types::{Pid, Rect, WindowId};
use std::time::Duration;

const A: Rect = Rect::new(100.0, 100.0, 400.0, 300.0);
const B: Rect = Rect::new(300.0, 200.0, 500.0, 400.0);
fn quiet() -> WorldConfig {
    WorldConfig { dock: DockSettings { auto_swoosh: false, ..DockSettings::default() }, ..WorldConfig::default() }
}
fn settle(d: &mut Driver, ms: u64) {
    let until = d.world.now.saturating_add(Duration::from_millis(ms));
    while d.world.now < until && d.deliver() {
        assert_eq!(d.wm.check_invariants(), Ok(()));
    }
}
fn started(config: &str) -> Driver {
    let mut d = Driver::new(quiet());
    if !config.is_empty() {
        d.world.apply(Op::WriteConfig(config.into()));
    }
    d.launch();
    settle(&mut d, 3000);
    assert_eq!(d.wm.lifecycle(), Lifecycle::Running);
    d
}
fn open(d: &mut Driver, frames: &[Rect]) -> Vec<WindowId> {
    for (i, &f) in frames.iter().enumerate() {
        d.world.apply(Op::LaunchApp(Some(format!("com.example.app{i}"))));
        d.world.apply(Op::OpenWindow(i, f));
    }
    settle(d, 3000);
    d.wm.coordinator().windows().ids().collect()
}
fn frame(d: &Driver, id: WindowId) -> Rect {
    d.world.window(id).ok().flatten().unwrap().frame
}

#[test]
fn speedups_reload_list_windows_and_layout_toggle() {
    let mut d = started("[borders]\nwidth = 3\n[hooks]\ntheme-changed = 'exec-and-forget echo'\n");
    let ids = open(&mut d, &[A, B]);
    let from = d.effects.len();
    let id = d.command("reload-config");
    settle(&mut d, 1000);
    assert_eq!(d.reply(id), Some(&Reply::Ok("reloaded /Users/sim/.config/gary/wm.toml".into())));
    assert!(!d.effects[from..].iter().any(|e| matches!(
        e,
        Effect::LoginItem(_) | Effect::Notice(_) | Effect::Request(Request::Frames(_) | Request::Border(_))
    )));
    let from = d.effects.len();
    d.world.apply(Op::WriteConfig("start-at-login = false\n[borders]\nwidth = 3\n".into()));
    settle(&mut d, 1000);
    assert!(d.effects[from..].contains(&Effect::LoginItem(false)));
    d.world.app_calls.set(0);
    let list = d.command("list-windows --format '%{window-id}'");
    assert_eq!(d.reply(list), Some(&Reply::Ok(ids.iter().map(ToString::to_string).collect::<Vec<_>>().join("\n"))));
    assert_eq!(d.world.app_calls.get(), 0);
    let full = d.command("list-windows --focused --format '%{window-id}|%{app-name}|%{app-bundle-id}|%{workspace}'");
    assert_eq!(d.reply(full), Some(&Reply::Ok(format!("{}|app1|com.example.app1|1", ids[1]))));
    d.world.displays_calls.set(0);
    for line in ["layout accordion", "layout tiles"] {
        let id = d.command(line);
        assert!(matches!(d.reply(id), Some(Reply::Ok(_))));
    }
    assert_eq!(d.world.displays_calls.get(), 0);
}

#[test]
fn mission_control_does_not_wedge_workspace_switching() {
    let mut d = started("workspaces = 3\n");
    let ids = open(&mut d, &[A, B]);
    let app1_pid = d.world.window(ids[1]).unwrap().unwrap().pid;

    let mv = d.command("move-window-to-workspace 2");
    settle(&mut d, 1000);
    assert!(matches!(d.reply(mv), Some(Reply::Ok(_))));
    let focused_ws = |d: &mut Driver| {
        let q = d.command("list-workspaces --focused");
        d.reply(q).cloned()
    };
    assert_eq!(focused_ws(&mut d), Some(Reply::Ok("1".into())));

    d.world.apply(Op::MissionControl(true));
    settle(&mut d, 50);
    assert!(d.wm.coordinator().overview_active());

    d.input(Event::AppActivated(app1_pid));
    settle(&mut d, 500);
    assert_eq!(focused_ws(&mut d), Some(Reply::Ok("1".into())), "activation during Mission Control must not switch");

    let ws2_blocked = d.command("workspace 2");
    settle(&mut d, 100);
    assert!(matches!(d.reply(ws2_blocked), Some(Reply::Error(_))));
    assert_eq!(focused_ws(&mut d), Some(Reply::Ok("1".into())), "workspace switch during Mission Control must refuse");

    d.world.apply(Op::MissionControl(false));
    settle(&mut d, 400);
    assert!(!d.wm.coordinator().overview_active());

    d.input(Event::AppActivated(app1_pid));
    d.world.apply(Op::MissionControl(true));
    settle(&mut d, 50);
    d.world.apply(Op::MissionControl(false));
    settle(&mut d, 400);
    assert_eq!(
        focused_ws(&mut d),
        Some(Reply::Ok("1".into())),
        "pending grace armed before Mission Control must be cleared on overview entry"
    );

    let ws2 = d.command("workspace 2");
    settle(&mut d, 1000);
    assert!(matches!(d.reply(ws2), Some(Reply::Ok(_))));
    assert_eq!(focused_ws(&mut d), Some(Reply::Ok("2".into())));
}

#[test]
fn immediate_glide_first_step_and_watchdog_forget_finish() {
    let mut d = started("[animations]\nenabled = true\nduration-ms = 150\n");
    let _ids = open(&mut d, &[A, B]);

    let from = d.effects.len();
    let _r = d.command("resize width +200");
    assert!(
        d.effects[from..].iter().any(|e| matches!(e, Effect::Request(Request::Frames(FrameRequest::Step { .. })))),
        "starting a glide from rest must emit the first step immediately before DisplayFrame"
    );

    let same_ts = d.effects.len();
    d.input(Event::DisplayFrame { timestamp: d.world.now, duration: Duration::from_millis(16) });
    assert!(
        !d.effects[same_ts..].iter().any(|e| matches!(e, Effect::Request(Request::Frames(FrameRequest::Step { .. })))),
        "a tick at the same timestamp must not double-step"
    );

    d.world.advance(Duration::from_millis(8));
    let next_ts = d.effects.len();
    d.input(Event::DisplayFrame { timestamp: d.world.now, duration: Duration::from_millis(16) });
    assert!(
        d.effects[next_ts..].iter().any(|e| matches!(e, Effect::Request(Request::Frames(FrameRequest::Step { .. }))))
    );
    settle(&mut d, 2000);

    let _r2 = d.command("resize width -150");
    d.world.apply(Op::CloseWindow(0));
    d.world.apply(Op::CloseWindow(0));
    for _ in 0..8 {
        if d.world.outbox.iter().any(|p| p.due <= d.world.now.saturating_add(Duration::from_millis(5))) {
            let _ = d.deliver();
        }
        if d.wm.coordinator().windows().is_empty() {
            break;
        }
    }
    let from = d.effects.len();
    d.input(Event::ScreenParametersChanged);
    let _ = from;
    settle(&mut d, 2000);
    assert_eq!(d.wm.check_invariants(), Ok(()));
    assert!(
        !d.world.outbox.iter().any(|p| {
            matches!(p.item, Item::Event(Event::Timer(TimerId { kind: TimerKind::AnimatorWatchdog, .. })))
        })
    );

    let _ids2 = open(&mut d, &[A, B]);
    let _r3 = d.command("resize width +200");
    d.world.apply(Op::CloseWindow(0));
    d.world.apply(Op::CloseWindow(0));
    while let Some(next) = d
        .world
        .outbox
        .iter()
        .filter(|p| !matches!(p.item, Item::Event(Event::Timer(TimerId { kind: TimerKind::AnimatorWatchdog, .. }))))
        .map(|p| p.due)
        .min()
    {
        if next > d.world.now {
            d.world.advance(next.saturating_since(d.world.now));
        }
        match d.world.deliver_next() {
            Some(i) => {
                d.step(i);
            }
            None if d.wm.coordinator().windows().ids().count() == 0 => break,
            None => {}
        }
        if d.wm.coordinator().windows().ids().count() == 0 {
            break;
        }
    }
    if let Some(tok) = d.world.outbox.iter().find_map(|p| match p.item {
        Item::Event(Event::Timer(TimerId { kind: TimerKind::AnimatorWatchdog, token })) => Some(token),
        _ => None,
    }) {
        d.world.advance(Duration::from_secs(3));
        let from = d.effects.len();
        d.input(Event::Timer(TimerId { kind: TimerKind::AnimatorWatchdog, token: tok }));
        assert!(d.effects[from..].contains(&Effect::DisplayLink(LinkCommand::Drop)));
    }
    settle(&mut d, 2000);
    assert!(
        !d.world.outbox.iter().any(|p| {
            matches!(p.item, Item::Event(Event::Timer(TimerId { kind: TimerKind::AnimatorWatchdog, .. })))
        })
    );
}

#[test]
fn plain_tile_focus_skips_pass_while_accordion_runs_and_tabs_settle_on_host_departure() {
    let mut d = started("workspaces = 2\n[animations]\nenabled = false\n");
    let _ids = open(&mut d, &[A, B]);

    let from = d.effects.len();
    let f = d.command("focus left");
    settle(&mut d, 1000);
    assert!(matches!(d.reply(f), Some(Reply::Ok(_))));
    assert!(
        !d.effects[from..]
            .iter()
            .any(|e| matches!(e, Effect::Request(Request::Frames(FrameRequest::Apply(_) | FrameRequest::Step { .. }))))
    );

    let acc = d.command("layout accordion");
    settle(&mut d, 1000);
    assert!(matches!(d.reply(acc), Some(Reply::Ok(_))));
    let from = d.effects.len();
    let f2 = d.command("focus right");
    settle(&mut d, 1000);
    assert!(matches!(d.reply(f2), Some(Reply::Ok(_))));
    assert!(
        d.effects[from..]
            .iter()
            .any(|e| matches!(e, Effect::Request(Request::Frames(FrameRequest::Apply(_) | FrameRequest::Step { .. }))))
    );

    let mut dt = started("workspaces = 2\n[animations]\nenabled = false\n");
    dt.world.apply(Op::LaunchApp(Some("com.example.tabs".into())));
    dt.world.apply(Op::OpenWindow(0, A));
    settle(&mut dt, 2000);
    let host = dt.wm.coordinator().windows().ids().next().unwrap();
    let host_frame = frame(&dt, host);
    let host_ws = dt.wm.coordinator().workspace_of(host).unwrap();

    let before_hold = dt.world.now;
    dt.world.apply(Op::OpenWindow(0, host_frame));
    while dt.world.now < before_hold.saturating_add(Duration::from_millis(100)) && dt.deliver() {
        if dt
            .wm
            .coordinator()
            .tracked_windows()
            .any(|(id, t)| id != host && matches!(t, Tracked::Tiling(Tile::Held { .. })))
        {
            break;
        }
    }
    let newcomer = dt.wm.coordinator().windows().ids().find(|&w| w != host).unwrap();
    let held_state: Vec<_> = dt.wm.coordinator().tracked_windows().collect();
    assert!(
        matches!(
            dt.wm.coordinator().tracked_windows().find(|&(id, _)| id == newcomer).map(|(_, t)| t),
            Some(Tracked::Tiling(Tile::Held { host: h, .. })) if *h == host
        ),
        "expected newcomer {newcomer} held for host {host}; tracked={held_state:?}"
    );

    let flt = dt.command(&format!("layout floating --window-id {host}"));
    assert!(matches!(dt.reply(flt), Some(Reply::Ok(_))));
    settle(&mut dt, 50);
    assert_eq!(dt.wm.coordinator().workspace_of(newcomer), Some(host_ws));

    let mut dhidden = started("workspaces = 2\n[animations]\nenabled = false\n");
    dhidden.world.apply(Op::LaunchApp(Some("com.example.tabs".into())));
    dhidden.world.apply(Op::OpenWindow(0, A));
    settle(&mut dhidden, 2000);
    let h2 = dhidden.wm.coordinator().windows().ids().next().unwrap();
    let hf2 = frame(&dhidden, h2);
    let before_hold2 = dhidden.world.now;
    dhidden.world.apply(Op::OpenWindow(0, hf2));
    while dhidden.world.now < before_hold2.saturating_add(Duration::from_millis(100)) && dhidden.deliver() {
        if dhidden
            .wm
            .coordinator()
            .tracked_windows()
            .any(|(id, t)| id != h2 && matches!(t, Tracked::Tiling(Tile::Held { .. })))
        {
            break;
        }
    }
    let n2 = dhidden.wm.coordinator().windows().ids().find(|&w| w != h2).unwrap();
    dhidden.world.apply(Op::Minimize(1, true));
    dhidden.world.apply(Op::CloseWindow(0));
    settle(&mut dhidden, 2000);
    assert!(dhidden.wm.coordinator().workspace_of(n2).is_none());
}

#[test]
fn tiling_borders_focus_workspaces_rules_disable_quit_and_recovery() {
    let mut d = started("[borders]\nwidth = 3\nactive-width = 6\n[bindings]\n");
    let ids = open(&mut d, &[A, B]);
    assert!(frame(&d, ids[0]) != A && frame(&d, ids[0]).intersection(frame(&d, ids[1])).is_empty());
    let widths = |d: &Driver| {
        let mut v: Vec<_> = d.world.borders.values().filter_map(|&(win, w)| Some((win, w?))).collect();
        v.sort_by_key(|(id, _)| *id);
        v
    };
    assert_eq!(widths(&d), vec![(ids[0], 3.0), (ids[1], 6.0)]);
    let focus = d.command("focus left");
    assert_eq!(d.reply(focus), Some(&Reply::Ok(format!("focused window {} app0", ids[0]))));
    settle(&mut d, 2000);
    assert_eq!(widths(&d), vec![(ids[0], 6.0), (ids[1], 3.0)]);
    let ws = d.command("list-workspaces --format '%{workspace}'");
    assert_eq!(d.reply(ws), Some(&Reply::Ok("1\n2\n3\n4\n5".into())));
    for target in ["workspace 3", "workspace 1"] {
        let c = d.command(target);
        assert_eq!(d.reply(c), Some(&Reply::Ok(target.into())));
        settle(&mut d, 2000);
    }
    let before_rot = (frame(&d, ids[0]), frame(&d, ids[1]));
    let c = d.command("rotate");
    assert_eq!(d.reply(c), Some(&Reply::Ok("rotate".into())));
    settle(&mut d, 2000);
    assert!(frame(&d, ids[0]).origin.y < frame(&d, ids[1]).origin.y);
    let c = d.command("rotate ccw");
    assert_eq!(d.reply(c), Some(&Reply::Ok("rotate ccw".into())));
    settle(&mut d, 2000);
    assert!(frame(&d, ids[0]).is_close(before_rot.0, 2.0) && frame(&d, ids[1]).is_close(before_rot.1, 2.0));
    assert!(d.effects.iter().any(|e| matches!(e, Effect::DisplayLink(LinkCommand::Stop | LinkCommand::Drop))));
    assert!(d.input(Event::DisplayFrame { timestamp: d.world.now, duration: Duration::from_millis(16) }).is_empty());
    let off = d.command("enable off");
    assert_eq!(d.wm.phase().owner(), Some(BusyOwner::Restore));
    settle(&mut d, 3000);
    assert_eq!((d.reply(off), d.wm.enablement()), (Some(&Reply::Ok("disabled".into())), Enablement::Disabled));
    assert!(frame(&d, ids[0]).is_close(A, 2.0));
    let on = d.command("enable on");
    settle(&mut d, 3000);
    assert_eq!(d.reply(on), Some(&Reply::Ok("enabled".into())));
    d.input(Event::TerminateRequested(TerminateCause::Quit));
    settle(&mut d, 3000);
    assert_eq!((d.exits, d.world.borders.len(), d.wm.lifecycle()), (1, 0, Lifecycle::Gone));
    let mut d = started("[[rules]]\napp-id = 'com.example.app0'\nrun = ['layout floating']\n");
    let ids = open(&mut d, &[A, B]);
    let tiled = |id| {
        d.wm.coordinator().tracked_windows().any(|(w, t)| w == id && matches!(t, Tracked::Tiling(Tile::Tiled { .. })))
    };
    assert!(!tiled(ids[0]) && tiled(ids[1]));
    let mut d = started("");
    let ids = open(&mut d, &[A, B]);
    let own = d.world.own_pid();
    let user: Vec<_> =
        ids.into_iter().filter(|&id| d.world.window(id).ok().flatten().is_some_and(|w| w.pid != own)).collect();
    d.world.apply(Op::Inject(Fault::AppAx(0, AxMode::Hangs)));
    let off = d.command("enable off");
    settle(&mut d, 10_000);
    assert_eq!(d.reply(off), Some(&Reply::Ok("disabled".into())));
    assert!(frame(&d, user[1]).is_close(B, 2.0));
    assert!(d.logs.iter().any(|l| l.message == "recovery: restored 1 of 2 windows, see the log for the rest"));
    let mut d = started("");
    let wid = open(&mut d, &[A])[0];
    let mut world = std::mem::replace(&mut d.world, World::new(quiet()));
    while world.deliver_next().is_some() {}
    world.own_pid = Pid::new(300).unwrap();
    let mut d = Driver::new(quiet());
    d.world = world;
    d.launch();
    settle(&mut d, 3000);
    assert_eq!(d.wm.recovery().recoverable(), 1);
    let rec = d.command("recover");
    settle(&mut d, 3000);
    assert_eq!(
        d.reply(rec),
        Some(&Reply::Ok("restored 1 of 1 windows; gary-wm is disabled, `gary-wm enable on` tiles again".into()))
    );
    assert!(frame(&d, wid).is_close(A, 2.0));
    let again = d.command("recover");
    settle(&mut d, 1000);
    assert_eq!(d.reply(again), Some(&Reply::Error("no windows from a previous session to restore".into())));
    let hook_rec = d.command_from(CommandOrigin::Hook, "recover");
    assert!(matches!(d.reply(hook_rec), Some(Reply::Error(_))));
    let mut d = Driver::new(WorldConfig::default());
    d.world.apply(Op::Inject(Fault::NoWindowServerEvents));
    d.launch();
    settle(&mut d, 2000);
    d.world.apply(Op::LaunchApp(Some("com.example.app0".into())));
    d.world.apply(Op::OpenWindow(0, A));
    d.world.apply(Op::Inject(Fault::AppAx(0, AxMode::DiesOnNextCall)));
    settle(&mut d, 5000);
    assert_eq!(d.wm.check_invariants(), Ok(()));
}

#[test]
fn virtual_workspace_show_before_hide_parking_fullscreen_and_restore() {
    let mut d = started("workspaces = 3\n[animations]\nenabled = false\n[borders]\nwidth = 3\n");
    let ids = open(&mut d, &[A, B]);
    let (w0, w1) = (ids[0], ids[1]);
    // Float w1 and move it to workspace 2 (hidden) -> should park off-screen.
    let flt = d.command(&format!("layout floating --window-id {w1}"));
    assert!(matches!(d.reply(flt), Some(Reply::Ok(_))));
    settle(&mut d, 500);
    let float_frame = frame(&d, w1);

    let mv = d.command(&format!("move-window-to-workspace 2 --window-id {w1}"));
    assert!(matches!(d.reply(mv), Some(Reply::Ok(_))));
    settle(&mut d, 500);
    let displays = d.world.displays().unwrap();
    let planned_w1 = parking::plan_park(float_frame.size, &displays[0], &displays);
    assert!(parking::is_parked_at(frame(&d, w1), &planned_w1, &displays[0]));

    // Switch to workspace 2 -> show-before-hide: w1 unparked to float_frame BEFORE w0 parked!
    let from = d.effects.len();
    let sw2 = d.command("workspace 2");
    assert_eq!(d.reply(sw2), Some(&Reply::Ok("workspace 2".into())));
    let applied_ids: Vec<WindowId> = d.effects[from..]
        .iter()
        .filter_map(|e| match e {
            Effect::Request(Request::Frames(FrameRequest::Apply(p))) => Some(p.jobs.iter().map(|j| j.id)),
            _ => None,
        })
        .flatten()
        .collect();
    let pos_show = applied_ids.iter().position(|&id| id == w1).expect("incoming w1 scheduled");
    let pos_park = applied_ids.iter().position(|&id| id == w0).expect("outgoing w0 scheduled");
    assert!(pos_show < pos_park, "show-before-hide violated: {applied_ids:?}");
    settle(&mut d, 500);
    assert!(frame(&d, w1).is_close(float_frame, 2.0), "floating window frame restored");
    let planned_w0 = parking::plan_park(frame(&d, w0).size, &displays[0], &displays);
    assert!(parking::is_parked_at(frame(&d, w0), &planned_w0, &displays[0]), "outgoing w0 parked");

    // Back-and-forth returns to workspace 1 and restores w0 tiled while parking w1.
    let baf = d.command("workspace-back-and-forth");
    assert_eq!(d.reply(baf), Some(&Reply::Ok("workspace 1".into())));
    settle(&mut d, 500);
    assert!(displays[0].visible_area.contains_rect(frame(&d, w0)));
    assert!(parking::is_parked_at(frame(&d, w1), &planned_w1, &displays[0]));

    // Native fullscreen suspends workspace switching.
    d.world.apply(Op::Fullscreen(0, true));
    settle(&mut d, 500);
    let blocked = d.command("workspace 2");
    assert!(matches!(d.reply(blocked), Some(Reply::Error(msg)) if msg.contains("fullscreen")));
    d.world.apply(Op::Fullscreen(0, false));
    settle(&mut d, 500);
    let ok_again = d.command("workspace 2");
    assert_eq!(d.reply(ok_again), Some(&Reply::Ok("workspace 2".into())));
    settle(&mut d, 500);

    // Disable restores BOTH visible w1 and parked w0 back to original frames A and B.
    let off = d.command("enable off");
    settle(&mut d, 3000);
    assert_eq!(d.reply(off), Some(&Reply::Ok("disabled".into())));
    assert!(frame(&d, w0).is_close(A, 2.0), "parked w0 restored to A on disable: {:?}", frame(&d, w0));
    assert!(frame(&d, w1).is_close(B, 2.0), "visible w1 restored to B on disable: {:?}", frame(&d, w1));
}

#[test]
fn parked_window_hides_border_and_rehomes_after_fight_back() {
    let mut d = started("workspaces = 3\n[animations]\nenabled = false\n[borders]\nwidth = 4\n");
    let ids = open(&mut d, &[A, B]);
    let (w0, w1) = (ids[0], ids[1]);
    let mv = d.command(&format!("move-window-to-workspace 2 --window-id {w1}"));
    assert!(matches!(d.reply(mv), Some(Reply::Ok(_))));
    settle(&mut d, 500);
    // Switch to workspace 2 so w0 (on workspace 1) is parked and w1 (on workspace 2) is visible.
    let sw2 = d.command("workspace 2");
    assert_eq!(d.reply(sw2), Some(&Reply::Ok("workspace 2".into())));
    settle(&mut d, 500);

    // Parked w0 must have its border hidden while visible w1 keeps its border.
    assert!(d.world.borders.values().any(|&(win, w)| win == w1 && w.is_some()));
    assert!(!d.world.borders.values().any(|&(win, w)| win == w0 && w.is_some()));

    settle(&mut d, 400);
    let displays = d.world.displays().unwrap();
    let planned_w0 = parking::plan_park(frame(&d, w0).size, &displays[0], &displays);
    assert!(parking::is_parked_at(frame(&d, w0), &planned_w0, &displays[0]));
    for strike in 0..3 {
        let on_screen =
            Rect::new(200.0 + f64::from(strike) * 20.0, 120.0, frame(&d, w0).size.width, frame(&d, w0).size.height);
        d.world.apply(Op::MoveWindow(0, on_screen));
        settle(&mut d, 500);
        if strike < 2 {
            assert_eq!(d.wm.virtual_workspaces().workspace_of(w0), gary_wm_config::WorkspaceNumber::new(1));
            assert!(parking::is_parked_at(frame(&d, w0), &planned_w0, &displays[0]));
        }
    }
    assert_eq!(d.wm.virtual_workspaces().workspace_of(w0), gary_wm_config::WorkspaceNumber::new(2));
    assert!(displays[0].visible_area.contains_rect(frame(&d, w0)));
}
