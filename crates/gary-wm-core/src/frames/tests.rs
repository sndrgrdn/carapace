use super::*;
use crate::event::{Completion, Event, SkyEvent, SkyKind};
use crate::sim::{Driver, Op, WorldConfig};
use gary_wm_frames::{Attempts, FrameResult};
use gary_wm_types::{Rect, Size};

#[test]
fn skipped_frame_pass_does_not_poison_landed_and_recovers_on_tiler_scan() {
    let mut d = Driver::new(WorldConfig::default());
    d.world.apply(Op::WriteConfig("workspaces = 2\n[animations]\nenabled = false\n".into()));
    d.world.apply(Op::GrantAccessibility);
    d.world.apply(Op::LaunchApp(Some("com.example.a".into())));
    d.world.apply(Op::LaunchApp(Some("com.example.b".into())));
    d.world.apply(Op::OpenWindow(0, Rect::new(8.0, 40.0, 500.0, 400.0)));
    d.world.apply(Op::OpenWindow(1, Rect::new(8.0, 535.0, 1488.0, 582.0)));
    d.launch();
    for _ in 0..50 {
        if !d.deliver() {
            break;
        }
    }
    let ids = d.world.window_ids_sorted();
    let w1 = ids[1];
    let pid1 = d.wm.coordinator.windows().get(w1).unwrap().pid;
    let expected = d.wm.coordinator.workspace(WorkspaceNumber::new(1).unwrap()).unwrap().layout_arc().frames[&w1];
    let stale = Rect::new(8.0, 535.0, 1488.0, 582.0);

    // Simulate a workspace FramePass where w1 was skipped due to hang backoff, returning its stale frame.
    let mut layout_frames = BTreeMap::new();
    layout_frames.insert(w1, expected);
    let mut pids = BTreeMap::new();
    pids.insert(w1, pid1);
    let req_id =
        d.wm.frames_submit(
            PassKind::Workspace(WorkspaceNumber::new(1).unwrap()),
            Arc::new(Layout::new(layout_frames, vec![w1])),
            pids,
            None,
            &mut Vec::new(),
        )
        .unwrap();
    let job = FrameJob::new(pid1, w1, expected);
    d.input(Event::Completed(Completion::FramePass {
        id: req_id,
        results: vec![FrameResult { job, target: expected, got: Some(stale), attempts: Attempts::Skipped }],
        minimums: Vec::new(),
    }));

    // Landed MUST NOT be poisoned by the skipped stale frame, and w1 MUST be queued for recovery.
    assert!(!d.wm.frames.is_resting(w1, stale, expected));
    assert!(d.wm.frames.skipped.contains(&w1));
    assert_eq!(d.wm.check_invariants(), Ok(()));

    // Next TilerScan triggers snap recovery and clears `skipped`.
    d.wm.probe_skipped_frames();
    assert!(d.wm.frames.skipped.is_empty());
}

#[test]
fn learned_minimum_matched_noop_and_superseded_pass_never_queue_skipped_retry() {
    let mut d = Driver::new(WorldConfig::default());
    d.world.apply(Op::WriteConfig("workspaces = 2\n[animations]\nenabled = false\n".into()));
    d.world.apply(Op::GrantAccessibility);
    d.world.apply(Op::LaunchApp(Some("com.example.a".into())));
    d.world.apply(Op::OpenWindow(0, Rect::new(8.0, 40.0, 720.0, 522.0)));
    d.launch();
    for _ in 0..50 {
        if !d.deliver() {
            break;
        }
    }
    let w0 = d.world.window_ids_sorted()[0];
    let pid0 = d.wm.coordinator.windows().get(w0).unwrap().pid;
    let asked = Rect::new(8.0, 40.0, 500.0, 350.0);
    let clamped = Rect::new(8.0, 40.0, 720.0, 522.0);
    let mut layout_frames = BTreeMap::new();
    layout_frames.insert(w0, asked);
    let mut pids = BTreeMap::new();
    pids.insert(w0, pid0);

    // 1. A no-op pass whose `target` was clamped by learned minimums (`attempts = Skipped`, `r.matched() = true`)
    // must record `landed` and never mark `frames.skipped`.
    let req1 =
        d.wm.frames_submit(
            PassKind::Workspace(WorkspaceNumber::new(1).unwrap()),
            Arc::new(Layout::new(layout_frames.clone(), vec![w0])),
            pids.clone(),
            None,
            &mut Vec::new(),
        )
        .unwrap();
    d.input(Event::Completed(Completion::FramePass {
        id: req1,
        results: vec![FrameResult {
            job: FrameJob::new(pid0, w0, asked),
            target: clamped,
            got: Some(clamped),
            attempts: Attempts::Skipped,
        }],
        minimums: vec![(w0, Some(Size::new(720.0, 522.0)))],
    }));
    assert!(d.wm.frames.skipped.is_empty(), "matched learned-minimum no-op must not queue skipped retry");
    assert!(d.wm.frames.is_resting(w0, clamped, asked));
    assert_eq!(d.wm.frames.reachable_target(w0, asked), clamped);

    // 2. A superseded earlier pass completing late with `Skipped` must not wipe `landed` or queue `skipped`.
    let old_req =
        d.wm.frames_submit(
            PassKind::Workspace(WorkspaceNumber::new(1).unwrap()),
            Arc::new(Layout::new(layout_frames.clone(), vec![w0])),
            pids.clone(),
            None,
            &mut Vec::new(),
        )
        .unwrap();
    let _newer_req =
        d.wm.frames_submit(
            PassKind::Workspace(WorkspaceNumber::new(1).unwrap()),
            Arc::new(Layout::new(layout_frames, vec![w0])),
            pids,
            None,
            &mut Vec::new(),
        )
        .unwrap();
    d.input(Event::Completed(Completion::FramePass {
        id: old_req,
        results: vec![FrameResult {
            job: FrameJob::new(pid0, w0, asked),
            target: asked,
            got: Some(Rect::new(99.0, 99.0, 720.0, 522.0)),
            attempts: Attempts::Skipped,
        }],
        minimums: Vec::new(),
    }));
    assert!(d.wm.frames.skipped.is_empty(), "superseded pass must not queue skipped retry");
    assert!(d.wm.frames.is_resting(w0, clamped, asked), "superseded pass must not clear landed");
    assert_eq!(d.wm.check_invariants(), Ok(()));
}

#[test]
fn window_resize_uses_fast_frame_path_and_settles_without_spurious_sticky_lookup() {
    let mut d = Driver::new(WorldConfig::default());
    d.world.apply(Op::WriteConfig("workspaces = 2\n[animations]\nenabled = false\n".into()));
    d.world.apply(Op::GrantAccessibility);
    d.world.apply(Op::LaunchApp(Some("com.example.a".into())));
    d.world.apply(Op::OpenWindow(0, Rect::new(8.0, 40.0, 600.0, 400.0)));
    d.launch();
    for _ in 0..50 {
        if !d.deliver() {
            break;
        }
    }
    let w0 = d.world.window_ids_sorted()[0];
    let resized = Rect::new(8.0, 40.0, 750.0, 500.0);
    d.world.apply(Op::MoveWindow(0, resized));
    let _ = d.input(Event::WindowServer(SkyEvent {
        kind: SkyKind::WindowResize,
        window: Some(w0),
        pid: None,
        space: None,
    }));
    assert_eq!(d.wm.coordinator.windows().get(w0).unwrap().frame, resized);
    assert_eq!(d.wm.check_invariants(), Ok(()));
}
