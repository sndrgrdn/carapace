#![cfg(test)]

use gary_wm_config::{Config, MonitorPattern, NonEmpty, WorkspaceNumber};
use gary_wm_core::coordinator::{OVERVIEW_EXIT_SETTLE, OverviewState, Tile, Tracked};
use gary_wm_core::effect::{Effect, Reply};
use gary_wm_core::event::{Event, TerminateCause};
use gary_wm_core::follow::{GONE_WINDOW, SIBLING_HANDOFF};
use gary_wm_core::model::{DisplayInfo, DisplayUuid, DockSettings, SpaceInfo, SpaceKind};
use gary_wm_core::parking::{
    PARK_CONFIRM_TOLERANCE, PARK_SLIVER, ParkAction, ParkEvent, ParkState, ParkTable, RESTORE_MAX_RETRIES,
    RESTORE_RETRY_INTERVAL,
};
use gary_wm_core::ports::{AxOp, AxRequest, Displays, FocusRequest, FramePass, FrameRequest, Request, WindowServer};
use gary_wm_core::power::{PowerEvent, SleepWakePhase};
use gary_wm_core::recovery::{
    Entry, JournalDate, JournalFile, PAUSE_ANSWER_TIMEOUT, QUIT_ANSWER_TIMEOUT, encode_journal,
};
use gary_wm_core::sim::{AxMode, Driver, Fault, Op, WorldConfig};
use gary_wm_core::time::Instant;
use gary_wm_core::timer::{TimerCommand, TimerKind};
use gary_wm_core::virtual_ws::{DisplaySuspension, SwitchError, VirtualWorkspaces};
use gary_wm_types::{Rect, SpaceId, WindowId};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

const A: Rect = Rect::new(100.0, 100.0, 500.0, 350.0);
const B: Rect = Rect::new(220.0, 140.0, 500.0, 350.0);

fn ws(n: u64) -> WorkspaceNumber {
    WorkspaceNumber::new(n).unwrap()
}

fn wid(n: u32) -> WindowId {
    WindowId::new(n).unwrap()
}

fn sid(n: u64) -> SpaceId {
    SpaceId::new(n).unwrap()
}

