#![cfg(test)]

use std::time::Duration;

use gary_wm_core::model::{DisplayInfo, DisplayUuid, SpaceInfo, SpaceKind};
use gary_wm_core::parking::{
    COVER_HEIGHT, COVER_WIDTH, EXEMPT_WINDOW, PARK_CONFIRM_TOLERANCE, PARK_SETTLE_GRACE, PARK_SLIVER, ParkAction,
    ParkEvent, ParkState, ParkTable, ParkedPlacement, ParkingCorner, REPARK_ATTEMPT_LIMIT, RESTORE_CONFIRM_TOLERANCE,
    UNHIDE_GRACE, active_cover_rects, is_parked_at, order_back_to_front, plan_park,
};
use gary_wm_core::time::Instant;
use gary_wm_core::timer::Tokens;
use gary_wm_types::{Rect, Size, SpaceId, WindowId};

fn wid(n: u32) -> WindowId {
    WindowId::new(n).unwrap()
}

fn sid(n: u64) -> SpaceId {
    SpaceId::new(n).unwrap()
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
    std_display("D1", "Main", true, 0.0, 0.0, 1440.0, 900.0)
}

fn t(secs: u64) -> Instant {
    Instant::from_nanos(secs.saturating_mul(1_000_000_000))
}

fn run_strikes(table: &mut ParkTable, start: Instant, w: WindowId, planned: ParkedPlacement, d: &DisplayInfo) {
    let on_screen = Rect::new(100.0, 100.0, 600.0, 400.0);
    assert_eq!(
        table.step(start, ParkEvent::ParkRequested { window: w, planned, display: d.uuid.clone() }),
        vec![ParkAction::WritePark { window: w, planned }]
    );
    for strike in 1..=REPARK_ATTEMPT_LIMIT {
        let now = start.saturating_add(Duration::from_secs(u64::from(strike) * 3));
        let fx = table.step(now, ParkEvent::ObservedFrame { window: w, frame: on_screen, display: d.clone() });
        if strike < REPARK_ATTEMPT_LIMIT {
            assert_eq!(fx, vec![ParkAction::WritePark { window: w, planned }]);
        } else {
            assert_eq!(fx, vec![ParkAction::RehomeToVisible(w)]);
        }
    }
}

#[test]
fn plan_park_single_monitor_prefers_bottom_right_with_zero_bleed() {
    let d = main_display();
    let p = plan_park(Size::new(800.0, 600.0), &d, std::slice::from_ref(&d));
    assert_eq!(p.corner, ParkingCorner::BottomRight);
    assert_eq!(p.bleed_area, 0.0);
    assert_eq!(p.frame, Rect::new(1440.0 - PARK_SLIVER, 900.0 - PARK_SLIVER, 800.0, 600.0));
    assert_eq!(p.swept, Rect::new(1438.0, 300.0, 800.0, 1198.0));
}

#[test]
fn plan_park_horizontal_side_by_side_avoids_adjacent_display() {
    let left = std_display("L", "Left", true, 0.0, 0.0, 1440.0, 900.0);
    let right = std_display("R", "Right", false, 1440.0, 0.0, 1440.0, 900.0);
    let all = [left.clone(), right.clone()];

    let pl = plan_park(Size::new(800.0, 600.0), &left, &all);
    assert_eq!((pl.corner, pl.bleed_area), (ParkingCorner::BottomLeft, 0.0));
    let pr = plan_park(Size::new(800.0, 600.0), &right, &all);
    assert_eq!((pr.corner, pr.bleed_area), (ParkingCorner::BottomRight, 0.0));
}

#[test]
fn plan_park_vertical_stacked_avoids_bottom_display() {
    let top = std_display("T", "Top", true, 0.0, 0.0, 1440.0, 900.0);
    let bot = display("B", "Bottom", false, Rect::new(0.0, 900.0, 1440.0, 900.0), Rect::new(0.0, 900.0, 1440.0, 900.0));
    let all = [top.clone(), bot.clone()];

    let pt = plan_park(Size::new(800.0, 600.0), &top, &all);
    assert_eq!((pt.corner, pt.bleed_area), (ParkingCorner::TopRight, 0.0));
    assert_eq!(pt.frame, Rect::new(1438.0, 25.0, 800.0, 600.0));

    let pb = plan_park(Size::new(800.0, 600.0), &bot, &all);
    assert_eq!((pb.corner, pb.bleed_area), (ParkingCorner::BottomRight, 0.0));
}

