#![cfg(test)]

use gary_wm_config::WorkspaceNumber;
use gary_wm_core::coordinator::{GHOSTTY_SETTLE_CYCLES, TAB_HANDOFF_SETTLE, Tile, Tracked};
use gary_wm_core::effect::{CoverPlacement, Effect, Reply};
use gary_wm_core::event::Event;
use gary_wm_core::follow::{CROSS_DISPLAY_BOUNCE, POST_PARK_STALE_FOCUS};
use gary_wm_core::modal_rescue::{ModalRescue, ModalRescueEvent, RECENT_RESTORE_WINDOW, center_on};
use gary_wm_core::model::{DisplayInfo, DisplayUuid, ListedWindow};
use gary_wm_core::parking::{self, ParkingCorner};
use gary_wm_core::ports::{AxOp, AxRequest, Displays, FileOp, FileRequest, Request, WindowServer};
use gary_wm_core::recovery::{
    Entry, JournalDate, JournalFile, boot_session_matches, corrupt_journal_path, decode_journal, encode_journal,
    salvage_journal,
};
use gary_wm_core::sim::{Driver, Op, WorldConfig};
use gary_wm_core::time::Instant;
use gary_wm_core::timer::{TimerCommand, TimerKind};
use gary_wm_types::{Pid, Point, Rect, Size, WindowId};
use std::collections::BTreeSet;
use std::time::Duration;

const A: Rect = Rect::new(100.0, 100.0, 600.0, 400.0);
const B: Rect = Rect::new(200.0, 140.0, 600.0, 400.0);

fn started(toml: &str) -> Driver {
    started_with(WorldConfig::default(), toml)
}

