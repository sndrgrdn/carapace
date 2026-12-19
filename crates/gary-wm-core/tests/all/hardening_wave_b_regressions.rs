#![cfg(test)]

use gary_wm_config::WorkspaceNumber;
use gary_wm_core::coordinator::{Tile, Tracked};
use gary_wm_core::effect::{Effect, Reply};
use gary_wm_core::event::Event;
use gary_wm_core::ports::{Displays, FocusRequest, Request, WindowServer};
use gary_wm_core::sim::{AxMode, Driver, Fault, Op, WorldConfig};
use gary_wm_types::{Rect, WindowId};
use std::time::Duration;

const A: Rect = Rect::new(100.0, 100.0, 500.0, 350.0);
const B: Rect = Rect::new(220.0, 140.0, 500.0, 350.0);

fn ws(n: u64) -> WorkspaceNumber {
    WorkspaceNumber::new(n).unwrap()
}

fn settle(d: &mut Driver, ms: u64) {
    let end = d.world.now.saturating_add(Duration::from_millis(ms));
    for _ in 0..500 {
        let Some(due) = d.world.outbox.iter().map(|p| p.due).min() else { break };
        if due > end {
            break;
        }
        d.deliver();
    }
    if d.world.now < end {
        d.world.advance(end.saturating_since(d.world.now));
    }
    assert_eq!(d.wm.check_invariants(), Ok(()));
}

fn started(toml: &str) -> Driver {
    let mut d = Driver::new(WorldConfig::default());
    d.world.apply(Op::WriteConfig(toml.into()));
    d.launch();
    settle(&mut d, 500);
    d
}

fn frame(d: &Driver, w: WindowId) -> Rect {
    d.world.window(w).unwrap().unwrap().frame
}

fn cmd(d: &mut Driver, line: &str) -> Option<Reply> {
    let id = d.command(line);
    d.reply(id).cloned()
}

#[test]
fn released_tab_candidate_dropped_during_reclassification_clears_not_tabs() {
    let mut d = started("workspaces = 2\n[animations]\nenabled = false\n");
    d.world.apply(Op::LaunchApp(Some("com.example.tabs".into())));
    d.world.apply(Op::OpenWindow(0, A));
    settle(&mut d, 400);
    let host = d.world.window_ids_sorted()[0];
    let host_frame = frame(&d, host);

    // Open a second window on top of host -> enters Tile::Held.
    d.world.apply(Op::OpenWindow(0, host_frame));
    settle(&mut d, 100);
    let newcomer = d.world.window_ids_sorted().into_iter().find(|&w| w != host).unwrap();
    assert!(matches!(
        d.wm.coordinator().tracked_windows().find(|&(id, _)| id == newcomer).map(|(_, t)| t),
        Some(Tracked::Tiling(Tile::Held { host: h, .. })) if *h == host
    ));

    // Deliver events one by one until TabRelease fires and newcomer enters Classifying (with not_tabs set).
    let mut entered_classifying = false;
    for _ in 0..200 {
        if !d.deliver() {
            break;
        }
        if matches!(
            d.wm.coordinator().tracked_windows().find(|&(id, _)| id == newcomer).map(|(_, t)| t),
            Some(Tracked::Classifying { .. })
        ) {
            entered_classifying = true;
            break;
        }
    }
    assert!(entered_classifying, "newcomer must enter Classifying after TabRelease");

    // Disable tiling before the in-flight AX Classify completion arrives so coord_classified drops newcomer!
    let off = d.command("enable off");
    settle(&mut d, 500);
    assert!(matches!(d.reply(off), Some(Reply::Ok(_))));
    assert_eq!(d.wm.check_invariants(), Ok(()));
}

#[test]
fn zero_display_glitch_preserves_workspace_trees_and_restores_tiling_on_reconnect() {
    let mut d = started("workspaces = 3\n[animations]\nenabled = false\n");
    d.world.apply(Op::LaunchApp(Some("com.example.a".into())));
    d.world.apply(Op::OpenWindow(0, A));
    settle(&mut d, 300);
    d.world.apply(Op::LaunchApp(Some("com.example.b".into())));
    d.world.apply(Op::OpenWindow(1, B));
    settle(&mut d, 300);

    let wins = d.world.window_ids_sorted();
    assert_eq!(wins.len(), 2);
    let before_tree = d.wm.coordinator().workspace(ws(1)).unwrap().windows();
    assert_eq!(before_tree.len(), 2);

    // Transient 0-display KVM/clamshell glitch.
    d.world.displays_empty = true;
    d.input(Event::ScreenParametersChanged);
    settle(&mut d, 200);
    assert_eq!(d.wm.check_invariants(), Ok(()));
    assert_eq!(
        d.wm.coordinator().workspace(ws(1)).map(|t| t.windows()),
        Some(before_tree.clone()),
        "workspace split tree must survive transient 0-display glitch"
    );

    // Display reconnects: tiling resumes with intact tree and invariants clean.
    d.world.displays_empty = false;
    d.input(Event::ScreenParametersChanged);
    settle(&mut d, 400);
    assert_eq!(d.wm.check_invariants(), Ok(()));
    assert_eq!(d.wm.coordinator().workspace(ws(1)).unwrap().windows(), before_tree);
    assert_eq!(d.wm.coordinator().is_floating(wins[0]), Some(false));
    assert_eq!(d.wm.coordinator().is_floating(wins[1]), Some(false));
}