#[test]
fn plan_park_staggered_l_shape_catches_appkit_swept_bleed() {
    let main = std_display("M", "Main", true, 0.0, 0.0, 1440.0, 900.0);
    let upper_right = std_display("UR", "UpperRight", false, 1440.0, 0.0, 1440.0, 500.0);
    let p = plan_park(Size::new(800.0, 600.0), &main, &[main.clone(), upper_right]);
    assert_eq!((p.corner, p.bleed_area), (ParkingCorner::BottomLeft, 0.0));
}

#[test]
fn plan_park_three_horizontal_monitors_uses_bottom_edge_fallback() {
    let left = std_display("L", "Left", false, -1440.0, 0.0, 1440.0, 900.0);
    let center = std_display("C", "Center", true, 0.0, 0.0, 1440.0, 900.0);
    let right = std_display("R", "Right", false, 1440.0, 0.0, 1440.0, 900.0);
    let p = plan_park(Size::new(800.0, 600.0), &center, &[left, center.clone(), right]);
    assert_eq!((p.corner, p.bleed_area), (ParkingCorner::BottomEdge, 0.0));
    assert!(p.frame.min_x() >= center.visible_area.min_x());
    assert!(p.frame.max_x() <= center.visible_area.max_x());
    assert_eq!(p.frame.min_y(), center.visible_area.max_y() - PARK_SLIVER);
}

#[test]
fn plan_park_fixed_dock_edges_avoid_dock_and_anchor_off_visible_area() {
    let full = Rect::new(0.0, 0.0, 1440.0, 900.0);
    let bottom_dock = display("BD", "BottomDock", true, full, Rect::new(0.0, 25.0, 1440.0, 800.0));
    let pb = plan_park(Size::new(500.0, 400.0), &bottom_dock, std::slice::from_ref(&bottom_dock));
    assert_eq!((pb.corner, pb.frame.min_y()), (ParkingCorner::TopRight, 25.0));

    let right_dock = display("RD", "RightDock", true, full, Rect::new(0.0, 25.0, 1360.0, 875.0));
    let pr = plan_park(Size::new(500.0, 400.0), &right_dock, std::slice::from_ref(&right_dock));
    assert_eq!((pr.corner, pr.frame.max_x()), (ParkingCorner::BottomLeft, PARK_SLIVER));

    let left_dock = display("LD", "LeftDock", true, full, Rect::new(80.0, 25.0, 1360.0, 875.0));
    let blocker = std_display("R", "Right", false, 1440.0, 0.0, 1440.0, 900.0);
    let pl = plan_park(Size::new(500.0, 400.0), &left_dock, &[left_dock.clone(), blocker]);
    assert_eq!((pl.corner, pl.frame.min_y()), (ParkingCorner::BottomEdge, 900.0 - PARK_SLIVER));
}

#[test]
fn is_parked_at_accepts_exact_and_upward_y_clamp_and_rejects_onscreen_and_non_finite() {
    let d = display("D1", "Main", true, Rect::new(0.0, 0.0, 1440.0, 900.0), Rect::new(0.0, 25.0, 1440.0, 875.0));
    let planned = plan_park(Size::new(800.0, 600.0), &d, std::slice::from_ref(&d));

    assert!(is_parked_at(planned.frame, &planned, &d));
    assert!(is_parked_at(
        Rect::new(planned.frame.min_x() + PARK_CONFIRM_TOLERANCE, planned.frame.min_y() - 1.5, 800.0, 600.0),
        &planned,
        &d
    ));
    assert!(is_parked_at(Rect::new(planned.frame.min_x(), 225.0, 800.0, 600.0), &planned, &d));
    assert!(is_parked_at(Rect::new(planned.frame.min_x(), 25.0, 800.0, 600.0), &planned, &d));

    assert!(!is_parked_at(Rect::new(100.0, 225.0, 800.0, 600.0), &planned, &d));
    assert!(!is_parked_at(Rect::new(1600.0, 225.0, 800.0, 600.0), &planned, &d));
    assert!(!is_parked_at(Rect::new(planned.frame.min_x(), 10.0, 800.0, 600.0), &planned, &d));
    assert!(!is_parked_at(Rect::NULL, &planned, &d));
    assert!(!is_parked_at(Rect::new(f64::NAN, 225.0, 800.0, 600.0), &planned, &d));
    assert!(!is_parked_at(Rect::new(planned.frame.min_x(), 225.0, f64::INFINITY, 600.0), &planned, &d));
    assert!(!is_parked_at(Rect::new(f64::MAX, 225.0, f64::MAX, 600.0), &planned, &d));
}

