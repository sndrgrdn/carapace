#![cfg(test)]
use gary_wm_config::WorkspaceNumber;
use gary_wm_core::effect::Reply;
use gary_wm_core::parking::{self, ParkState};
use gary_wm_core::ports::{Displays, WindowServer};
use gary_wm_core::sim::{AxMode, Driver, Fault, Op, WorldConfig};
use gary_wm_types::{Rect, WindowId};
use std::time::Duration;

const A: Rect = Rect::new(100.0, 80.0, 600.0, 420.0);
const B: Rect = Rect::new(240.0, 140.0, 520.0, 380.0);
const MAIN: Rect = Rect::new(0.0, 0.0, 1512.0, 982.0);
const SIDE: Rect = Rect::new(1512.0, 0.0, 1920.0, 1080.0);

fn settle(d: &mut Driver, ms: u64) {
    let until = d.world.now.saturating_add(Duration::from_millis(ms));
    while d.world.now < until && d.deliver() {
        assert_eq!(d.wm.check_invariants(), Ok(()));
    }
    if d.world.now < until {
        d.world.apply(Op::Advance(until.saturating_since(d.world.now)));
        d.run(200);
    }
    assert_eq!(d.wm.check_invariants(), Ok(()));
}

fn started(displays: Vec<Rect>, cfg: &str) -> Driver {
    let mut d = Driver::new(WorldConfig { displays, ..WorldConfig::default() });
    d.world.apply(Op::WriteConfig(cfg.into()));
    d.launch();
    settle(&mut d, 1000);
    d
}

fn open_app_win(d: &mut Driver, app_idx: usize, r: Rect) -> WindowId {
    d.world.apply(Op::OpenWindow(app_idx, r));
    let id = d.world.window_ids().unwrap().into_iter().max().unwrap();
    settle(d, 500);
    id
}

fn frame(d: &Driver, id: WindowId) -> Rect {
    d.world.window(id).unwrap().unwrap().frame
}

#[test]
fn rapid_switch_during_restoring_preserves_target_frame() {
    let mut d = started(vec![MAIN], "workspaces = 3\n[animations]\nenabled = false\n");
    d.world.apply(Op::LaunchApp(Some("com.example.float".into())));
    let w = open_app_win(&mut d, 0, A);
    let flt = d.command(&format!("layout floating --window-id {w}"));
    assert!(matches!(d.reply(flt), Some(Reply::Ok(_))));
    settle(&mut d, 500);
    let orig = frame(&d, w);

    // Park w on workspace 2.
    let mv = d.command(&format!("move-window-to-workspace 2 --window-id {w}"));
    assert!(matches!(d.reply(mv), Some(Reply::Ok(_))));
    settle(&mut d, 500);

    // Switch to 2 (enters Restoring { target: orig }) and immediately switch back to 1 BEFORE frame write completes.
    let sw2 = d.command("workspace 2");
    assert_eq!(d.reply(sw2), Some(&Reply::Ok("workspace 2".into())));
    assert!(
        matches!(d.wm.park_table().state(w), Some(ParkState::Restoring { target, .. }) if target.is_close(orig, 2.0))
    );
    let sw1 = d.command("workspace 1");
    assert_eq!(d.reply(sw1), Some(&Reply::Ok("workspace 1".into())));
    settle(&mut d, 500);

    // Returning to workspace 2 must restore orig, NOT off-screen coordinates.
    let sw2_again = d.command("workspace 2");
    assert_eq!(d.reply(sw2_again), Some(&Reply::Ok("workspace 2".into())));
    settle(&mut d, 500);
    assert!(frame(&d, w).is_close(orig, 2.0), "expected {orig:?}, got {:?}", frame(&d, w));
}

#[test]
fn cross_display_floating_move_to_hidden_workspace_preserves_shifted_frame() {
    let cfg =
        "workspaces = 4\n[animations]\nenabled = false\n[workspace-to-display]\n3 = 'secondary'\n4 = 'secondary'\n";
    let mut d = started(vec![MAIN, SIDE], cfg);
    d.world.apply(Op::LaunchApp(Some("com.example.float".into())));
    let w = open_app_win(&mut d, 0, A);
    let flt = d.command(&format!("layout floating --window-id {w}"));
    assert!(matches!(d.reply(flt), Some(Reply::Ok(_))));
    settle(&mut d, 500);

    // Workspace 4 is hidden on SIDE (workspace 3 is active on SIDE).
    let mv = d.command(&format!("move-window-to-workspace 4 --window-id {w}"));
    assert!(matches!(d.reply(mv), Some(Reply::Ok(_))));
    settle(&mut d, 500);

    let displays = d.world.displays().unwrap();
    let main = displays.iter().find(|x| x.main).unwrap();
    let side = displays.iter().find(|x| !x.main).unwrap();
    let planned = parking::plan_park(A.size, main, &displays);
    assert!(parking::is_parked_at(frame(&d, w), &planned, main));

    // Showing workspace 4 on SIDE unparks w onto SIDE (shifted from MAIN), not back onto MAIN.
    let sw4 = d.command("workspace 4");
    assert_eq!(d.reply(sw4), Some(&Reply::Ok("workspace 4".into())));
    settle(&mut d, 500);
    assert!(side.frame.contains_rect(frame(&d, w)), "expected frame on SIDE {side:?}, got {:?}", frame(&d, w));
}