fn t(secs: u64) -> Instant {
    Instant::from_nanos(secs * 1_000_000_000)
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

fn started_with(cfg: WorldConfig, toml: &str) -> Driver {
    let mut d = Driver::new(cfg);
    d.world.apply(Op::WriteConfig(toml.into()));
    d.launch();
    settle(&mut d, 500);
    d
}

fn started(toml: &str) -> Driver {
    started_with(WorldConfig::default(), toml)
}

fn frame(d: &Driver, w: WindowId) -> Rect {
    d.world.window(w).unwrap().unwrap().frame
}

fn cmd(d: &mut Driver, line: &str) -> Option<Reply> {
    let id = d.command(line);
    d.reply(id).cloned()
}

fn mk_display(
    uuid: &str,
    name: &str,
    main: bool,
    frame: Rect,
    visible_area: Rect,
    spaces: Vec<SpaceInfo>,
    current: Option<SpaceId>,
) -> DisplayInfo {
    DisplayInfo {
        uuid: DisplayUuid::new(uuid),
        id: 1,
        frame,
        visible_area,
        main,
        spaces,
        current,
        name: name.to_owned(),
        backing_scale: 2.0,
    }
}

#[test]
fn focus_desktop_ignores_parked_finder_and_uses_desktop_role_window() {
    let mut d = started("workspaces = 3\n[animations]\nenabled = false\n");
    d.world.apply(Op::LaunchApp(Some("com.apple.finder".into())));
    d.world.apply(Op::OpenWindow(0, A));
    d.world.apply(Op::LaunchApp(Some("com.example.editor".into())));
    d.world.apply(Op::OpenWindow(1, B));
    settle(&mut d, 500);

    let finder_pid = d.world.user_apps()[0];
    let main_uuid = d.world.displays().unwrap()[0].uuid.clone();
    let desktop_wid = d.world.add_desktop_role_window(&main_uuid);

    // Move editor to ws 2, leaving Finder window on ws 1, then switch to ws 2 (parks Finder on ws 1).
    let mv = d.command("move-window-to-workspace 2 --follow");
    assert!(matches!(d.reply(mv), Some(Reply::Ok(_))));
    settle(&mut d, 500);

    // Switch to empty ws 3: Finder has a parked window on ws 1, desktop_role_windows returns desktop_wid.
    let from = d.effects.len();
    let sw3 = d.command("workspace 3");
    assert_eq!(d.reply(sw3), Some(&Reply::Ok("workspace 3".into())));
    settle(&mut d, 500);

    let focused_desktop = d.effects[from..].iter().any(|e| {
        matches!(
            e,
            Effect::Request(Request::Focus(FocusRequest::Window { pid, window, same_app: false, .. }))
                if *pid == finder_pid && *window == desktop_wid
        )
    });
    assert!(focused_desktop, "empty workspace must focus desktop role window without raising hidden Finder window");
    let activated_app = d.effects[from..]
        .iter()
        .any(|e| matches!(e, Effect::Request(Request::Focus(FocusRequest::Activate(p))) if *p == finder_pid));
    assert!(!activated_app, "must not fall back to Activate(finder) when desktop role window exists");

    // Without desktop role windows, parked Finder window is ignored and fallback Activate(finder) is emitted.
    d.world.desktop_windows.clear();
    let sw2 = d.command("workspace 2");
    assert_eq!(d.reply(sw2), Some(&Reply::Ok("workspace 2".into())));
    settle(&mut d, 500);
    let from2 = d.effects.len();
    let sw3_again = d.command("workspace 3");
    assert_eq!(d.reply(sw3_again), Some(&Reply::Ok("workspace 3".into())));
    settle(&mut d, 500);
    assert!(
        d.effects[from2..]
            .iter()
            .any(|e| { matches!(e, Effect::Request(Request::Focus(FocusRequest::Activate(p))) if *p == finder_pid) }),
        "must ignore parked Finder window and fall back to Activate(finder)"
    );
}

#[test]
fn focus_window_sets_same_app_flag_from_frontmost() {
    let mut d = started("workspaces = 2\n[animations]\nenabled = false\n");
    d.world.apply(Op::LaunchApp(Some("com.example.multi".into())));
    d.world.apply(Op::OpenWindow(0, A));
    settle(&mut d, 300);
    d.world.apply(Op::OpenWindow(0, B));
    settle(&mut d, 300);
    d.world.apply(Op::LaunchApp(Some("com.example.other".into())));
    d.world.apply(Op::OpenWindow(1, Rect::new(300.0, 200.0, 400.0, 300.0)));
    settle(&mut d, 300);

    let w2 = d.world.window_ids_sorted()[2];
    assert_eq!(d.world.focused_window(), Some(w2));

    // Focus left from w2 (app1) lands on an app0 window -> cross-app (same_app = false).
    let from_cross = d.effects.len();
    let r1 = cmd(&mut d, "focus left");
    assert!(matches!(r1, Some(Reply::Ok(ref s)) if s.starts_with("focused window")), "got {r1:?}");
    settle(&mut d, 200);
    assert!(
        d.effects[from_cross..]
            .iter()
            .any(|e| { matches!(e, Effect::Request(Request::Focus(FocusRequest::Window { same_app: false, .. }))) }),
        "cross-app focus must set same_app = false"
    );

    // Move w2 (app1) out to ws 2 so ws 1 holds only app0's two windows (w0 and w1); app0 is frontmost.
    assert!(matches!(cmd(&mut d, &format!("move-window-to-workspace 2 --window-id {w2}")), Some(Reply::Ok(_))));
    settle(&mut d, 300);
    let from_same = d.effects.len();
    let r2 = cmd(&mut d, "focus right");
    assert!(matches!(r2, Some(Reply::Ok(ref s)) if s.starts_with("focused window")), "got {r2:?}");
    settle(&mut d, 200);
    assert!(
        d.effects[from_same..]
            .iter()
            .any(|e| { matches!(e, Effect::Request(Request::Focus(FocusRequest::Window { same_app: true, .. }))) }),
        "same-app focus must set same_app = true"
    );
}

#[test]
fn follower_suppresses_sibling_handoff_within_1500ms_and_allows_direct_or_after() {
    assert_eq!(GONE_WINDOW, Duration::from_secs(2));
    assert_eq!(SIBLING_HANDOFF, Duration::from_millis(1_500));

    let mut d = started("workspaces = 2\nfollow-app-activation = true\n[animations]\nenabled = false\n");
    d.world.apply(Op::LaunchApp(Some("com.example.multi".into())));
    d.world.apply(Op::OpenWindow(0, A));
    d.world.apply(Op::OpenWindow(0, B));
    settle(&mut d, 500);

    let app0 = d.world.user_apps()[0];
    let wins = d.world.window_ids_sorted();
    assert_eq!(wins.len(), 2);
    // Move second window to hidden ws 2 (stay on ws 1 with first window).
    let mv = d.command(&format!("move-window-to-workspace 2 --window-id {}", wins[1]));
    assert!(matches!(d.reply(mv), Some(Reply::Ok(_))));
    settle(&mut d, 1000);

    let focused_ws = |d: &mut Driver| {
        let q = d.command("list-workspaces --focused");
        d.reply(q).cloned()
    };
    assert_eq!(focused_ws(&mut d), Some(Reply::Ok("1".into())));

    // Close the visible window on ws 1; sibling remains parked on ws 2.
    d.world.apply(Op::CloseWindow(0));
    settle(&mut d, 100);

    // Within 1500 ms, non-direct activation of same PID must NOT jump to ws 2.
    d.input(Event::AppActivated(app0));
    settle(&mut d, 500);
    assert_eq!(focused_ws(&mut d), Some(Reply::Ok("1".into())));
    assert!(d.logs.iter().any(|l| l.message.contains("sibling handoff")));

    // Direct switch (Cmd-Tab) within window DOES override suppression and jumps to ws 2.
    d.input(Event::AppSwitcherCommitted);
    d.input(Event::AppActivated(app0));
    settle(&mut d, 500);
    assert_eq!(focused_ws(&mut d), Some(Reply::Ok("2".into())));
}

#[test]
fn sticky_and_pip_windows_stay_floating_and_unparked_across_switches() {
    let mut d = started("workspaces = 2\n[animations]\nenabled = false\n");
    // App 0: sticky normal app; App 1: com.apple.pipagent; App 2: Firefox (1 PiP + 1 normal).
    d.world.apply(Op::LaunchApp(Some("com.example.sticky".into())));
    d.world.apply(Op::OpenWindow(0, A));
    let w_sticky = *d.world.window_ids_sorted().last().unwrap();
    d.world.sticky_windows.insert(w_sticky);

    d.world.apply(Op::LaunchApp(Some("com.apple.pipagent".into())));
    d.world.apply(Op::OpenWindow(1, Rect::new(900.0, 600.0, 320.0, 180.0)));
    let w_pip = *d.world.window_ids_sorted().last().unwrap();

    d.world.apply(Op::LaunchApp(Some("org.mozilla.firefox".into())));
    d.world.apply(Op::OpenWindow(2, Rect::new(800.0, 400.0, 320.0, 180.0)));
    let w_ff_pip = *d.world.window_ids_sorted().last().unwrap();
    d.world.minimize_disabled.insert(w_ff_pip);

    d.world.apply(Op::OpenWindow(2, B));
    let w_ff_normal = *d.world.window_ids_sorted().last().unwrap();
    settle(&mut d, 600);

    assert_eq!(d.wm.coordinator().is_floating(w_sticky), Some(true));
    assert_eq!(d.wm.coordinator().is_floating(w_pip), Some(true));
    assert_eq!(d.wm.coordinator().is_floating(w_ff_pip), Some(true));
    assert_eq!(d.wm.coordinator().is_floating(w_ff_normal), Some(false));

    let sw2 = d.command("workspace 2");
    assert_eq!(d.reply(sw2), Some(&Reply::Ok("workspace 2".into())));
    settle(&mut d, 600);

    assert!(!d.wm.park_table().is_parked_or_settling(w_sticky), "sticky window must not park");
    assert!(!d.wm.park_table().is_parked_or_settling(w_pip), "pipagent window must not park");
    assert!(!d.wm.park_table().is_parked_or_settling(w_ff_pip), "Firefox PiP window must not park");
    assert!(d.wm.park_table().is_parked_or_settling(w_ff_normal), "normal Firefox window must park");
}

#[test]
fn park_table_restore_retries_3x_then_abandons_in_unit_and_driver() {
    assert_eq!(RESTORE_RETRY_INTERVAL, Duration::from_secs(1));
    assert_eq!(RESTORE_MAX_RETRIES, 3);

    let mut table = ParkTable::new();
    let mut tokens = gary_wm_core::timer::Tokens::new();
    let target = Rect::new(100.0, 100.0, 600.0, 400.0);
    assert_eq!(
        table.step(t(0), ParkEvent::UnparkRequested { window: wid(1), target }),
        vec![ParkAction::WriteRestore { window: wid(1), target }]
    );
    for retry in 1..=RESTORE_MAX_RETRIES {
        let tok = tokens.issue();
        assert_eq!(table.set_restore_timer(wid(1), tok), None);
        assert_eq!(
            table.step(t(u64::from(retry)), ParkEvent::RestoreTick { window: wid(1), token: tok }),
            vec![ParkAction::RetryRestore { window: wid(1), target }]
        );
        assert_eq!(
            table.state(wid(1)),
            Some(&ParkState::Restoring { target, started_at: t(u64::from(retry)), retries: retry, retry_timer: None })
        );
        assert_eq!(table.check_invariants(&tokens), Ok(()));
    }
    let last_tok = tokens.issue();
    assert_eq!(table.set_restore_timer(wid(1), last_tok), None);
    assert_eq!(
        table.step(t(4), ParkEvent::RestoreTick { window: wid(1), token: last_tok }),
        vec![ParkAction::Abandoned { window: wid(1) }]
    );
    assert_eq!(table.state(wid(1)), Some(&ParkState::RestoreStalled { target }));
    assert_eq!(table.check_invariants(&tokens), Ok(()));

    // Driver end-to-end: unpark a window whose app hangs -> retries 3x at 1s intervals then abandons.
    let mut d = started("workspaces = 2\n[animations]\nenabled = false\n");
    d.world.apply(Op::LaunchApp(Some("com.example.hang".into())));
    d.world.apply(Op::OpenWindow(0, A));
    settle(&mut d, 500);
    let w0 = d.world.window_ids_sorted()[0];

    assert_eq!(cmd(&mut d, "workspace 2"), Some(Reply::Ok("workspace 2".into())));
    settle(&mut d, 500);
    assert!(d.wm.park_table().is_parked_or_settling(w0));

    // App hangs when switching back to ws 1 so unpark never confirms.
    d.world.apply(Op::Inject(Fault::AppAx(0, AxMode::Hangs)));
    assert_eq!(cmd(&mut d, "workspace 1"), Some(Reply::Ok("workspace 1".into())));
    settle(&mut d, 500);
    assert!(matches!(d.wm.park_table().state(w0), Some(ParkState::Restoring { .. })));

    // After 4.5 s (3 retries + abandonment tick), Restoring transitions to RestoreStalled and stops fast 1 s retries.
    settle(&mut d, 4500);
    assert!(
        d.wm.park_table().is_restore_stalled(w0),
        "wedged Restoring must transition to RestoreStalled after 3 retries"
    );
    assert!(d.logs.iter().any(|l| l.message.contains("abandoning Restoring state")));
}

#[test]
fn park_workspace_windows_uses_max_of_server_and_known_size() {
    let cfg = WorldConfig {
        displays: vec![Rect::new(0.0, 0.0, 1440.0, 900.0), Rect::new(1440.0, 0.0, 1440.0, 900.0)],
        dock: DockSettings { autohide: true, ..DockSettings::default() },
        ..WorldConfig::default()
    };
    let mut d = started_with(cfg, "workspaces = 2\n[animations]\nenabled = false\n");
    d.world.apply(Op::LaunchApp(Some("com.example.wide".into())));
    d.world.apply(Op::OpenWindow(0, Rect::new(100.0, 100.0, 500.0, 300.0)));
    settle(&mut d, 500);
    let w0 = d.world.window_ids_sorted()[0];
    let flt = d.command(&format!("layout floating --window-id {w0}"));
    assert!(matches!(d.reply(flt), Some(Reply::Ok(_))));
    settle(&mut d, 200);

    // Server reports a wider frame (900 pt) than WindowTable's stale known width (500 pt).
    d.world.set_window_frame_raw(w0, Rect::new(100.0, 100.0, 900.0, 300.0));
    assert_eq!(cmd(&mut d, "workspace 2"), Some(Reply::Ok("workspace 2".into())));
    settle(&mut d, 500);

    let parked = frame(&d, w0);
    // Right side is blocked by display 2, so it parks on BottomLeft using the wider 900 pt width:
    // min_x = 0 - 900 + PARK_SLIVER = -898, keeping max_x == PARK_SLIVER (no protruding strip!).
    assert!(
        parked.max_x() <= PARK_SLIVER + PARK_CONFIRM_TOLERANCE,
        "left-edge park must use max(server, known) width; got {parked:?}"
    );
}

#[test]
fn overview_show_desktop_layer_18_and_350ms_exit_settle() {
    assert_eq!(OVERVIEW_EXIT_SETTLE, Duration::from_millis(350));
    let mut d = started("workspaces = 2\n[animations]\nenabled = false\n");
    d.world.apply(Op::LaunchApp(Some("com.example.app".into())));
    d.world.apply(Op::OpenWindow(0, A));
    settle(&mut d, 500);
    assert_eq!(cmd(&mut d, "workspace 2"), Some(Reply::Ok("workspace 2".into())));
    settle(&mut d, 500);
    assert_eq!(d.world.covers.len(), 1);

    // Open Show Desktop (layer 18): OverviewState::Open, covers cleared, workspace switch refused.
    d.world.set_show_desktop(true);
    settle(&mut d, 50);
    assert_eq!(d.wm.coordinator().overview_state(), OverviewState::Open);
    assert!(d.wm.coordinator().overview_active());
    assert!(d.world.covers.is_empty());
    assert!(matches!(cmd(&mut d, "workspace 1"), Some(Reply::Error(_))));

    // Close Show Desktop: enters Settling for 350 ms; at +200 ms still paused & covers cleared.
    d.world.set_show_desktop(false);
    settle(&mut d, 200);
    assert!(matches!(d.wm.coordinator().overview_state(), OverviewState::Settling(_)));
    assert!(d.wm.coordinator().overview_active());
    assert!(d.world.covers.is_empty());

    // Re-open during Settling cancels timer and returns to Open.
    let from_reopen = d.effects.len();
    d.world.set_show_desktop(true);
    settle(&mut d, 50);
    assert_eq!(d.wm.coordinator().overview_state(), OverviewState::Open);
    assert!(
        d.effects[from_reopen..]
            .iter()
            .any(|e| { matches!(e, Effect::Timer(TimerCommand::Cancel(id)) if id.kind == TimerKind::OverviewSettle) })
    );

    // Close again and let full 350 ms settle elapse -> Closed, covers restored, switch succeeds.
    d.world.set_show_desktop(false);
    settle(&mut d, 400);
    assert_eq!(d.wm.coordinator().overview_state(), OverviewState::Closed);
    assert!(!d.wm.coordinator().overview_active());
    assert_eq!(d.world.covers.len(), 1);
    assert_eq!(cmd(&mut d, "workspace 1"), Some(Reply::Ok("workspace 1".into())));
}

#[test]
fn non_primary_native_space_suspends_and_resumes_cleanly() {
    let s1 = SpaceInfo { id: sid(1), kind: SpaceKind::User };
    let s2 = SpaceInfo { id: sid(2), kind: SpaceKind::User };
    let rect = Rect::new(0.0, 0.0, 1440.0, 900.0);
    let vis = Rect::new(0.0, 25.0, 1440.0, 875.0);
    let d_home = mk_display("M", "Main", true, rect, vis, vec![s1, s2], Some(sid(1)));
    let d_other = mk_display("M", "Main", true, rect, vis, vec![s1, s2], Some(sid(2)));
    let d_home_gone = mk_display("M", "Main", true, rect, vis, vec![s2], Some(sid(2)));
    let cfg = Config { workspaces: ws(3), ..Config::default() };

    let mut vws = VirtualWorkspaces::new();
    drop(vws.reconcile_displays(std::slice::from_ref(&d_home), &cfg));
    assert_eq!(vws.home_space(&d_home.uuid), Some(sid(1)));
    assert_eq!(vws.display_state(&d_home.uuid).unwrap().suspension, DisplaySuspension::None);

    // Swiping to native Desktop 2 suspends virtual workspaces on this display.
    let delta_enter = vws.reconcile_displays(std::slice::from_ref(&d_other), &cfg);
    assert_eq!(delta_enter.newly_hidden, BTreeSet::from([ws(1)]));
    assert_eq!(vws.display_state(&d_other.uuid).unwrap().suspension, DisplaySuspension::NonPrimarySpace);
    assert_eq!(vws.switch(ws(2)), Err(SwitchError::DisplayOnOtherSpace(d_other.uuid.clone())));
    assert!(!vws.is_workspace_visible(ws(1)));

    // Returning to home Space resumes cleanly.
    let delta_return = vws.reconcile_displays(std::slice::from_ref(&d_home), &cfg);
    assert_eq!(delta_return.newly_visible, BTreeSet::from([ws(1)]));
    assert_eq!(vws.display_state(&d_home.uuid).unwrap().suspension, DisplaySuspension::None);
    assert!(vws.switch(ws(2)).is_ok());

    // If home Space disappears from display.spaces, home_space updates to the remaining User Space.
    drop(vws.reconcile_displays(std::slice::from_ref(&d_home_gone), &cfg));
    assert_eq!(vws.home_space(&d_home_gone.uuid), Some(sid(2)));
    assert_eq!(vws.display_state(&d_home_gone.uuid).unwrap().suspension, DisplaySuspension::None);
    assert_eq!(vws.check_invariants(), Ok(()));

    // Driver end-to-end: swiping to Desktop 2 clears covers and refuses workspace switching; returning restores.
    let mut d = started("workspaces = 2\n[animations]\nenabled = false\n");
    d.world.apply(Op::LaunchApp(Some("com.example.app".into())));
    d.world.apply(Op::OpenWindow(0, A));
    settle(&mut d, 500);
    assert_eq!(cmd(&mut d, "workspace 2"), Some(Reply::Ok("workspace 2".into())));
    settle(&mut d, 500);
    assert_eq!(d.world.covers.len(), 1);

    let main_uuid = d.world.displays().unwrap()[0].uuid.clone();
    let home_sid = d.world.displays().unwrap()[0].current.unwrap();
    let other_sid = d.world.add_user_space(&main_uuid).unwrap();
    d.world.switch_native_space(&main_uuid, other_sid);
    settle(&mut d, 200);
    assert!(d.world.covers.is_empty(), "covers must clear on non-primary native Space");
    assert!(matches!(cmd(&mut d, "workspace 1"), Some(Reply::Error(_))));

    d.world.switch_native_space(&main_uuid, home_sid);
    settle(&mut d, 200);
    assert_eq!(d.world.covers.len(), 1, "covers must restore on return to home Space");
    assert_eq!(cmd(&mut d, "workspace 1"), Some(Reply::Ok("workspace 1".into())));
}

#[test]
fn modal_rescue_skips_non_rescuable_helper_windows() {
    let mut d = started("workspaces = 2\n[animations]\nenabled = false\n");
    d.world.apply(Op::LaunchApp(Some("com.example.electron".into())));
    d.world.apply(Op::OpenWindow(0, A));
    settle(&mut d, 500);
    assert_eq!(cmd(&mut d, "workspace 2"), Some(Reply::Ok("workspace 2".into())));
    settle(&mut d, 500);

    // Hidden off-screen helper window marked non-rescuable must NOT be moved to center screen.
    let helper_frame = Rect::new(-2000.0, -2000.0, 300.0, 200.0);
    let helper = d.world.open_modal(0, 8, helper_frame).unwrap();
    d.world.non_rescuable_modals.insert(helper);
    let from = d.effects.len();
    settle(&mut d, 200);
    let moved_helper = d.effects[from..].iter().any(|e| {
        matches!(e, Effect::Request(Request::Ax(AxRequest { window, op: AxOp::SetPosition(_), .. })) if *window == helper)
    });
    assert!(!moved_helper, "non-rescuable helper window must not receive SetPosition");
    assert_eq!(frame(&d, helper), helper_frame);

    // Genuine rescuable modal of same PID still gets rescued.
    let modal = d.world.open_modal(0, 8, Rect::new(3000.0, 3000.0, 300.0, 200.0)).unwrap();
    let from2 = d.effects.len();
    settle(&mut d, 200);
    let moved_modal = d.effects[from2..].iter().any(|e| {
        matches!(e, Effect::Request(Request::Ax(AxRequest { window, op: AxOp::SetPosition(_), .. })) if *window == modal)
    });
    assert!(moved_modal, "rescuable modal must still receive SetPosition");
}

#[test]
fn hotplug_zero_display_preserves_orphans_reclamps_floats_and_clears_minimums() {
    let s1 = SpaceInfo { id: sid(1), kind: SpaceKind::User };
    let main = mk_display(
        "MAIN",
        "Built-in",
        true,
        Rect::new(0.0, 0.0, 1440.0, 900.0),
        Rect::new(0.0, 25.0, 1440.0, 875.0),
        vec![s1],
        Some(sid(1)),
    );
    let ext = mk_display(
        "EXT",
        "Studio",
        false,
        Rect::new(1440.0, 0.0, 2560.0, 1440.0),
        Rect::new(1440.0, 25.0, 2560.0, 1415.0),
        vec![s1],
        Some(sid(1)),
    );
    let cfg = Config {
        workspaces: ws(4),
        workspace_displays: BTreeMap::from([
            (ws(3), NonEmpty::one(MonitorPattern::new("Studio"))),
            (ws(4), NonEmpty::one(MonitorPattern::new("Studio"))),
        ]),
        ..Config::default()
    };

    let mut vws = VirtualWorkspaces::new();
    drop(vws.reconcile_displays(&[main.clone(), ext.clone()], &cfg));
    drop(vws.reconcile_displays(std::slice::from_ref(&main), &cfg));
    assert_eq!(vws.orphaned_from().get(&ws(3)), Some(&ext.uuid));

    // Transient 0-display KVM glitch must NOT wipe orphaned_from!
    drop(vws.reconcile_displays(&[], &cfg));
    assert_eq!(vws.orphaned_from().get(&ws(3)), Some(&ext.uuid));
    assert_eq!(vws.orphaned_from().get(&ws(4)), Some(&ext.uuid));
    assert_eq!(vws.check_invariants(), Ok(()));

    // Reconnecting both displays restores orphaned workspaces to EXT.
    let restored = vws.reconcile_displays(&[main, ext], &cfg);
    assert_eq!(restored.restored.get(&ws(3)), Some(&DisplayUuid::new("EXT")));
    assert_eq!(restored.restored.get(&ws(4)), Some(&DisplayUuid::new("EXT")));
    assert!(vws.orphaned_from().is_empty());

    // Floating window re-clamping on display resize + ForgetMinimums on backing_scale change.
    let mut d = started("workspaces = 2\n[animations]\nenabled = false\n");
    d.world.apply(Op::LaunchApp(Some("com.example.float".into())));
    d.world.apply(Op::OpenWindow(0, Rect::new(1000.0, 600.0, 400.0, 250.0)));
    settle(&mut d, 500);
    let w0 = d.world.window_ids_sorted()[0];
    assert!(matches!(cmd(&mut d, &format!("layout floating --window-id {w0}")), Some(Reply::Ok(_))));
    d.world.apply(Op::MoveWindow(0, Rect::new(1000.0, 500.0, 400.0, 250.0)));
    settle(&mut d, 300);

    let main_uuid = d.world.displays().unwrap()[0].uuid.clone();
    d.world.resize_display(&main_uuid, Rect::new(0.0, 0.0, 900.0, 700.0));
    settle(&mut d, 500);
    let new_vis = d.world.displays().unwrap()[0].visible_area;
    let clamped = frame(&d, w0);
    assert!(
        new_vis.contains_rect(clamped),
        "visible floating window must be re-clamped inside resized visible_area {new_vis:?}, got {clamped:?}"
    );

    let from_scale = d.effects.len();
    d.world.set_display_backing_scale(&main_uuid, 1.0);
    settle(&mut d, 200);
    assert!(
        d.effects[from_scale..]
            .iter()
            .any(|e| matches!(e, Effect::Request(Request::Frames(FrameRequest::ForgetMinimums)))),
        "backing_scale change must emit FrameRequest::ForgetMinimums"
    );
}

#[test]
fn native_tab_handoff_not_hijacked_by_user_rules_and_2pt_tolerance() {
    let cfg = "\
workspaces = 2
[animations]
enabled = false
[[rules]]
app-id = 'com.example.tabs'
run = ['move-window-to-workspace 2']
";
    let mut d = started(cfg);
    d.world.apply(Op::LaunchApp(Some("com.example.tabs".into())));
    d.world.apply(Op::OpenWindow(0, A));
    settle(&mut d, 500);
    let host = d.world.window_ids_sorted()[0];
    assert_eq!(d.wm.virtual_workspaces().workspace_of(host), Some(ws(2)));

    // Ensure workspace 2 is active so host is visible and tiled there.
    assert!(matches!(cmd(&mut d, "workspace 2"), Some(Reply::Ok(_))));
    settle(&mut d, 500);
    let host_frame = frame(&d, host);

    // Open a native tab offset by 1.5 pt (within new 2.0 pt tolerance) while host stays on ws 2.
    let tab_frame =
        Rect::new(host_frame.min_x() + 1.5, host_frame.min_y() + 1.5, host_frame.width(), host_frame.height());
    d.world.apply(Op::OpenWindow(0, tab_frame));
    settle(&mut d, 100);
    let tab = d.world.window_ids_sorted().into_iter().find(|&id| id != host).unwrap();
    assert!(matches!(
        d.wm.coordinator().tracked_windows().find(|&(id, _)| id == tab).map(|(_, t)| t),
        Some(Tracked::Tiling(Tile::Held { host: h, .. })) if *h == host
    ));

    // Close/minimize host so tab replaces host in-place without user rule re-running!
    d.world.apply(Op::Minimize(0, true));
    settle(&mut d, 400);
    assert!(
        d.wm.coordinator().workspace(ws(2)).unwrap().windows().contains(&tab),
        "native tab must replace host in-place on workspace 2"
    );
    assert_eq!(d.wm.coordinator().is_floating(tab), Some(false));

    // Also verify a 'layout floating' rule cannot hijack a native tab switch when host is already tiled.
    let cfg_float = "\
workspaces = 2
[animations]
enabled = false
[[rules]]
app-id = 'com.example.floattabs'
run = ['layout floating']
";
    let mut df = started(cfg_float);
    df.world.apply(Op::LaunchApp(Some("com.example.floattabs".into())));
    df.world.apply(Op::OpenWindow(0, A));
    settle(&mut df, 500);
    let fhost = df.world.window_ids_sorted()[0];
    assert_eq!(df.wm.coordinator().is_floating(fhost), Some(true));
    assert!(matches!(cmd(&mut df, &format!("layout tiling --window-id {fhost}")), Some(Reply::Ok(_))));
    settle(&mut df, 300);
    let fhost_frame = frame(&df, fhost);

    // New native tab over tiled fhost must NOT be hijacked by the `layout floating` rule!
    df.world.apply(Op::OpenWindow(
        0,
        Rect::new(fhost_frame.min_x() + 1.0, fhost_frame.min_y() + 1.0, fhost_frame.width(), fhost_frame.height()),
    ));
    settle(&mut df, 100);
    let ftab = df.world.window_ids_sorted().into_iter().find(|&id| id != fhost).unwrap();
    df.world.apply(Op::Minimize(0, true));
    settle(&mut df, 400);
    assert_eq!(df.wm.coordinator().is_floating(ftab), Some(false), "layout floating rule must not hijack native tab");
    assert!(df.wm.coordinator().workspace(ws(1)).unwrap().windows().contains(&ftab));
}

#[test]
fn recovery_workspace_continuity_stranded_rescue_write_error_timeouts_and_startup_lock() {
    assert_eq!(PAUSE_ANSWER_TIMEOUT, Duration::from_secs(10));
    assert_eq!(QUIT_ANSWER_TIMEOUT, Duration::from_secs(15));

    // 1) Journal restart workspace continuity + auto-rescue of stranded parked window.
    let mut d = Driver::new(WorldConfig::default());
    d.world.apply(Op::WriteConfig("workspaces = 3\n[animations]\nenabled = false\n".into()));
    d.world.boot_session_uuid = Some("BOOT-SAME".into());
    d.world.apply(Op::LaunchApp(Some("com.example.a".into())));
    d.world.apply(Op::OpenWindow(0, A));
    d.world.apply(Op::LaunchApp(Some("com.example.b".into())));
    // Simulate w_b stranded off-screen (left behind if watchdog missed it).
    d.world.apply(Op::OpenWindow(1, Rect::new(-3000.0, -3000.0, 500.0, 350.0)));
    d.world.advance(Duration::from_secs(1));

    let wins = d.world.window_ids_sorted();
    let (w_a, w_b) = (wins[0], wins[1]);
    let (pid_a, pid_b) = (d.world.window(w_a).unwrap().unwrap().pid, d.world.window(w_b).unwrap().unwrap().pid);
    let main_uuid = d.world.displays().unwrap()[0].uuid.to_string();
    let journal = JournalFile {
        pid: 9999,
        launched: JournalDate::from_wall(d.world.wall),
        boot_session_uuid: Some("BOOT-SAME".into()),
        active_workspaces: BTreeMap::from([(main_uuid, ws(2))]),
        windows: vec![
            Entry {
                id: w_a.get(),
                pid: pid_a.get(),
                bundle_id: Some("com.example.a".into()),
                first_seen: JournalDate::from_wall(d.world.wall),
                frame: A,
                workspace: Some(ws(1)),
            },
            Entry {
                id: w_b.get(),
                pid: pid_b.get(),
                bundle_id: Some("com.example.b".into()),
                first_seen: JournalDate::from_wall(d.world.wall),
                frame: B,
                workspace: Some(ws(2)),
            },
        ],
    };
    let path = d.world.launch_info().journal_path;
    d.world.write_file(path, encode_journal(&journal).unwrap());
    d.launch();
    settle(&mut d, 600);

    assert_eq!(d.wm.virtual_workspaces().focused_workspace(), Some(ws(2)), "saved active workspace restored");
    assert_eq!(d.wm.virtual_workspaces().workspace_of(w_a), Some(ws(1)));
    assert_eq!(d.wm.virtual_workspaces().workspace_of(w_b), Some(ws(2)));
    assert!(d.wm.park_table().is_parked_or_settling(w_a), "hidden ws 1 window parked after restart");
    let vis = d.world.displays().unwrap()[0].visible_area;
    assert!(
        !frame(&d, w_b).intersection(vis).is_empty(),
        "stranded off-screen window on active ws 2 must be auto-rescued on startup; got {:?}",
        frame(&d, w_b)
    );

    // 2) FileOp::Write failure handled cleanly without panic.
    d.world.fail_next_file_write = true;
    assert_eq!(cmd(&mut d, "workspace 3"), Some(Reply::Ok("workspace 3".into())));
    settle(&mut d, 600);
    assert!(d.wm.recovery().last_write_error().is_some(), "journal write failure must be tracked");
    assert!(d.logs.iter().any(|l| l.message.contains("failed to write journal")));

    // 3) Differentiated restore timeouts: pause (enable off) = 10 s, quit = 15 s.
    d.world.apply(Op::Inject(Fault::AppAx(0, AxMode::Hangs)));
    let from_pause = d.effects.len();
    let _ = d.command("enable off");
    let pause_timer = d.effects[from_pause..].iter().find_map(|e| match e {
        Effect::Timer(TimerCommand::Arm { id, after }) if id.kind == TimerKind::RestorePoll => Some(*after),
        _ => None,
    });
    assert_eq!(pause_timer, Some(PAUSE_ANSWER_TIMEOUT));
    settle(&mut d, 11_000);

    let _ = d.command("enable on");
    settle(&mut d, 500);
    let from_quit = d.effects.len();
    d.input(Event::TerminateRequested(TerminateCause::Signal(15)));
    let quit_timer = d.effects[from_quit..].iter().find_map(|e| match e {
        Effect::Timer(TimerCommand::Arm { id, after }) if id.kind == TimerKind::RestorePoll => Some(*after),
        _ => None,
    });
    assert_eq!(quit_timer, Some(QUIT_ANSWER_TIMEOUT));

    // 4) Startup screen_locked = true immediately feeds PowerEvent::ScreenLocked.
    let mut locked = Driver::new(WorldConfig::default());
    locked.world.screen_locked = true;
    locked.world.apply(Op::LaunchApp(Some("com.example.a".into())));
    locked.world.apply(Op::OpenWindow(0, A));
    locked.launch();
    settle(&mut locked, 500);
    assert!(matches!(locked.wm.sleep_wake().phase(), SleepWakePhase::Suspended { .. }));
    assert!(locked.wm.covers().is_empty());

    // Unlocking resumes cleanly.
    locked.world.screen_locked = false;
    locked.input(Event::Power(PowerEvent::ScreenUnlocked));
    settle(&mut locked, 1000);
    assert!(matches!(locked.wm.sleep_wake().phase(), SleepWakePhase::Awake { .. }));
}

#[test]
fn frame_pass_populates_focus_first_and_display_max_y() {
    let mut d = started("workspaces = 2\n[animations]\nenabled = false\n");
    d.world.apply(Op::LaunchApp(Some("com.example.a".into())));
    d.world.apply(Op::OpenWindow(0, A));
    settle(&mut d, 300);

    let from = d.effects.len();
    d.world.apply(Op::LaunchApp(Some("com.example.b".into())));
    d.world.apply(Op::OpenWindow(1, B));
    settle(&mut d, 500);

    let app_b = d.world.user_apps()[1];
    let disp_max_y = d.world.displays().unwrap()[0].frame.max_y();
    let ws_pass = d.effects[from..].iter().rev().find_map(|e| match e {
        Effect::Request(Request::Frames(FrameRequest::Apply(p))) => Some(p),
        _ => None,
    });
    let pass: &FramePass = ws_pass.expect("layout pass must be emitted");
    assert_eq!(pass.focus_first, Some(app_b));
    let expected_ws_opts = gary_wm_frames::WritePlanOptions::new()
        .with_shrink_undershoot(gary_wm_frames::ShrinkUndershoot::bottom_edge(disp_max_y));
    assert!(!pass.jobs.is_empty());
    assert!(pass.jobs.iter().all(|j| j.write_options == expected_ws_opts));

    // Parking pass leaves shrink undershoot as None.
    let from_park = d.effects.len();
    assert_eq!(cmd(&mut d, "workspace 2"), Some(Reply::Ok("workspace 2".into())));
    settle(&mut d, 500);
    let park_pass = d.effects[from_park..].iter().find_map(|e| match e {
        Effect::Request(Request::Frames(FrameRequest::Apply(p))) => Some(p),
        _ => None,
    });
    let park_pass = park_pass.expect("park pass");
    assert!(!park_pass.jobs.is_empty());
    assert!(park_pass.jobs.iter().all(|j| j.write_options == gary_wm_frames::WritePlanOptions::new()));
}
