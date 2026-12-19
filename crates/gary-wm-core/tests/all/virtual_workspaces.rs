#![cfg(test)]

use std::collections::{BTreeMap, BTreeSet};

use gary_wm_config::{Config, MonitorPattern, NonEmpty, WorkspaceNumber};
use gary_wm_core::model::{DisplayInfo, DisplayUuid, SpaceInfo, SpaceKind};
use gary_wm_core::virtual_ws::{DisplayWorkspaces, ReconcileDelta, SwitchError, VirtualWorkspaces};
use gary_wm_types::{Rect, SpaceId, WindowId};

fn wid(n: u32) -> WindowId {
    WindowId::new(n).unwrap()
}

fn ws(n: u64) -> WorkspaceNumber {
    WorkspaceNumber::new(n).unwrap()
}

fn sid(n: u64) -> SpaceId {
    SpaceId::new(n).unwrap()
}

fn display(uuid: &str, name: &str, main: bool, frame: Rect, visible_area: Rect, fullscreen: bool) -> DisplayInfo {
    let user_space = SpaceInfo { id: sid(1), kind: SpaceKind::User };
    let fs_space = SpaceInfo { id: sid(2), kind: SpaceKind::Fullscreen };
    DisplayInfo {
        uuid: DisplayUuid::new(uuid),
        id: 1,
        frame,
        visible_area,
        main,
        spaces: vec![user_space, fs_space],
        current: Some(if fullscreen { fs_space.id } else { user_space.id }),
        name: name.to_owned(),
        backing_scale: 2.0,
    }
}

fn std_display(uuid: &str, name: &str, main: bool, x: f64, y: f64, w: f64, h: f64) -> DisplayInfo {
    display(uuid, name, main, Rect::new(x, y, w, h), Rect::new(x, y + 25.0, w, h - 25.0), false)
}

fn main_display() -> DisplayInfo {
    std_display("D1", "Main", true, 0.0, 0.0, 1440.0, 900.0)
}

fn config_with(workspaces: u64, rules: &[(u64, &str)]) -> Config {
    Config {
        workspaces: ws(workspaces),
        workspace_displays: rules.iter().map(|&(n, pat)| (ws(n), NonEmpty::one(MonitorPattern::new(pat)))).collect(),
        ..Config::default()
    }
}

#[test]
fn virtual_ws_disconnect_and_replug_tracks_and_restores_orphans() {
    let main = std_display("MAIN", "Built-in", true, 0.0, 0.0, 1440.0, 900.0);
    let ext = std_display("EXT", "Studio Display", false, 1440.0, 0.0, 2560.0, 1440.0);
    let cfg = config_with(4, &[(3, "Studio"), (4, "Studio")]);

    let mut vws = VirtualWorkspaces::new();
    let d1 = vws.reconcile_displays(&[main.clone(), ext.clone()], &cfg);
    assert_eq!(
        (vws.display_of(ws(1)), vws.display_of(ws(3)), vws.display_of(ws(4))),
        (Some(&main.uuid), Some(&ext.uuid), Some(&ext.uuid))
    );
    assert!(vws.orphaned_from().is_empty());
    assert_eq!(d1.newly_visible, BTreeSet::from([ws(1), ws(3)]));

    let d2 = vws.reconcile_displays(std::slice::from_ref(&main), &cfg);
    assert_eq!((vws.display_of(ws(3)), vws.display_of(ws(4))), (Some(&main.uuid), Some(&main.uuid)));
    assert_eq!(d2.orphaned, BTreeMap::from([(ws(3), ext.uuid.clone()), (ws(4), ext.uuid.clone())]));
    assert_eq!(vws.orphaned_from(), &d2.orphaned);
    assert_eq!(d2.newly_hidden, BTreeSet::from([ws(3)]));

    let d3 = vws.reconcile_displays(&[main.clone(), ext.clone()], &cfg);
    assert_eq!((vws.display_of(ws(3)), vws.display_of(ws(4))), (Some(&ext.uuid), Some(&ext.uuid)));
    assert_eq!(d3.restored, BTreeMap::from([(ws(3), ext.uuid.clone()), (ws(4), ext.uuid.clone())]));
    assert!(vws.orphaned_from().is_empty());
    assert_eq!(d3.newly_visible, BTreeSet::from([ws(3)]));
    assert_eq!(vws.check_invariants(), Ok(()));

    let before_idem = vws.clone();
    let d4 = vws.reconcile_displays(&[main, ext], &cfg);
    assert_eq!(d4, ReconcileDelta::default());
    assert_eq!(vws, before_idem);
}