#[test]
fn enable_off_after_display_disconnect_unparks_parked_windows_on_connected_display() {
    let cfg =
        "workspaces = 4\n[animations]\nenabled = false\n[workspace-to-display]\n3 = 'secondary'\n4 = 'secondary'\n";
    let mut d = started(vec![MAIN, SIDE], cfg);
    d.world.apply(Op::LaunchApp(Some("com.example.side".into())));
    let on_side = Rect::new(SIDE.min_x() + 120.0, SIDE.min_y() + 100.0, 500.0, 400.0);
    let w = open_app_win(&mut d, 0, on_side);
    // Float and move to workspace 4 (hidden on SIDE), so its journaled original frame is on SIDE.
    let flt = d.command(&format!("layout floating --window-id {w}"));
    assert!(matches!(d.reply(flt), Some(Reply::Ok(_))));
    settle(&mut d, 500);
    let mv = d.command(&format!("move-window-to-workspace 4 --window-id {w}"));
    assert!(matches!(d.reply(mv), Some(Reply::Ok(_))));
    settle(&mut d, 500);

    // Disconnect SIDE while w is parked; then disable Gary WM.
    d.world.apply(Op::DisconnectDisplay(1));
    settle(&mut d, 500);
    let off = d.command("enable off");
    settle(&mut d, 3000);
    assert_eq!(d.reply(off), Some(&Reply::Ok("disabled".into())));

    let main = d.world.displays().unwrap().into_iter().find(|x| x.main).unwrap();
    let got = frame(&d, w);
    assert!(main.visible_area.contains_rect(got), "parked window stayed stranded off-screen: {got:?}");
}

#[test]
fn close_focused_window_with_parked_same_app_sibling_repairs_focus_to_visible_successor() {
    let mut d = started(vec![MAIN], "workspaces = 3\n[animations]\nenabled = false\n");
    d.world.apply(Op::LaunchApp(Some("com.example.shared".into())));
    d.world.apply(Op::LaunchApp(Some("com.example.other".into())));
    let parked_sibling = open_app_win(&mut d, 0, A);
    let visible_other = open_app_win(&mut d, 1, B);
    let active_sibling = open_app_win(&mut d, 0, Rect::new(300.0, 160.0, 500.0, 360.0));

    // Park the first window of app 0 on workspace 2.
    let mv = d.command(&format!("move-window-to-workspace 2 --window-id {parked_sibling}"));
    assert!(matches!(d.reply(mv), Some(Reply::Ok(_))));
    settle(&mut d, 500);

    // active_sibling is focused on workspace 1; closing it causes macOS/sim to hand key focus to
    // parked_sibling (same app, hidden workspace 2), and FocusTracker Repair::allows must repair
    // focus to visible_other on workspace 1.
    assert_eq!(d.world.focused_window(), Some(active_sibling));
    d.world.apply(Op::CloseWindow(2));
    settle(&mut d, 500);
    assert_eq!(d.world.focused_window(), Some(visible_other));
}