#[test]
fn active_cover_rects_computes_corner_strips_and_bottom_edge() {
    let d = main_display();
    let mk = |corner, frame| ParkedPlacement { corner, frame, swept: frame, bleed_area: 0.0 };
    let items = [
        mk(ParkingCorner::BottomRight, Rect::new(1438.0, 898.0, 400.0, 300.0)),
        mk(ParkingCorner::BottomLeft, Rect::new(-398.0, 898.0, 400.0, 300.0)),
        mk(ParkingCorner::TopRight, Rect::new(1438.0, 25.0, 400.0, 300.0)),
        mk(ParkingCorner::TopLeft, Rect::new(-398.0, 25.0, 400.0, 300.0)),
        mk(ParkingCorner::BottomEdge, Rect::new(200.0, 898.0, 300.0, 200.0)),
        mk(ParkingCorner::BottomEdge, Rect::new(400.0, 898.0, 400.0, 200.0)),
    ];
    let refs: Vec<_> = items.iter().map(|p| (&d, p)).collect();
    let covers = active_cover_rects(&refs);
    assert_eq!(
        covers.get(&(d.uuid.clone(), ParkingCorner::BottomRight)),
        Some(&Rect::new(1440.0 - COVER_WIDTH, 900.0 - COVER_HEIGHT, COVER_WIDTH, COVER_HEIGHT))
    );
    assert_eq!(
        covers.get(&(d.uuid.clone(), ParkingCorner::BottomLeft)),
        Some(&Rect::new(0.0, 900.0 - COVER_HEIGHT, COVER_WIDTH, COVER_HEIGHT))
    );
    assert_eq!(
        covers.get(&(d.uuid.clone(), ParkingCorner::TopRight)),
        Some(&Rect::new(1440.0 - COVER_WIDTH, 25.0, COVER_WIDTH, COVER_HEIGHT))
    );
    assert_eq!(
        covers.get(&(d.uuid.clone(), ParkingCorner::TopLeft)),
        Some(&Rect::new(0.0, 25.0, COVER_WIDTH, COVER_HEIGHT))
    );
    assert_eq!(
        covers.get(&(d.uuid.clone(), ParkingCorner::BottomEdge)),
        Some(&Rect::new(200.0, 900.0 - COVER_WIDTH, 600.0, COVER_WIDTH))
    );
}

#[test]
fn order_back_to_front_preserves_z_order_and_deduplicates() {
    assert_eq!(
        order_back_to_front(&[wid(1), wid(2), wid(3), wid(4), wid(2)], &[wid(2), wid(9), wid(1), wid(3)]),
        vec![wid(4), wid(3), wid(1), wid(2)]
    );
}

#[test]
fn park_table_settle_grace_ignores_early_noise_and_confirms_parked() {
    let d = main_display();
    let planned = plan_park(Size::new(600.0, 400.0), &d, std::slice::from_ref(&d));
    let on_screen = Rect::new(100.0, 100.0, 600.0, 400.0);

    let mut table = ParkTable::new();
    let tokens = Tokens::new();
    assert_eq!(
        table.step(t(10), ParkEvent::ParkRequested { window: wid(1), planned, display: d.uuid.clone() }),
        vec![ParkAction::WritePark { window: wid(1), planned }]
    );
    assert!(
        table
            .step(
                t(10).saturating_add(PARK_SETTLE_GRACE - Duration::from_millis(1)),
                ParkEvent::ObservedFrame { window: wid(1), frame: on_screen, display: d.clone() },
            )
            .is_empty()
    );
    assert!(matches!(table.state(wid(1)), Some(ParkState::Settling { attempts: 0, .. })));
    assert!(
        table
            .step(t(11), ParkEvent::ObservedFrame { window: wid(1), frame: planned.frame, display: d.clone() })
            .is_empty()
    );
    assert_eq!(table.state(wid(1)), Some(&ParkState::Parked { planned, display: d.uuid, attempts: 0 }));
    assert_eq!(table.check_invariants(&tokens), Ok(()));
}

#[test]
fn park_table_unhide_grace_shields_parked_windows_until_expiry() {
    let d = main_display();
    let planned = plan_park(Size::new(600.0, 400.0), &d, std::slice::from_ref(&d));
    let on_screen = Rect::new(100.0, 100.0, 600.0, 400.0);

    let mut table = ParkTable::new();
    assert_eq!(
        table.step(t(0), ParkEvent::ParkRequested { window: wid(1), planned, display: d.uuid.clone() }),
        vec![ParkAction::WritePark { window: wid(1), planned }]
    );
    assert!(
        table
            .step(t(1), ParkEvent::ObservedFrame { window: wid(1), frame: planned.frame, display: d.clone() })
            .is_empty()
    );
    assert!(table.step(t(5), ParkEvent::AppUnhidden).is_empty());
    assert_eq!(table.unhide_grace_until(), Some(t(5).saturating_add(UNHIDE_GRACE)));

    assert!(
        table
            .step(
                t(5).saturating_add(UNHIDE_GRACE - Duration::from_millis(1)),
                ParkEvent::ObservedFrame { window: wid(1), frame: on_screen, display: d.clone() },
            )
            .is_empty()
    );
    assert_eq!(
        table.step(
            t(5).saturating_add(UNHIDE_GRACE),
            ParkEvent::ObservedFrame { window: wid(1), frame: on_screen, display: d },
        ),
        vec![ParkAction::WritePark { window: wid(1), planned }]
    );
    assert!(matches!(table.state(wid(1)), Some(ParkState::Settling { attempts: 1, .. })));
}

