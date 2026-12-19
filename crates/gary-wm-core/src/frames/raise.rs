use crate::effect::Effect;
use crate::ports::{FocusRequest, Request};
use gary_wm_frames::{FrameWrites, LatestPasses, PassId, Permit};
use gary_wm_layout::Layout;
use gary_wm_types::{Pid, Rect, WindowId};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq)]
pub struct RaisePlan {
    pub pass: PassId,
    pub permit: Permit,
    pub frames: BTreeMap<WindowId, Rect>,
    pub order: Vec<WindowId>,
    pub pids: BTreeMap<WindowId, Pid>,
    pub front: Option<WindowId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Turn {
    pub on_screen: Vec<WindowId>,
    pub focused: Option<WindowId>,
    pub focused_owner: Option<Pid>,
}

pub fn raise_at_turn(
    plan: &RaisePlan,
    writes: &FrameWrites,
    passes: &LatestPasses,
    read: impl FnOnce() -> Turn,
) -> Vec<(Pid, WindowId)> {
    if !writes.allows(plan.permit) || !passes.is_latest(plan.pass, &plan.order) {
        return Vec::new();
    }
    let turn = read();
    let mut ids = Layout::new(plan.frames.clone(), plan.order.clone()).raises(&turn.on_screen);
    if ids.is_empty() {
        return Vec::new();
    }
    if let Some(front) = plan.front
        && let Some(&pid) = plan.pids.get(&front)
        && ids.last() != Some(&front)
        && ids.iter().any(|id| plan.pids.get(id) == Some(&pid))
    {
        ids.retain(|&id| id != front);
        ids.push(front);
    }
    if let Some(focused) = turn.focused
        && Some(focused) != plan.front
        && ids.iter().any(|id| plan.pids.get(id).is_some_and(|&pid| Some(pid) == turn.focused_owner))
    {
        return Vec::new();
    }
    ids.iter().filter_map(|id| plan.pids.get(id).map(|&pid| (pid, *id))).collect()
}

pub(super) fn raise_effect(
    layout: &Layout,
    pids: &BTreeMap<WindowId, Pid>,
    front: Option<WindowId>,
    pass: PassId,
    permit: Permit,
) -> Option<Effect> {
    layout.has_overlaps().then(|| {
        Effect::Request(Request::Focus(FocusRequest::Raise(RaisePlan {
            pass,
            permit,
            frames: layout.frames.clone(),
            order: layout.order.clone(),
            pids: pids.clone(),
            front,
        })))
    })
}