#[test]
fn move_window_follow_on_hidden_workspace_and_default_tiling_false_unpark() {
    // Part A: --follow when window is already on a hidden workspace switches and focuses it.
    let mut d = started(vec![MAIN], "workspaces = 3\n[animations]\nenabled = false\n");
    d.world.apply(Op::LaunchApp(Some("com.example.a".into())));
    let w = open_app_win(&mut d, 0, A);
    let mv = d.command(&format!("move-window-to-workspace 2 --window-id {w}"));
    assert!(matches!(d.reply(mv), Some(Reply::Ok(_))));
    settle(&mut d, 500);
    assert_eq!(d.wm.virtual_workspaces().focused_workspace(), WorkspaceNumber::new(1));

    let flw = d.command(&format!("move-window-to-workspace 2 --window-id {w} --follow"));
    assert!(matches!(d.reply(flw), Some(Reply::Ok(_))));
    settle(&mut d, 500);
    assert_eq!(d.wm.virtual_workspaces().focused_workspace(), WorkspaceNumber::new(2));
    assert_eq!(d.world.focused_window(), Some(w));

    // Part B: default-tiling = false moves and unparks untiled windows cleanly.
    let mut d2 = started(vec![MAIN], "workspaces = 3\ndefault-tiling = false\n[animations]\nenabled = false\n");
    d2.world.apply(Op::LaunchApp(Some("com.example.b".into())));
    let w2 = open_app_win(&mut d2, 0, A);
    let orig = frame(&d2, w2);
    let mv_hide = d2.command(&format!("move-window-to-workspace 2 --window-id {w2}"));
    assert!(matches!(d2.reply(mv_hide), Some(Reply::Ok(_))));
    settle(&mut d2, 500);
    let displays = d2.world.displays().unwrap();
    let planned = parking::plan_park(orig.size, &displays[0], &displays);
    assert!(parking::is_parked_at(frame(&d2, w2), &planned, &displays[0]));

    let mv_back = d2.command(&format!("move-window-to-workspace 1 --window-id {w2}"));
    assert!(matches!(d2.reply(mv_back), Some(Reply::Ok(_))));
    settle(&mut d2, 500);
    assert!(frame(&d2, w2).is_close(orig, 2.0), "untiled window failed to unpark: {:?}", frame(&d2, w2));
}

#[test]
fn shrinking_workspaces_unparks_migrated_floating_window_on_visible_workspace() {
    let mut d = started(vec![MAIN], "workspaces = 3\n[animations]\nenabled = false\n");
    d.world.apply(Op::LaunchApp(Some("com.example.float".into())));
    let w = open_app_win(&mut d, 0, A);
    let flt = d.command(&format!("layout floating --window-id {w}"));
    assert!(matches!(d.reply(flt), Some(Reply::Ok(_))));
    settle(&mut d, 500);
    let orig = frame(&d, w);

    // Park floating window on workspace 3 while workspace 1 is visible.
    let mv = d.command(&format!("move-window-to-workspace 3 --window-id {w}"));
    assert!(matches!(d.reply(mv), Some(Reply::Ok(_))));
    settle(&mut d, 500);
    let displays = d.world.displays().unwrap();
    let planned = parking::plan_park(orig.size, &displays[0], &displays);
    assert!(parking::is_parked_at(frame(&d, w), &planned, &displays[0]));

    // Shrink workspaces to 1 -> workspace 3 migrates to workspace 1 (already visible) and unparks w.
    d.world.apply(Op::WriteConfig("workspaces = 1\n[animations]\nenabled = false\n".into()));
    settle(&mut d, 1000);
    assert_eq!(d.wm.virtual_workspaces().workspace_of(w), WorkspaceNumber::new(1));
    assert!(frame(&d, w).is_close(orig, 2.0), "migrated floating window stayed parked: {:?}", frame(&d, w));
}

#[test]
fn native_fullscreen_window_excluded_from_targeting_queries_and_parking() {
    let mut d = started(vec![MAIN], "workspaces = 3\n[animations]\nenabled = false\n");
    d.world.apply(Op::LaunchApp(Some("com.example.fs".into())));
    let w = open_app_win(&mut d, 0, A);

    d.world.apply(Op::Fullscreen(0, true));
    settle(&mut d, 500);

    // --window-id targeting rejects the native fullscreen window.
    let mv = d.command(&format!("move-window-to-workspace 2 --window-id {w}"));
    assert!(matches!(d.reply(mv), Some(Reply::Error(_))));
    let lay = d.command(&format!("layout floating --window-id {w}"));
    assert!(matches!(d.reply(lay), Some(Reply::Error(_))));

    // list-workspaces --empty yes includes workspace 1 because native fullscreen window is excluded from occupancy.
    let empty = d.command("list-workspaces --empty");
    assert_eq!(d.reply(empty), Some(&Reply::Ok("1\n2\n3".into())));

    // list-windows --workspace 1 excludes the native fullscreen window, while --all lists it with fullscreen layout.
    let ws1 = d.command("list-windows --workspace 1 --format '%{window-id}'");
    assert_eq!(d.reply(ws1), Some(&Reply::Ok(String::new())));
    let all = d.command("list-windows --all --format '%{window-id}|%{workspace}|%{window-is-fullscreen}'");
    assert_eq!(d.reply(all), Some(&Reply::Ok(format!("{w}||true"))));

    // Native fullscreen window is never parked.
    assert!(d.wm.park_table().state(w).is_none());
}