#[test]
fn park_table_three_strikes_rehomes_and_repeat_within_window_exempts() {
    let d = main_display();
    let planned = plan_park(Size::new(600.0, 400.0), &d, std::slice::from_ref(&d));
    let on_screen = Rect::new(100.0, 100.0, 600.0, 400.0);

    let mut table = ParkTable::new();
    let tokens = Tokens::new();
    run_strikes(&mut table, t(0), wid(1), planned, &d);
    assert_eq!(table.state(wid(1)), None);
    let first_truce = table.last_truce_at(wid(1)).unwrap();

    run_strikes(&mut table, first_truce.saturating_add(EXEMPT_WINDOW + Duration::from_secs(10)), wid(1), planned, &d);
    assert!(!table.is_exempt(wid(1)));
    let second_truce = table.last_truce_at(wid(1)).unwrap();

    let soon = second_truce.saturating_add(Duration::from_secs(30));
    run_strikes(&mut table, soon, wid(1), planned, &d);
    assert!(table.is_exempt(wid(1)));
    assert!(
        table
            .step(
                soon.saturating_add(Duration::from_secs(50)),
                ParkEvent::ParkRequested { window: wid(1), planned, display: d.uuid }
            )
            .is_empty()
    );
    assert!(
        table
            .step(
                soon.saturating_add(Duration::from_secs(51)),
                ParkEvent::UnparkRequested { window: wid(1), target: on_screen }
            )
            .is_empty()
    );
    assert_eq!(table.check_invariants(&tokens), Ok(()));
}

#[test]
fn park_table_restore_confirmation_topology_reset_and_close() {
    let d = main_display();
    let planned = plan_park(Size::new(600.0, 400.0), &d, std::slice::from_ref(&d));
    let target = Rect::new(100.0, 100.0, 600.0, 400.0);

    let mut table = ParkTable::new();
    let tokens = Tokens::new();
    assert_eq!(
        table.step(t(0), ParkEvent::ParkRequested { window: wid(1), planned, display: d.uuid.clone() }),
        vec![ParkAction::WritePark { window: wid(1), planned }]
    );
    assert_eq!(
        table.step(t(3), ParkEvent::ObservedFrame { window: wid(1), frame: target, display: d.clone() }),
        vec![ParkAction::WritePark { window: wid(1), planned }]
    );
    assert!(matches!(table.state(wid(1)), Some(ParkState::Settling { attempts: 1, .. })));

    assert!(table.step(t(4), ParkEvent::TopologyChanged).is_empty());
    assert!(matches!(table.state(wid(1)), Some(ParkState::Settling { attempts: 0, .. })));

    assert_eq!(
        table.step(t(5), ParkEvent::UnparkRequested { window: wid(1), target }),
        vec![ParkAction::WriteRestore { window: wid(1), target }]
    );
    let far = Rect::new(100.0 + RESTORE_CONFIRM_TOLERANCE + 1.0, 100.0, 600.0, 400.0);
    assert!(table.step(t(6), ParkEvent::ObservedFrame { window: wid(1), frame: far, display: d.clone() }).is_empty());
    assert!(matches!(table.state(wid(1)), Some(ParkState::Restoring { .. })));

    let near = Rect::new(100.0 + RESTORE_CONFIRM_TOLERANCE, 100.0, 600.0, 400.0);
    assert!(table.step(t(7), ParkEvent::ObservedFrame { window: wid(1), frame: near, display: d.clone() }).is_empty());
    assert_eq!(table.state(wid(1)), None);

    assert_eq!(
        table.step(t(8), ParkEvent::ParkRequested { window: wid(2), planned, display: d.uuid }),
        vec![ParkAction::WritePark { window: wid(2), planned }]
    );
    assert!(table.step(t(9), ParkEvent::WindowClosed(wid(2))).is_empty());
    assert_eq!(table.state(wid(2)), None);
    assert_eq!(table.check_invariants(&tokens), Ok(()));
}