#[test]
fn held_tab_moved_away_reclassifies_and_applies_user_rules() {
    let cfg = "\
workspaces = 2
[animations]
enabled = false
[[rules]]
app-id = 'com.example.heldrule'
run = ['layout floating']
";
    let mut d = started(cfg);
    d.world.apply(Op::LaunchApp(Some("com.example.heldrule".into())));
    d.world.apply(Op::OpenWindow(0, A));
    settle(&mut d, 400);
    let host = d.world.window_ids_sorted()[0];
    assert_eq!(d.wm.coordinator().is_floating(host), Some(true));
    assert!(matches!(cmd(&mut d, &format!("layout tiling --window-id {host}")), Some(Reply::Ok(_))));
    settle(&mut d, 300);
    let host_frame = frame(&d, host);

    // Open a second window on host's exact frame -> Tile::Held (rule deferred).
    d.world.apply(Op::OpenWindow(0, host_frame));
    settle(&mut d, 100);
    let held = d.world.window_ids_sorted().into_iter().find(|&w| w != host).unwrap();
    assert!(matches!(
        d.wm.coordinator().tracked_windows().find(|&(id, _)| id == held).map(|(_, t)| t),
        Some(Tracked::Tiling(Tile::Held { host: h, .. })) if *h == host
    ));

    // Minimize held so coord_track_placed takes the `!still` branch (cancelling TabRelease and
    // calling release_held_as_standalone), then move & unminimize it so classification applies its rule.
    d.world.apply(Op::Minimize(1, true));
    settle(&mut d, 200);
    d.world.apply(Op::MoveWindow(1, Rect::new(200.0, 200.0, 500.0, 350.0)));
    d.world.apply(Op::Minimize(1, false));
    settle(&mut d, 400);

    assert_eq!(
        d.wm.coordinator().is_floating(held),
        Some(true),
        "held window leaving its host must re-classify and apply `layout floating` rule"
    );
}

#[test]
fn dialog_or_non_resizable_window_over_tiled_host_cannot_hijack_as_tab() {
    let mut d = started("workspaces = 2\n[animations]\nenabled = false\n");
    d.world.apply(Op::LaunchApp(Some("com.example.app".into())));
    d.world.apply(Op::OpenWindow(0, A));
    settle(&mut d, 400);
    let host = d.world.window_ids_sorted()[0];
    let host_frame = frame(&d, host);

    // Open an AXDialog window (resizable=true, subrole=AXDialog) at host's exact frame.
    d.world.apply(Op::OpenWindow(0, host_frame));
    let dialog = d.world.window_ids_sorted().into_iter().find(|&w| w != host).unwrap();
    d.world.subrole_overrides.insert(dialog, "AXDialog".into());
    settle(&mut d, 300);
    assert_eq!(d.wm.coordinator().is_floating(dialog), Some(true), "AXDialog must float, never hold as tab");
    assert!(d.wm.coordinator().workspace(ws(1)).unwrap().windows().contains(&host));

    // Open a non-resizable AXStandardWindow at host's exact frame.
    d.world.apply(Op::OpenWindow(0, host_frame));
    let fixed = d.world.window_ids_sorted().into_iter().find(|&w| w != host && w != dialog).unwrap();
    let fixed_idx = d.world.window_ids_sorted().iter().position(|&w| w == fixed).unwrap();
    d.world.apply(Op::Inject(Fault::RefusesResize(fixed_idx)));
    settle(&mut d, 1500);
    assert_eq!(d.wm.coordinator().is_floating(fixed), Some(true), "non-resizable window must float, never hold as tab");
}