fn started_with(cfg: WorldConfig, toml: &str) -> Driver {
    let mut d = Driver::new(cfg);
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

fn display_info(uuid: &str, id: u32, frame: Rect, visible_area: Rect, main: bool) -> DisplayInfo {
    DisplayInfo {
        uuid: DisplayUuid::new(uuid),
        id,
        frame,
        visible_area,
        main,
        spaces: Vec::new(),
        current: None,
        name: format!("Display {id}"),
        backing_scale: 2.0,
    }
}

fn wid(raw: u32) -> WindowId {
    WindowId::new(raw).expect("non-zero wid")
}

fn pid(raw: i32) -> Pid {
    Pid::new(raw).expect("positive pid")
}

fn ts(secs: u64) -> Instant {
    Instant::from_nanos(secs.saturating_mul(1_000_000_000))
}

#[test]
fn covers_emitted_on_park_and_cleared_on_unpark_overview_and_disable() {
    let mut d = started("workspaces = 2\n[animations]\nenabled = false\n");
    let ids = open(&mut d, &[A]);
    let w0 = ids[0];
    assert!(d.world.covers.is_empty());

    let from = d.effects.len();
    let sw2 = d.command("workspace 2");
    assert_eq!(d.reply(sw2), Some(&Reply::Ok("workspace 2".into())));
    settle(&mut d, 500);

    let parked_covers: Vec<&Vec<CoverPlacement>> = d.effects[from..]
        .iter()
        .filter_map(|e| match e {
            Effect::Covers(c) => Some(c),
            _ => None,
        })
        .collect();
    assert!(!parked_covers.is_empty(), "parking must emit Effect::Covers");
    assert_eq!(d.world.covers.len(), 1);
    let cover = &d.world.covers[0];
    assert_eq!(cover.corner, ParkingCorner::TopRight);
    assert_eq!(cover.scale, 2.0);
    assert!(d.wm.park_table().is_parked_or_settling(w0));

    let from_ov = d.effects.len();
    d.world.apply(Op::MissionControl(true));
    settle(&mut d, 100);
    assert!(
        d.effects[from_ov..].iter().any(|e| matches!(e, Effect::Covers(c) if c.is_empty())),
        "opening overview must clear covers"
    );
    assert!(d.world.covers.is_empty());

    d.world.apply(Op::MissionControl(false));
    settle(&mut d, 100);
    assert!(d.world.covers.is_empty(), "covers stay cleared during 350 ms overview exit settle");
    settle(&mut d, 300);
    assert_eq!(d.world.covers.len(), 1, "closing overview restores covers for parked windows");

    let from_unpark = d.effects.len();
    let sw1 = d.command("workspace 1");
    assert_eq!(d.reply(sw1), Some(&Reply::Ok("workspace 1".into())));
    settle(&mut d, 500);
    assert!(
        d.effects[from_unpark..].iter().any(|e| matches!(e, Effect::Covers(c) if c.is_empty())),
        "unparking last parked window must clear covers"
    );
    assert!(d.world.covers.is_empty());

    let _ = d.command("workspace 2");
    settle(&mut d, 500);
    assert_eq!(d.world.covers.len(), 1);

    let from_off = d.effects.len();
    let off = d.command("enable off");
    settle(&mut d, 500);
    assert!(matches!(d.reply(off), Some(Reply::Ok(_))));
    assert!(
        d.effects[from_off..].iter().any(|e| matches!(e, Effect::Covers(c) if c.is_empty())),
        "disabling tiling must clear covers"
    );
    assert!(d.world.covers.is_empty());
}

#[test]
fn covers_reemit_on_light_dark_appearance_flip() {
    let mut d = started("workspaces = 2\n[animations]\nenabled = false\n");
    let _ids = open(&mut d, &[A]);
    let _ = d.command("workspace 2");
    settle(&mut d, 500);
    assert_eq!(d.world.covers.len(), 1);
    let initial_frame = d.world.covers[0].frame;
    assert!(!d.world.covers[0].dark, "START_APPEARANCE starts in light mode");

    let from_dark = d.effects.len();
    d.world.apply(Op::SetDark(true));
    settle(&mut d, 100);
    assert!(
        d.effects[from_dark..]
            .iter()
            .any(|e| matches!(e, Effect::Covers(c) if c.len() == 1 && c[0].dark && c[0].frame == initial_frame)),
        "switching to dark appearance must re-emit Effect::Covers with dark = true"
    );
    assert!(d.world.covers[0].dark);

    let from_light = d.effects.len();
    d.world.apply(Op::SetDark(false));
    settle(&mut d, 100);
    assert!(
        d.effects[from_light..]
            .iter()
            .any(|e| matches!(e, Effect::Covers(c) if c.len() == 1 && !c[0].dark && c[0].frame == initial_frame)),
        "switching back to light appearance must re-emit Effect::Covers with dark = false"
    );
    assert!(!d.world.covers[0].dark);
}

#[test]
fn journal_boot_session_uuid_filtering_and_legacy_compatibility() {
    assert!(boot_session_matches(Some("boot-a"), Some("boot-a")));
    assert!(!boot_session_matches(Some("boot-a"), Some("boot-b")));
    assert!(boot_session_matches(None, Some("boot-b")));
    assert!(boot_session_matches(Some("boot-a"), None));
    assert!(boot_session_matches(None, None));

    let make_driver = |saved_boot: Option<&str>, current_boot: Option<&str>| {
        let mut d = Driver::new(WorldConfig::default());
        d.world.boot_session_uuid = current_boot.map(str::to_owned);
        d.world.apply(Op::LaunchApp(Some("com.example.saved".into())));
        d.world.apply(Op::OpenWindow(0, A));
        d.world.advance(Duration::from_secs(1));
        let wid = d.world.window_ids_sorted()[0];
        let win_pid = d.world.window(wid).unwrap().unwrap().pid;
        let journal = JournalFile {
            pid: 9999,
            launched: JournalDate::from_wall(d.world.wall),
            boot_session_uuid: saved_boot.map(str::to_owned),
            active_workspaces: std::collections::BTreeMap::new(),
            windows: vec![Entry {
                id: wid.get(),
                pid: win_pid.get(),
                bundle_id: Some("com.example.saved".into()),
                first_seen: JournalDate::from_wall(d.world.wall),
                frame: Rect::new(50.0, 60.0, 500.0, 400.0),
                workspace: None,
            }],
        };
        let path = d.world.launch_info().journal_path;
        d.world.write_file(path, encode_journal(&journal).unwrap());
        d.launch();
        settle(&mut d, 500);
        d
    };

    let stale = make_driver(Some("old-boot-uuid"), Some("new-boot-uuid"));
    assert_eq!(stale.wm.recovery().recoverable(), 0, "mismatched bootSessionUUID must be ignored");
    assert!(stale.logs.iter().any(|l| l.message.contains("previous boot session")));

    let matching = make_driver(Some("same-boot-uuid"), Some("same-boot-uuid"));
    assert_eq!(matching.wm.recovery().recoverable(), 1, "matching bootSessionUUID must be carried");
}

#[test]
fn corrupt_journal_partial_salvage_and_quarantine() {
    assert_eq!(corrupt_journal_path("/a/b/journal.json"), "/a/b/journal.corrupt.json");
    assert_eq!(corrupt_journal_path("journal.json"), "journal.corrupt.json");

    let mixed_valid_json = br#"{"bootSessionUUID":"BOOT-1","launched":1700000000.0,"pid":777,"windows":[{"id":"bad"},{"firstSeen":1700000000.0,"frame":[[10,20],[300,400]],"id":5,"pid":99,"bundleID":"com.a"},{"firstSeen":1700000000.0,"frame":[[30,40],[500,600]],"id":6,"pid":100}]}"#;
    assert_eq!(decode_journal(mixed_valid_json), None);
    let salvaged = salvage_journal(mixed_valid_json).expect("salvages valid entries from valid JSON");
    assert_eq!(salvaged.boot_session_uuid.as_deref(), Some("BOOT-1"));
    assert_eq!(salvaged.pid, 777);
    assert_eq!(salvaged.windows.len(), 2);
    assert_eq!((salvaged.windows[0].id, salvaged.windows[1].id), (5, 6));

    let truncated = br#"{"bootSessionUUID":"BOOT-2","launched":1700000000.0,"pid":888,"windows":[{"firstSeen":1700000000.0,"frame":[[10,20],[300,400]],"id":11,"pid":44,"bundleID":"com.ok"},{"firstSeen":1700000000.0,"frame":[[1,2],[3"#;
    assert_eq!(decode_journal(truncated), None);
    let salvaged_trunc = salvage_journal(truncated).expect("salvages valid entry before truncation");
    assert_eq!(salvaged_trunc.boot_session_uuid.as_deref(), Some("BOOT-2"));
    assert_eq!(salvaged_trunc.pid, 888);
    assert_eq!(salvaged_trunc.windows.len(), 1);
    assert_eq!(salvaged_trunc.windows[0].id, 11);

    let broken_brace = br#"{"pid":889,"windows":[{"id":1,"broken", {"firstSeen":1700000000.0,"frame":[[10,20],[300,400]],"id":12,"pid":45}]}"#;
    let salvaged_brace = salvage_journal(broken_brace).expect("salvages entry after unclosed brace");
    assert_eq!(salvaged_brace.windows.len(), 1);
    assert_eq!(salvaged_brace.windows[0].id, 12);

    assert_eq!(salvage_journal(b"not json at all @@@"), None);

    let mut d = Driver::new(WorldConfig::default());
    d.world.apply(Op::LaunchApp(Some("com.example.salvage".into())));
    d.world.apply(Op::OpenWindow(0, A));
    d.world.advance(Duration::from_secs(1));
    let w0 = d.world.window_ids_sorted()[0];
    let p0 = d.world.window(w0).unwrap().unwrap().pid;
    let first_seen = JournalDate::from_wall(d.world.wall).since_1970();
    let corrupt_bytes = format!(
        r#"{{"bootSessionUUID":"sim-boot-1","launched":{first_seen},"pid":4321,"windows":[{{"bundleID":"com.example.salvage","firstSeen":{first_seen},"frame":[[10,20],[300,400]],"id":{},"pid":{}}},{{"id":999,"frame":[[1"#,
        w0.get(),
        p0.get()
    )
    .into_bytes();
    let path = d.world.launch_info().journal_path;
    let corrupt_path = corrupt_journal_path(&path);
    d.world.write_file(&path, corrupt_bytes.clone());
    d.launch();
    settle(&mut d, 500);

    assert_eq!(d.world.read_file(&corrupt_path), Some(corrupt_bytes.as_slice()), "corrupt raw bytes quarantined");
    assert_eq!(d.wm.recovery().recoverable(), 1, "valid entry salvaged into recovery session");
    assert!(d.logs.iter().any(|l| l.message.contains("salvaged 1 entries")));

    let mut d_bad = Driver::new(WorldConfig::default());
    let garbage = b"<<<corrupt-unparseable>>>".to_vec();
    let path_bad = d_bad.world.launch_info().journal_path;
    d_bad.world.write_file(&path_bad, garbage.clone());
    d_bad.launch();
    settle(&mut d_bad, 500);
    assert_eq!(d_bad.world.read_file(&corrupt_journal_path(&path_bad)), Some(garbage.as_slice()));
    assert_eq!(d_bad.wm.recovery().recoverable(), 0);
}

#[test]
fn pre_park_write_ahead_flushes_journal_immediately_and_cancels_debounce() {
    let mut d = started("workspaces = 2\n[animations]\nenabled = false\n");
    let journal_path = d.world.launch_info().journal_path;

    d.world.apply(Op::LaunchApp(Some("com.example.writeahead".into())));
    d.world.apply(Op::OpenWindow(0, A));
    // Settle only 100ms — long enough to classify & arm 500ms JournalSave debounce, NOT fire it.
    settle(&mut d, 100);
    let w0 = d.wm.coordinator().windows().ids().next().unwrap();

    let from = d.effects.len();
    let sw2 = d.command("workspace 2");
    assert_eq!(d.reply(sw2), Some(&Reply::Ok("workspace 2".into())));

    let step_fx = &d.effects[from..];
    let cancel_idx = step_fx
        .iter()
        .position(|e| matches!(e, Effect::Timer(TimerCommand::Cancel(t)) if t.kind == TimerKind::JournalSave));
    let write_idx = step_fx.iter().position(|e| {
        matches!(
            e,
            Effect::Request(Request::File(FileRequest { path, op: FileOp::Write(_), .. })) if *path == journal_path
        )
    });
    let park_idx = step_fx
        .iter()
        .position(|e| matches!(e, Effect::Request(Request::Frames(gary_wm_core::ports::FrameRequest::Apply(_)))));
    assert!(cancel_idx.is_some(), "pre-park flush must cancel pending JournalSave debounce");
    assert!(write_idx.is_some(), "pre-park flush must emit immediate journal write");
    assert!(park_idx.is_some(), "workspace switch must submit park pass");
    assert!(write_idx.unwrap() < park_idx.unwrap(), "journal write-ahead must precede parking frame pass");

    settle(&mut d, 100);
    let saved = decode_journal(d.world.read_file(&journal_path).expect("journal written")).expect("valid json");
    assert_eq!(saved.boot_session_uuid.as_deref(), Some("sim-boot-1"));
    assert!(saved.windows.iter().any(|e| e.id == w0.get()));
}

#[test]
fn restore_arrival_verification_confirms_via_window_list_all() {
    let mut d = started("workspaces = 2\n[animations]\nenabled = false\n");
    let ids = open(&mut d, &[A]);
    let w0 = ids[0];

    let _ = d.command("workspace 2");
    settle(&mut d, 500);
    assert!(d.wm.park_table().is_parked_or_settling(w0));

    let off = d.command("enable off");
    settle(&mut d, 500);
    assert!(matches!(d.reply(off), Some(Reply::Ok(_))));
    assert!(d.logs.iter().any(|l| l.message.contains("recovery: restored")));
    assert!(d.wm.park_table().state(w0).is_none(), "restored window confirmed via ListScope::All");
    assert!(frame(&d, w0).is_close(A, parking::RESTORE_CONFIRM_TOLERANCE));
}

#[test]
fn modal_rescue_centers_offscreen_layers_0_3_8_and_respects_5s_guard_and_filters() {
    let d0 = display_info("d0", 1, Rect::new(0.0, 0.0, 1440.0, 900.0), Rect::new(0.0, 33.0, 1440.0, 797.0), true);
    let displays = [d0.clone()];
    let p_parked = pid(500);
    let p_other = pid(501);
    let parked_pids = BTreeSet::from([p_parked]);
    let parked_windows = BTreeSet::from([wid(1)]);

    let listed = vec![
        // Parked parent itself -> ignored.
        ListedWindow { id: wid(1), pid: p_parked, level: 0, frame: Rect::new(1438.0, 828.0, 600.0, 400.0), alpha: 1.0 },
        // Layer 0 off-screen modal -> rescued.
        ListedWindow { id: wid(2), pid: p_parked, level: 0, frame: Rect::new(1600.0, 950.0, 400.0, 200.0), alpha: 1.0 },
        // Layer 3 floating panel tucked at right sliver (1 pt overlap) -> rescued.
        ListedWindow { id: wid(3), pid: p_parked, level: 3, frame: Rect::new(1439.0, 300.0, 300.0, 200.0), alpha: 1.0 },
        // Layer 8 modal dialog -> rescued.
        ListedWindow { id: wid(4), pid: p_parked, level: 8, frame: Rect::new(-500.0, 200.0, 400.0, 300.0), alpha: 0.9 },
        // Non-candidate layer 19 -> ignored.
        ListedWindow {
            id: wid(5),
            pid: p_parked,
            level: 19,
            frame: Rect::new(1600.0, 950.0, 400.0, 200.0),
            alpha: 1.0,
        },
        // Zero alpha -> ignored.
        ListedWindow { id: wid(6), pid: p_parked, level: 8, frame: Rect::new(1600.0, 950.0, 400.0, 200.0), alpha: 0.0 },
        // Non-parked PID -> ignored.
        ListedWindow { id: wid(7), pid: p_other, level: 8, frame: Rect::new(1600.0, 950.0, 400.0, 200.0), alpha: 1.0 },
        // Partially on-screen (>2pt overlap on both axes) -> ignored.
        ListedWindow { id: wid(8), pid: p_parked, level: 8, frame: Rect::new(1300.0, 300.0, 400.0, 200.0), alpha: 1.0 },
    ];

    let mut mr = ModalRescue::new();
    let res = mr.step(
        ts(10),
        ModalRescueEvent::Scan {
            displays: &displays,
            active_display: &d0,
            parked_pids: &parked_pids,
            parked_windows: &parked_windows,
            listed: &listed,
        },
    );
    let rescued_ids: Vec<WindowId> = res.iter().map(|&(_, id, _)| id).collect();
    assert_eq!(rescued_ids, vec![wid(2), wid(3), wid(4)]);
    assert_eq!(res[0].2, center_on(Size::new(400.0, 200.0), d0.visible_area));
    assert_eq!(res[1].2, center_on(Size::new(300.0, 200.0), d0.visible_area));
    assert_eq!(res[2].2, center_on(Size::new(400.0, 300.0), d0.visible_area));
    assert_eq!(mr.check_invariants(), Ok(()));

    // Re-scanning within 5 s must not thrash.
    let res_soon = mr.step(
        ts(14),
        ModalRescueEvent::Scan {
            displays: &displays,
            active_display: &d0,
            parked_pids: &parked_pids,
            parked_windows: &parked_windows,
            listed: &listed,
        },
    );
    assert!(res_soon.is_empty());

    // After 5 s RECENT_RESTORE_WINDOW expires, remaining off-screen modals are eligible again.
    let res_after = mr.step(
        ts(10).saturating_add(RECENT_RESTORE_WINDOW),
        ModalRescueEvent::Scan {
            displays: &displays,
            active_display: &d0,
            parked_pids: &parked_pids,
            parked_windows: &parked_windows,
            listed: &listed,
        },
    );
    assert_eq!(res_after.len(), 3);

    // NoteRestored guards a window; WindowClosed removes its guard.
    assert!(mr.step(ts(20), ModalRescueEvent::NoteRestored(wid(99))).is_empty());
    assert!(mr.is_recent(wid(99), ts(22)));
    assert!(mr.step(ts(22), ModalRescueEvent::WindowClosed(wid(99))).is_empty());
    assert!(!mr.is_recent(wid(99), ts(22)));
    assert!(mr.step(ts(22), ModalRescueEvent::Clear).is_empty());
    assert_eq!(mr.recent_len(), 0);
}

#[test]
fn driver_modal_rescue_emits_ax_set_position_on_offscreen_modal() {
    let mut d = started("workspaces = 2\n[animations]\nenabled = false\n");
    let ids = open(&mut d, &[A]);
    let w0 = ids[0];

    let _ = d.command("workspace 2");
    settle(&mut d, 500);
    assert!(d.wm.park_table().is_parked_or_settling(w0));

    let from = d.effects.len();
    let modal = d.world.open_modal(0, 8, Rect::new(2000.0, 1200.0, 400.0, 240.0)).unwrap();
    settle(&mut d, 200);

    let set_pos = d.effects[from..].iter().find_map(|e| match e {
        Effect::Request(Request::Ax(AxRequest { window, op: AxOp::SetPosition(pt), .. })) if *window == modal => {
            Some(*pt)
        }
        _ => None,
    });
    let pt = set_pos.expect("off-screen modal must emit AxOp::SetPosition");
    let vis = d.world.displays().unwrap()[0].visible_area;
    assert_eq!(pt, center_on(Size::new(400.0, 240.0), vis));
    assert!(vis.contains_point(Point::new(frame(&d, modal).mid_x(), frame(&d, modal).mid_y())));
}

#[test]
fn follower_ignores_finder_desktop_click_and_non_activating_panel_key_focus() {
    let mut d = started("workspaces = 2\nfollow-app-activation = true\n[animations]\nenabled = false\n");
    d.world.apply(Op::LaunchApp(Some("com.apple.finder".into())));
    d.world.apply(Op::OpenWindow(0, A));
    d.world.apply(Op::LaunchApp(Some("com.example.editor".into())));
    d.world.apply(Op::OpenWindow(1, B));
    settle(&mut d, 2000);

    let finder_pid = d.world.user_apps()[0];
    let editor_pid = d.world.user_apps()[1];
    let _ = d.command("workspace 2");
    settle(&mut d, 1000);

    let focused_ws = |d: &mut Driver| {
        let q = d.command("list-workspaces --focused");
        d.reply(q).cloned()
    };
    assert_eq!(focused_ws(&mut d), Some(Reply::Ok("2".into())));

    // Clicking desktop wallpaper (AXDesktop focused on Finder) must not follow to workspace 1.
    d.world.set_desktop_focused(Some(finder_pid));
    d.input(Event::AppActivated(finder_pid));
    settle(&mut d, 600);
    assert_eq!(focused_ws(&mut d), Some(Reply::Ok("2".into())));
    assert!(d.logs.iter().any(|l| l.message.contains("Finder desktop is focused")));

    // Non-activating panel (Spotlight/Raycast) holding keyboard focus must block follow.
    d.world.set_desktop_focused(None);
    d.world.set_key_focus_pid(Some(pid(9999)));
    d.input(Event::AppActivated(editor_pid));
    settle(&mut d, 600);
    assert_eq!(focused_ws(&mut d), Some(Reply::Ok("2".into())));
    assert!(d.logs.iter().any(|l| l.message.contains("another process holds keyboard focus")));
}

#[test]
fn follower_suppresses_post_park_stale_focus_unless_direct_switch() {
    let mut d = started("workspaces = 2\nfollow-app-activation = true\n[animations]\nenabled = false\n");
    let _ids = open(&mut d, &[A]);
    let app0 = d.world.user_apps()[0];

    let _ = d.command("workspace 2");
    settle(&mut d, 250);
    let focused_ws = |d: &mut Driver| {
        let q = d.command("list-workspaces --focused");
        d.reply(q).cloned()
    };
    assert_eq!(focused_ws(&mut d), Some(Reply::Ok("2".into())));

    // Non-direct stale activation within POST_PARK_STALE_FOCUS (750 ms) is suppressed.
    d.input(Event::AppActivated(app0));
    settle(&mut d, 300);
    assert_eq!(focused_ws(&mut d), Some(Reply::Ok("2".into())));
    assert!(d.logs.iter().any(|l| l.message.contains("stale post-park focus")));

    // Explicit Cmd-Tab (DirectSwitch) overrides post-park stale suppression immediately.
    assert!(POST_PARK_STALE_FOCUS == Duration::from_millis(750));
    d.input(Event::AppSwitcherCommitted);
    d.input(Event::AppActivated(app0));
    settle(&mut d, 200);
    assert_eq!(focused_ws(&mut d), Some(Reply::Ok("1".into())));
}

#[test]
fn direct_switch_through_grace_follow_overrides_post_park_suppression() {
    let mut d = started("workspaces = 2\nfollow-app-activation = true\n[animations]\nenabled = false\n");
    d.world.apply(Op::LaunchApp(Some("com.example.multi".into())));
    d.world.apply(Op::OpenWindow(0, A));
    d.world.apply(Op::OpenWindow(0, B));
    settle(&mut d, 1500);
    let app0 = d.world.user_apps()[0];
    // Minimize one window of app0 so `can_direct` is false and Cmd-Tab goes through `GraceFollow`.
    d.world.apply(Op::Minimize(1, true));
    settle(&mut d, 1200);

    let _ = d.command("workspace 2");
    settle(&mut d, 250);
    let focused_ws = |d: &mut Driver| {
        let q = d.command("list-workspaces --focused");
        d.reply(q).cloned()
    };
    assert_eq!(focused_ws(&mut d), Some(Reply::Ok("2".into())));

    // Explicit Cmd-Tab within POST_PARK_STALE_FOCUS must preserve `direct = true` through GraceFollow.
    d.input(Event::AppSwitcherCommitted);
    d.input(Event::AppActivated(app0));
    settle(&mut d, 400);
    assert_eq!(focused_ws(&mut d), Some(Reply::Ok("1".into())));
}

#[test]
fn follower_suppresses_cross_display_bounce_for_1s_and_allows_after() {
    let cfg = WorldConfig {
        displays: vec![Rect::new(0.0, 0.0, 1440.0, 900.0), Rect::new(1440.0, 0.0, 1440.0, 900.0)],
        ..WorldConfig::default()
    };
    let mut d = started_with(
        cfg,
        "workspaces = 4\nfollow-app-activation = true\n[animations]\nenabled = false\n\
         [workspace-to-display]\n1 = \"Display 1\"\n2 = \"Display 1\"\n3 = \"Display 2\"\n4 = \"Display 2\"\n",
    );
    d.world.apply(Op::LaunchApp(Some("com.example.left".into())));
    d.world.apply(Op::OpenWindow(0, Rect::new(100.0, 100.0, 600.0, 400.0)));
    d.world.apply(Op::LaunchApp(Some("com.example.right".into())));
    d.world.apply(Op::OpenWindow(1, Rect::new(1540.0, 100.0, 600.0, 400.0)));
    settle(&mut d, 2000);
    let right_pid = d.world.user_apps()[1];
    let right_win = d.wm.coordinator().windows().iter().find(|w| w.pid == right_pid).unwrap().id;
    let mv = d.command(&format!("move-window-to-workspace 3 --window-id {right_win}"));
    assert!(matches!(d.reply(mv), Some(Reply::Ok(_))));
    settle(&mut d, 500);
    assert_eq!(d.wm.virtual_workspaces().workspace_of(right_win), WorkspaceNumber::new(3));

    // Park right_pid on Display 2's ws 3 by switching Display 2 to ws 4, then wait past post-park window.
    let _ = d.command("workspace 4");
    settle(&mut d, 1200);
    let active_on = |d: &Driver, uuid: &str| {
        d.wm.virtual_workspaces().display_state(&DisplayUuid::new(uuid)).and_then(|s| s.active())
    };
    assert_eq!(active_on(&d, "display-0002"), WorkspaceNumber::new(4));

    // Switch Display 1 from ws 1 -> ws 2; cross-display bounce window (1000 ms) starts now.
    let _ = d.command("workspace 2");
    settle(&mut d, 400);
    assert!(CROSS_DISPLAY_BOUNCE == Duration::from_millis(1000));

    // At +400 ms (< 1000 ms), non-direct activation of right_pid on Display 2 is suppressed.
    d.input(Event::AppActivated(right_pid));
    settle(&mut d, 400);
    assert_eq!(
        active_on(&d, "display-0002"),
        WorkspaceNumber::new(4),
        "cross-display bounce within 1 s must be suppressed"
    );
    assert!(d.logs.iter().any(|l| l.message.contains("bounce suppression")));

    // After 1000 ms has elapsed since the Display 1 switch, activation of right_pid follows to ws 3.
    settle(&mut d, 400);
    d.input(Event::AppActivated(right_pid));
    settle(&mut d, 500);
    assert_eq!(active_on(&d, "display-0002"), WorkspaceNumber::new(3));
}

#[test]
fn tab_handoff_holds_for_1s_and_rejects_not_tabs_standalone_hijack() {
    assert_eq!(TAB_HANDOFF_SETTLE, Duration::from_secs(1));
    let mut d = started("workspaces = 2\n[animations]\nenabled = false\n");
    d.world.apply(Op::LaunchApp(Some("com.example.tabs".into())));
    d.world.apply(Op::OpenWindow(0, A));
    settle(&mut d, 1500);
    let host = d.wm.coordinator().windows().ids().next().unwrap();
    let host_frame = frame(&d, host);

    d.world.apply(Op::OpenWindow(0, host_frame));
    settle(&mut d, 500);
    let newcomer = d.wm.coordinator().windows().ids().find(|&w| w != host).unwrap();
    assert!(
        matches!(
            d.wm.coordinator().tracked_windows().find(|&(id, _)| id == newcomer).map(|(_, t)| t),
            Some(Tracked::Tiling(Tile::Held { host: h, settle_cycles: 1, .. })) if *h == host
        ),
        "newcomer must still be held at 500 ms under 1 s TAB_HANDOFF_SETTLE"
    );

    // After full 1 s settle, newcomer becomes a standalone tiled window (recorded in not_tabs).
    settle(&mut d, 700);
    let ws1 = WorkspaceNumber::new(1).unwrap();
    assert_eq!(d.wm.coordinator().workspace_of(newcomer), Some(ws1));
    assert_eq!(d.wm.coordinator().workspace(ws1).unwrap().windows().len(), 2);

    // Once newcomer is standalone (in not_tabs), moving it over a departing host must NOT hijack host's tile.
    let host_tiled = frame(&d, host);
    d.world.apply(Op::Minimize(1, true));
    settle(&mut d, 1200);
    assert!(d.wm.coordinator().workspace_of(newcomer).is_none());
    d.world.apply(Op::Minimize(0, true));
    settle(&mut d, 100);
    assert!(matches!(
        d.wm.coordinator().tracked_windows().find(|&(id, _)| id == host).map(|(_, t)| t),
        Some(Tracked::Tiling(Tile::Tiled { departing: Some(_), .. }))
    ));
    d.world.apply(Op::MoveWindow(1, host_tiled));
    d.world.apply(Op::Minimize(1, false));
    settle(&mut d, 200);
    // Host must STILL own its departing tile (not replaced by standalone newcomer)!
    assert!(
        d.wm.coordinator().workspace(ws1).unwrap().windows().contains(&host),
        "previously standalone window in not_tabs must never hijack a departing host's tile"
    );
}

#[test]
fn ghostty_three_cycle_settle_preserves_tile_slot_and_split_ratio() {
    assert_eq!(GHOSTTY_SETTLE_CYCLES, 3);
    let mut d = started("workspaces = 2\n[animations]\nenabled = false\n");
    d.world.apply(Op::LaunchApp(Some("com.example.editor".into())));
    d.world.apply(Op::OpenWindow(0, A));
    d.world.apply(Op::LaunchApp(Some("com.mitchellh.ghostty".into())));
    d.world.apply(Op::OpenWindow(1, B));
    settle(&mut d, 1500);

    let ws1 = WorkspaceNumber::new(1).unwrap();
    let ghostty_host =
        d.wm.coordinator()
            .windows()
            .iter()
            .find(|w| w.bundle_id.as_deref() == Some("com.mitchellh.ghostty"))
            .unwrap()
            .id;
    let resize = d.command("resize width +200");
    assert!(matches!(d.reply(resize), Some(Reply::Ok(_))));
    settle(&mut d, 500);

    let host_frame = frame(&d, ghostty_host);
    let before_layout = d.wm.coordinator().workspace(ws1).unwrap().layout().frames[&ghostty_host];

    // Minimize/depart the Ghostty host (simulating multi-event native tab hide).
    d.world.apply(Op::Minimize(1, true));
    settle(&mut d, 200);
    assert!(matches!(
        d.wm.coordinator().tracked_windows().find(|&(id, _)| id == ghostty_host).map(|(_, t)| t),
        Some(Tracked::Tiling(Tile::Tiled { departing: Some(dep), .. })) if dep.settle_cycles == 3
    ));

    // After 1st and 2nd 1 s cycles (~2.2 s), Ghostty still holds its departing tile slot.
    settle(&mut d, 2100);
    assert!(matches!(
        d.wm.coordinator().tracked_windows().find(|&(id, _)| id == ghostty_host).map(|(_, t)| t),
        Some(Tracked::Tiling(Tile::Tiled { departing: Some(dep), .. })) if dep.settle_cycles == 1
    ));
    assert_eq!(d.wm.coordinator().workspace(ws1).unwrap().windows().len(), 2);

    // Incoming Ghostty tab replaces the departing host in-place, preserving tile slot & split ratio!
    d.world.apply(Op::OpenWindow(1, host_frame));
    settle(&mut d, 500);
    let new_tab =
        d.wm.coordinator()
            .windows()
            .iter()
            .find(|w| w.bundle_id.as_deref() == Some("com.mitchellh.ghostty") && w.id != ghostty_host)
            .unwrap()
            .id;
    let ws_after = d.wm.coordinator().workspace(ws1).unwrap();
    assert_eq!(ws_after.windows().len(), 2);
    assert!(ws_after.windows().contains(&new_tab));
    assert!(!ws_after.windows().contains(&ghostty_host));
    assert!(
        ws_after.layout().frames[&new_tab].is_close(before_layout, 1.0),
        "Ghostty tab replacement must preserve exact tile slot and asymmetric split ratio"
    );
}

#[test]
fn ghostty_held_tab_rejected_takeover_does_not_corrupt_not_tabs_invariant() {
    let mut d = started("workspaces = 2\n[animations]\nenabled = false\n");
    d.world.apply(Op::LaunchApp(Some("com.mitchellh.ghostty".into())));
    d.world.apply(Op::OpenWindow(0, A));
    settle(&mut d, 1500);
    let host = d.wm.coordinator().windows().ids().next().unwrap();
    let host_frame = frame(&d, host);

    // Open a second Ghostty window on the exact host frame -> Tile::Held with settle_cycles = 3.
    d.world.apply(Op::OpenWindow(0, host_frame));
    settle(&mut d, 150);
    let held_id = d.wm.coordinator().windows().ids().find(|&w| w != host).unwrap();
    assert!(matches!(
        d.wm.coordinator().tracked_windows().find(|&(id, _)| id == held_id).map(|(_, t)| t),
        Some(Tracked::Tiling(Tile::Held { host: h, settle_cycles: 3, .. })) if *h == host
    ));

    // Move held_id to workspace 2 so coord_take_over_tile rejects it (putting it in not_tabs + Untiled),
    // and minimize host so host is !ordered_in when held_id's cycle-1 TabRelease fires.
    let mv = d.command(&format!("move-window-to-workspace 2 --window-id {held_id}"));
    assert!(matches!(d.reply(mv), Some(Reply::Ok(_))));
    d.world.apply(Op::Minimize(0, true));
    settle(&mut d, 1500);

    // Invariants must hold cleanly and held_id must NOT be re-inserted into Tile::Held.
    assert_eq!(d.wm.check_invariants(), Ok(()));
    assert!(!matches!(
        d.wm.coordinator().tracked_windows().find(|&(id, _)| id == held_id).map(|(_, t)| t),
        Some(Tracked::Tiling(Tile::Held { .. }))
    ));
}

#[test]
fn ghostty_multi_cycle_departure_still_repairs_focus_to_successor() {
    let mut d = started("workspaces = 2\n[animations]\nenabled = false\n");
    d.world.apply(Op::LaunchApp(Some("com.example.editor".into())));
    d.world.apply(Op::OpenWindow(0, A));
    d.world.apply(Op::LaunchApp(Some("com.mitchellh.ghostty".into())));
    d.world.apply(Op::OpenWindow(1, B));
    settle(&mut d, 1500);

    let editor =
        d.wm.coordinator().windows().iter().find(|w| w.bundle_id.as_deref() == Some("com.example.editor")).unwrap().id;
    let ghostty =
        d.wm.coordinator()
            .windows()
            .iter()
            .find(|w| w.bundle_id.as_deref() == Some("com.mitchellh.ghostty"))
            .unwrap()
            .id;
    assert_eq!(d.world.focused_window(), Some(ghostty));

    // Minimize focused Ghostty -> enters 3-cycle departure with deadline = now + 3s.
    d.world.apply(Op::Minimize(1, true));
    settle(&mut d, 2100);
    // After 2 cycles, Ghostty is still departing (no premature refocus).
    assert!(matches!(
        d.wm.coordinator().tracked_windows().find(|&(id, _)| id == ghostty).map(|(_, t)| t),
        Some(Tracked::Tiling(Tile::Tiled { departing: Some(dep), .. })) if dep.settle_cycles == 1
    ));

    // After the 3rd cycle finishes, Ghostty releases and FocusTracker repairs focus to editor!
    settle(&mut d, 1500);
    assert_eq!(d.world.focused_window(), Some(editor), "refocus repair must land after Ghostty 3-cycle departure");
}