#[test]
fn dropped_mission_control_close_recovers_on_tiler_scan() {
    let mut d = started(vec![MAIN], "workspaces = 2\n[animations]\nenabled = false\n");
    d.world.apply(Op::LaunchApp(Some("com.example.mc".into())));
    let w1 = open_app_win(&mut d, 0, A);

    d.world.apply(Op::MissionControl(true));
    settle(&mut d, 300);
    assert!(d.wm.coordinator().overview_active());

    let w2 = open_app_win(&mut d, 0, B);
    d.world.apply(Op::Inject(Fault::DropNextNotification));
    d.world.apply(Op::MissionControl(false));
    settle(&mut d, 400);
    assert!(d.wm.coordinator().overview_active(), "dropped close leaves overview active until TilerScan");

    settle(&mut d, 6000);
    assert!(!d.wm.coordinator().overview_active(), "TilerScan drift reconcile must close wedged overview");
    let ws1 = WorkspaceNumber::new(1).unwrap();
    let expected = &d.wm.coordinator().workspace(ws1).unwrap().layout_arc().frames;
    assert!(frame(&d, w1).is_close(expected[&w1], 2.0));
    assert!(frame(&d, w2).is_close(expected[&w2], 2.0));
}

#[test]
fn stalled_restore_checks_live_frame_not_stale_cache_after_dropped_park_move() {
    let mut d = started(vec![MAIN], "workspaces = 3\n[animations]\nenabled = true\n");
    d.world.apply(Op::LaunchApp(Some("com.example.a".into())));
    d.world.apply(Op::LaunchApp(Some("com.example.b".into())));
    let w0 = open_app_win(&mut d, 0, A);
    let w1 = open_app_win(&mut d, 1, B);

    let _ = d.command(&format!("move-window-to-workspace --window-id {w0} 2"));
    settle(&mut d, 500);

    // Park w1 onto workspace 3 while dropping its SkyLight WindowMove notification.
    d.world.apply(Op::Inject(Fault::DropNextNotification));
    let _ = d.command("workspace 3");
    settle(&mut d, 600);
    assert!(d.wm.park_table().is_parked_or_settling(w1));

    // Stall app 1 AX so switching back to workspace 1 enters RestoreStalled.
    d.world.apply(Op::Inject(Fault::AppAx(1, AxMode::TimesOut)));
    let _ = d.command("workspace 1");
    settle(&mut d, 5000);
    assert!(matches!(d.wm.park_table().state(w1), Some(ParkState::RestoreStalled { .. })));

    // App 1 recovers; TilerScan must probe live WindowServer frame and restore w1 onto ws 1.
    d.world.apply(Op::Inject(Fault::AppAx(1, AxMode::Responsive)));
    settle(&mut d, 6000);
    let ws1 = WorkspaceNumber::new(1).unwrap();
    let expected = d.wm.coordinator().workspace(ws1).unwrap().layout_arc().frames[&w1];
    assert!(d.wm.park_table().state(w1).is_none());
    assert!(
        frame(&d, w1).is_close(expected, 2.5),
        "w1 stayed stranded: live={:?} expected={expected:?}",
        frame(&d, w1)
    );
}

#[test]
fn dropped_unminimize_on_hidden_workspace_reconciles_and_parks_on_tiler_scan() {
    let mut d = started(vec![MAIN], "workspaces = 2\n[animations]\nenabled = false\n");
    d.world.apply(Op::LaunchApp(Some("com.example.a".into())));
    d.world.apply(Op::LaunchApp(Some("com.example.b".into())));
    let w0 = open_app_win(&mut d, 0, A);
    let w1 = open_app_win(&mut d, 1, B);

    d.world.apply(Op::Minimize(0, true));
    settle(&mut d, 400);
    let _ = d.command(&format!("move-window-to-workspace --window-id {w1} --follow 2"));
    settle(&mut d, 400);

    // Unminimize w0 on hidden workspace 1 while dropping its SkyLight notification.
    d.world.apply(Op::Inject(Fault::DropNextNotification));
    d.world.apply(Op::Minimize(0, false));
    settle(&mut d, 400);

    // Periodic TilerScan drift reconciliation detects w0 and parks it off-screen.
    settle(&mut d, 6000);
    assert!(d.wm.park_table().is_parked_or_settling(w0), "hidden unminimized w0 must be parked");
}