#[test]
fn startup_stranded_rescue_updates_journal_so_enable_off_stays_onscreen() {
    let mut d = Driver::new(WorldConfig::default());
    d.world.apply(Op::WriteConfig("workspaces = 2\n[animations]\nenabled = false\n".into()));
    d.world.apply(Op::LaunchApp(Some("com.example.stranded".into())));
    // Window starts already stranded off-screen with NO pre-existing journal file.
    d.world.apply(Op::OpenWindow(0, Rect::new(-3000.0, -3000.0, 500.0, 350.0)));
    let w0 = d.world.window_ids_sorted()[0];

    d.launch();
    settle(&mut d, 600);
    let vis = d.world.displays().unwrap()[0].visible_area;
    assert!(!frame(&d, w0).intersection(vis).is_empty(), "startup must auto-rescue stranded window on-screen");

    // Now disable tiling (`enable off`): recovery must NOT restore w0 back to (-3000, -3000)!
    let off = d.command("enable off");
    settle(&mut d, 600);
    assert!(matches!(d.reply(off), Some(Reply::Ok(_))));
    assert!(
        !frame(&d, w0).intersection(vis).is_empty(),
        "enable off after startup stranded rescue must keep window on-screen, got {:?}",
        frame(&d, w0)
    );
}

#[test]
fn focus_desktop_sets_same_app_true_when_finder_is_frontmost() {
    let mut d = started("workspaces = 2\n[animations]\nenabled = false\n");
    d.world.apply(Op::LaunchApp(Some("com.apple.finder".into())));
    d.world.apply(Op::OpenWindow(0, A));
    settle(&mut d, 400);

    let finder_pid = d.world.user_apps()[0];
    let main_uuid = d.world.displays().unwrap()[0].uuid.clone();
    let desktop_wid = d.world.add_desktop_role_window(&main_uuid);

    // Finder is currently frontmost; switch from Finder's ws 1 to empty ws 2.
    let from = d.effects.len();
    assert_eq!(cmd(&mut d, "workspace 2"), Some(Reply::Ok("workspace 2".into())));
    settle(&mut d, 400);
    assert!(
        d.effects[from..].iter().any(|e| {
            matches!(
                e,
                Effect::Request(Request::Focus(FocusRequest::Window { pid, window, same_app: true, .. }))
                    if *pid == finder_pid && *window == desktop_wid
            )
        }),
        "focus_desktop must set same_app = true when Finder is already frontmost"
    );
}

#[test]
fn queries_exclude_non_primary_native_space_windows_and_restore_clears_restoring() {
    let mut d = started("workspaces = 2\n[animations]\nenabled = false\n");
    d.world.apply(Op::LaunchApp(Some("com.example.hang".into())));
    d.world.apply(Op::OpenWindow(0, A));
    settle(&mut d, 400);
    let w0 = d.world.window_ids_sorted()[0];

    // Switch to ws 2 (parks w0 on ws 1), hang app 0, then `enable off` and let 10 s restore time out.
    assert_eq!(cmd(&mut d, "workspace 2"), Some(Reply::Ok("workspace 2".into())));
    settle(&mut d, 400);
    assert!(d.wm.park_table().is_parked_or_settling(w0));

    d.world.apply(Op::Inject(Fault::AppAx(0, AxMode::Hangs)));
    let off = d.command("enable off");
    settle(&mut d, 11_000);
    assert!(matches!(d.reply(off), Some(Reply::Ok(_))));
    assert_eq!(
        d.wm.park_table().state(w0),
        None,
        "timed-out enable off restore must clear unconfirmed ParkState::Restoring"
    );

    // Re-enable and verify non-primary native Space windows are excluded from workspace queries.
    d.world.apply(Op::Inject(Fault::AppAx(0, AxMode::Responsive)));
    assert!(matches!(cmd(&mut d, "enable on"), Some(Reply::Ok(_))));
    settle(&mut d, 500);
    let main_uuid = d.world.displays().unwrap()[0].uuid.clone();
    let other_sid = d.world.add_user_space(&main_uuid).unwrap();
    d.world.switch_native_space(&main_uuid, other_sid);
    d.world.apply(Op::LaunchApp(Some("com.example.other".into())));
    d.world.apply(Op::OpenWindow(1, B));
    settle(&mut d, 300);
    let other_win = d.world.window_ids_sorted().into_iter().find(|&w| w != w0).unwrap();
    let list_id = d.command("list-windows --workspace 1 --format %{window-id}");
    settle(&mut d, 100);
    let list = d.reply(list_id).cloned();
    assert!(
        matches!(list, Some(Reply::Ok(ref s)) if !s.contains(&other_win.to_string())),
        "window on non-primary native Space must not be listed on virtual workspace 1: {list:?}"
    );
    let occ = cmd(&mut d, "list-workspaces --all --empty no");
    assert!(matches!(occ, Some(Reply::Ok(_))), "list-workspaces --all --empty no succeeded: {occ:?}");
}
