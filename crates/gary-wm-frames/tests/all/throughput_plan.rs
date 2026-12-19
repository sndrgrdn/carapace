#![cfg(test)]

use gary_wm_frames::{
    BOTTOM_EDGE_UNDERSHOOT_MARGIN, SHRINK_UNDERSHOOT, ShrinkUndershoot, WriteOp, WritePlanOptions,
    plan_frame_write_with_options, plan_frame_write_with_policy,
};
use gary_wm_types::{Rect, Size};

#[test]
fn bottom_edge_undershoot_targets_only_bottom_edge_and_retries() {
    let policy = ShrinkUndershoot::bottom_edge(1080.0);
    assert_eq!(
        policy,
        ShrinkUndershoot::BottomEdge {
            display_max_y: 1080.0,
            margin: BOTTOM_EDGE_UNDERSHOOT_MARGIN,
        }
    );

    let mid_prev = Rect::new(100.0, 100.0, 800.0, 600.0);
    let mid_shrink_h = Rect::new(100.0, 100.0, 800.0, 400.0);
    assert_eq!(
        plan_frame_write_with_policy(Some(mid_prev), mid_shrink_h, policy),
        vec![WriteOp::Size(mid_shrink_h.size)]
    );

    let mid_shrink_move = Rect::new(50.0, 100.0, 600.0, 400.0);
    assert_eq!(
        plan_frame_write_with_policy(Some(mid_prev), mid_shrink_move, policy),
        vec![
            WriteOp::Size(mid_shrink_move.size),
            WriteOp::Position(mid_shrink_move.origin),
        ]
    );

    let full_height = Rect::new(0.0, 0.0, 800.0, 1080.0);
    let top_half = Rect::new(0.0, 0.0, 800.0, 540.0);
    assert_eq!(
        plan_frame_write_with_policy(Some(full_height), top_half, policy),
        vec![
            WriteOp::Size(Size::new(800.0, 540.0 - SHRINK_UNDERSHOOT)),
            WriteOp::Size(top_half.size),
        ]
    );

    let mid_to_bottom_prev = Rect::new(0.0, 0.0, 800.0, 800.0);
    let bottom_target = Rect::new(0.0, 480.0, 800.0, 600.0);
    assert_eq!(
        plan_frame_write_with_policy(Some(mid_to_bottom_prev), bottom_target, policy),
        vec![
            WriteOp::Size(Size::new(800.0, 600.0 - SHRINK_UNDERSHOOT)),
            WriteOp::Position(bottom_target.origin),
            WriteOp::Size(bottom_target.size),
        ]
    );

    let bottom_shrink_w_only = Rect::new(0.0, 0.0, 400.0, 1080.0);
    assert_eq!(
        plan_frame_write_with_policy(Some(full_height), bottom_shrink_w_only, policy),
        vec![WriteOp::Size(bottom_shrink_w_only.size)]
    );

    let bottom_shrink_both = Rect::new(0.0, 0.0, 400.0, 900.0);
    assert_eq!(
        plan_frame_write_with_policy(Some(full_height), bottom_shrink_both, policy),
        vec![
            WriteOp::Size(Size::new(400.0, 900.0 - SHRINK_UNDERSHOOT)),
            WriteOp::Size(bottom_shrink_both.size),
        ]
    );

    let retry_bottom = Rect::new(0.0, 540.0, 800.0, 540.0);
    assert_eq!(
        plan_frame_write_with_policy(None, retry_bottom, policy),
        vec![
            WriteOp::Size(Size::new(800.0, 540.0 - SHRINK_UNDERSHOOT)),
            WriteOp::Position(retry_bottom.origin),
            WriteOp::Size(retry_bottom.size),
        ]
    );

    let nan_prev = Rect::new(f64::NAN, 0.0, 800.0, 600.0);
    assert_eq!(
        plan_frame_write_with_policy(Some(nan_prev), retry_bottom, policy),
        vec![
            WriteOp::Size(Size::new(800.0, 540.0 - SHRINK_UNDERSHOOT)),
            WriteOp::Position(retry_bottom.origin),
            WriteOp::Size(retry_bottom.size),
        ]
    );

    let retry_mid = Rect::new(0.0, 100.0, 800.0, 400.0);
    assert_eq!(
        plan_frame_write_with_policy(None, retry_mid, policy),
        vec![
            WriteOp::Size(retry_mid.size),
            WriteOp::Position(retry_mid.origin),
            WriteOp::Size(retry_mid.size),
        ]
    );

    let at_upper_boundary = Rect::new(0.0, 532.0, 800.0, 500.0);
    let just_outside_upper = Rect::new(0.0, 531.9, 800.0, 500.0);
    assert_eq!(
        plan_frame_write_with_policy(None, at_upper_boundary, policy)[0],
        WriteOp::Size(Size::new(800.0, 500.0 - SHRINK_UNDERSHOOT))
    );
    assert_eq!(
        plan_frame_write_with_policy(None, just_outside_upper, policy)[0],
        WriteOp::Size(just_outside_upper.size)
    );

    let neg_margin = ShrinkUndershoot::BottomEdge {
        display_max_y: 1080.0,
        margin: -1.0,
    };
    let nan_edge = ShrinkUndershoot::BottomEdge {
        display_max_y: f64::NAN,
        margin: 48.0,
    };
    assert_eq!(
        plan_frame_write_with_policy(None, retry_bottom, neg_margin)[0],
        WriteOp::Size(retry_bottom.size)
    );
    assert_eq!(
        plan_frame_write_with_policy(None, retry_bottom, nan_edge)[0],
        WriteOp::Size(retry_bottom.size)
    );
}

#[test]
fn trailing_position_on_grow_appends_position_only_for_pure_grows() {
    let base = Rect::new(100.0, 200.0, 800.0, 600.0);
    let opts = WritePlanOptions::new().with_trailing_position_on_grow(true);

    let same_origin_grow = Rect::new(100.0, 200.0, 900.0, 700.0);
    assert_eq!(
        plan_frame_write_with_options(Some(base), same_origin_grow, opts),
        vec![
            WriteOp::Size(same_origin_grow.size),
            WriteOp::Position(same_origin_grow.origin),
        ]
    );

    let grow_with_move = Rect::new(20.0, 40.0, 900.0, 700.0);
    assert_eq!(
        plan_frame_write_with_options(Some(base), grow_with_move, opts),
        vec![
            WriteOp::Position(grow_with_move.origin),
            WriteOp::Size(grow_with_move.size),
            WriteOp::Position(grow_with_move.origin),
        ]
    );

    let same_origin_shrink = Rect::new(100.0, 200.0, 700.0, 500.0);
    assert_eq!(
        plan_frame_write_with_options(Some(base), same_origin_shrink, opts),
        vec![WriteOp::Size(same_origin_shrink.size)]
    );

    let shrink_with_move = Rect::new(20.0, 40.0, 700.0, 500.0);
    assert_eq!(
        plan_frame_write_with_options(Some(base), shrink_with_move, opts),
        vec![
            WriteOp::Size(shrink_with_move.size),
            WriteOp::Position(shrink_with_move.origin),
        ]
    );

    let move_only = Rect::new(20.0, 40.0, 800.0, 600.0);
    assert_eq!(
        plan_frame_write_with_options(Some(base), move_only, opts),
        vec![WriteOp::Position(move_only.origin)]
    );
    assert!(plan_frame_write_with_options(Some(base), base, opts).is_empty());
}