#[test]
fn virtual_ws_replug_with_changed_main_drops_stale_orphan_and_is_idempotent() {
    let d1_main = std_display("D1", "Built-in", true, 0.0, 0.0, 1440.0, 900.0);
    let d2_sec = std_display("D2", "External", false, 1440.0, 0.0, 2560.0, 1440.0);
    let d2_main = std_display("D2", "External", true, 1440.0, 0.0, 2560.0, 1440.0);
    let d1_sec = std_display("D1", "Built-in", false, 0.0, 0.0, 1440.0, 900.0);
    let cfg = config_with(2, &[]);

    let mut vws = VirtualWorkspaces::new();
    assert_eq!(vws.reconcile_displays(&[d1_main, d2_sec], &cfg).newly_visible, BTreeSet::from([ws(1)]));
    assert_eq!(vws.display_of(ws(1)), Some(&DisplayUuid::new("D1")));

    let disc = vws.reconcile_displays(std::slice::from_ref(&d2_main), &cfg);
    assert_eq!(disc.orphaned.get(&ws(1)), Some(&DisplayUuid::new("D1")));

    let replug = vws.reconcile_displays(&[d2_main.clone(), d1_sec.clone()], &cfg);
    assert_eq!(vws.display_of(ws(1)), Some(&DisplayUuid::new("D2")));
    assert!(replug.restored.is_empty());
    assert!(vws.orphaned_from().is_empty());
    assert_eq!(vws.check_invariants(), Ok(()));

    let snap = vws.clone();
    let second = vws.reconcile_displays(&[d2_main, d1_sec], &cfg);
    assert_eq!(second, ReconcileDelta::default());
    assert_eq!(vws, snap);
}

#[test]
fn virtual_ws_reconcile_focus_stays_coherent_when_focused_workspace_becomes_inactive() {
    let main = std_display("MAIN", "Built-in", true, 0.0, 0.0, 1440.0, 900.0);
    let ext = std_display("EXT", "Studio", false, 1440.0, 0.0, 2560.0, 1440.0);
    let cfg = config_with(4, &[(3, "Studio"), (4, "Studio")]);

    let mut vws = VirtualWorkspaces::new();
    assert_eq!(vws.reconcile_displays(&[main.clone(), ext], &cfg).newly_visible, BTreeSet::from([ws(1), ws(3)]));
    let _ = vws.switch(ws(2)).unwrap();
    let _ = vws.switch(ws(3)).unwrap();
    assert_eq!(vws.last_focused_workspace(), Some((ws(3), ws(2))));

    assert_eq!(vws.reconcile_displays(std::slice::from_ref(&main), &cfg).newly_hidden, BTreeSet::from([ws(3)]));
    assert_eq!(vws.display_state(&main.uuid).unwrap().active(), Some(ws(2)));
    assert_eq!(vws.focused_workspace(), Some(ws(2)));
    assert!(vws.is_active_workspace(ws(2)));
    assert_eq!(vws.check_invariants(), Ok(()));
}

#[test]
fn virtual_ws_native_fullscreen_suspends_switching_and_visibility() {
    let normal = main_display();
    let mut fs_disp = main_display();
    fs_disp.current = Some(sid(2));
    let cfg = config_with(3, &[]);

    let mut vws = VirtualWorkspaces::new();
    assert_eq!(vws.reconcile_displays(std::slice::from_ref(&normal), &cfg).newly_visible, BTreeSet::from([ws(1)]));
    assert!(vws.assign_window(wid(10), ws(1)));
    assert!(vws.is_window_visible(wid(10)));

    let delta_enter = vws.reconcile_displays(std::slice::from_ref(&fs_disp), &cfg);
    assert_eq!(delta_enter.newly_hidden, BTreeSet::from([ws(1)]));
    assert!(!vws.is_window_visible(wid(10)));
    assert_eq!(vws.parked_windows(), BTreeSet::from([wid(10)]));
    assert_eq!(vws.switch(ws(2)), Err(SwitchError::DisplayInFullscreen(fs_disp.uuid.clone())));

    let delta_exit = vws.reconcile_displays(std::slice::from_ref(&normal), &cfg);
    assert_eq!(delta_exit.newly_visible, BTreeSet::from([ws(1)]));
    assert!(vws.is_window_visible(wid(10)));
    assert!(vws.switch(ws(2)).is_ok());
    assert_eq!(vws.check_invariants(), Ok(()));
}

#[test]
fn virtual_ws_step_on_display_does_not_wrap() {
    let d = main_display();
    let mut vws = VirtualWorkspaces::new();
    assert_eq!(
        vws.reconcile_displays(std::slice::from_ref(&d), &config_with(3, &[])).newly_visible,
        BTreeSet::from([ws(1)])
    );

    assert_eq!(vws.step_on_display(&d.uuid, false), None);
    assert_eq!(vws.step_on_display(&d.uuid, true), Some(ws(2)));
    let _ = vws.switch(ws(2)).unwrap();
    assert_eq!(vws.step_on_display(&d.uuid, false), Some(ws(1)));
    assert_eq!(vws.step_on_display(&d.uuid, true), Some(ws(3)));
    let _ = vws.switch(ws(3)).unwrap();
    assert_eq!(vws.step_on_display(&d.uuid, true), None);
}

#[test]
fn virtual_ws_back_and_forth_single_and_cross_display() {
    let main = std_display("M", "Main", true, 0.0, 0.0, 1440.0, 900.0);
    let ext = std_display("E", "Ext", false, 1440.0, 0.0, 1440.0, 900.0);
    let mut vws = VirtualWorkspaces::new();
    assert_eq!(
        vws.reconcile_displays(&[main, ext], &config_with(4, &[(3, "Ext"), (4, "Ext")])).newly_visible,
        BTreeSet::from([ws(1), ws(3)])
    );
    assert_eq!(vws.back_and_forth(), Err(SwitchError::NoPreviousWorkspace));
    assert!(vws.assign_window(wid(1), ws(1)) && vws.assign_window(wid(2), ws(2)));

    let out = vws.switch(ws(2)).unwrap();
    assert_eq!((out.from, out.to, out.show, out.park), (Some(ws(1)), ws(2), vec![wid(2)], vec![wid(1)]));
    assert_eq!(vws.last_focused_workspace(), Some((ws(2), ws(1))));

    let cross = vws.switch(ws(3)).unwrap();
    assert_eq!((cross.from, cross.to), (Some(ws(3)), ws(3)));
    assert!(cross.show.is_empty() && cross.park.is_empty());
    assert_eq!(vws.last_focused_workspace(), Some((ws(3), ws(2))));

    assert_eq!(vws.back_and_forth().unwrap().to, ws(2));
    assert_eq!(vws.last_focused_workspace(), Some((ws(2), ws(3))));
    assert_eq!(vws.check_invariants(), Ok(()));
}

#[test]
fn virtual_ws_shrinking_config_migrates_windows_and_snapshot_restores() {
    let d = main_display();
    let mut vws = VirtualWorkspaces::new();
    assert_eq!(
        vws.reconcile_displays(std::slice::from_ref(&d), &config_with(5, &[])).newly_visible,
        BTreeSet::from([ws(1)])
    );
    assert!(vws.assign_window(wid(1), ws(2)) && vws.assign_window(wid(2), ws(4)) && vws.assign_window(wid(3), ws(5)));
    let _ = vws.switch(ws(2)).unwrap();
    let _ = vws.switch(ws(5)).unwrap();

    let snap = vws.snapshot();
    let delta = vws.reconcile_displays(std::slice::from_ref(&d), &config_with(2, &[]));
    assert_eq!(vws.workspace_count(), 2);
    assert_eq!(
        vws.display_state(&d.uuid).unwrap().workspaces,
        DisplayWorkspaces::Pair { active: ws(1), previous: ws(2) }
    );
    assert_eq!(
        (vws.workspace_of(wid(1)), vws.workspace_of(wid(2)), vws.workspace_of(wid(3))),
        (Some(ws(2)), Some(ws(1)), Some(ws(1)))
    );
    assert_eq!(delta.migrated_windows, BTreeMap::from([(wid(2), (ws(4), ws(1))), (wid(3), (ws(5), ws(1)))]));
    assert_eq!(vws.check_invariants(), Ok(()));

    vws.restore_snapshot(snap);
    assert_eq!(
        (vws.workspace_count(), vws.workspace_of(wid(3)), vws.display_state(&d.uuid).unwrap().active()),
        (5, Some(ws(5)), Some(ws(5)))
    );
    assert_eq!(vws.check_invariants(), Ok(()));
}
