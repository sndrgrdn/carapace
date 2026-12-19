use gary_wm_types::Rect;
use serde::{Deserialize, Serialize};
use tear_host::{Choice, Failure};

use super::TccAction;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InsetsCase {
    pub vis_top: i16,
    pub vis_bottom: i16,
    pub bar_top: i16,
    pub bar_bottom: i16,
    pub bar_left: i16,
    pub bar_right: i16,
    pub pid: u32,
    pub hostile: bool,
}

pub(super) fn check_gary_insets(c: InsetsCase) -> Result<(), Failure> {
    let InsetsCase {
        vis_top,
        vis_bottom,
        bar_top,
        bar_bottom,
        bar_left,
        bar_right,
        pid,
        hostile,
    } = c;
    let frame = Rect::new(0.0, 0.0, 1728.0, 1117.0);
    let vt = f64::from(vis_top.clamp(0, 120));
    let vb = f64::from(vis_bottom.clamp(0, 120));
    let visible = Rect::new(0.0, vt, 1728.0, 1117.0 - vt - vb);
    let json = if hostile {
        format!(
            r#"{{"pid":{pid},"displays":{{"cg-1":{{"top":{bar_top},"bottom":{bar_bottom},"left":{bar_left},"right":{bar_right}}}}}}}"#
        )
    } else {
        let (t, b, l, r) = (
            bar_top.max(0),
            bar_bottom.max(0),
            bar_left.max(0),
            bar_right.max(0),
        );
        format!(
            r#"{{"pid":{},"displays":{{"cg-1":{{"top":{t},"bottom":{b},"left":{l},"right":{r}}}}}}}"#,
            pid.max(1)
        )
    };
    if let Some(parsed) = gary_wm_config::gary::parse_insets(&json) {
        let ins = parsed.for_display(1, "UUID-1");
        let out = gary_wm_core::displays::apply_screen_insets(frame, visible, ins);
        if out.min_x() < visible.min_x()
            || out.min_y() < visible.min_y()
            || out.max_x() > visible.max_x()
            || out.max_y() > visible.max_y()
        {
            return Err(Failure::assert(
                "insets-stay-within-visible",
                format!("out {out:?} escaped visible {visible:?}"),
            ));
        }
        if out.width() <= 1.0 || out.height() <= 1.0 {
            return Err(Failure::assert(
                "insets-non-degenerate",
                format!("out {out:?} collapsed for {ins:?}"),
            ));
        }
        let idem = gary_wm_core::displays::apply_screen_insets(frame, out, ins);
        if idem != out {
            return Err(Failure::assert(
                "insets-idempotent",
                format!("second pass {idem:?} != {out:?}"),
            ));
        }
        let exp_top = vt.max(ins.top.max(0) as f64);
        if exp_top + vb.max(ins.bottom.max(0) as f64) < frame.height() - 1.0
            && f64::from(ins.left.max(0) as i32) + f64::from(ins.right.max(0) as i32)
                < frame.width() - 1.0
            && (out.min_y() - exp_top).abs() > 1e-6
        {
            return Err(Failure::assert(
                "insets-union-max-top",
                format!(
                    "expected top {exp_top}, got {} (vis={vt}, ins={ins:?})",
                    out.min_y()
                ),
            ));
        }
    } else if !hostile {
        return Err(Failure::assert(
            "insets-valid-json-must-parse",
            format!("failed to parse valid insets JSON: {json}"),
        ));
    }
    Ok(())
}

pub(super) fn push_inset_choices(c: &mut Vec<Choice<TccAction>>) {
    for &(vt, vb, bt, bb, bl, br, pid, hostile) in &[
        (32, 0, 32, 0, 0, 0, 1001, false),
        (32, 0, 44, 0, 0, 0, 1002, false),
        (0, 0, 32, 0, 0, 0, 1003, false),
        (25, 0, 32, 0, 0, 0, 1004, false),
        (0, 48, 32, 56, 40, 0, 1005, false),
        (32, 0, 9500, 0, 0, 0, 1006, false),
        (0, 0, -10, 0, 0, 0, 0, true),
    ] {
        c.push(Choice::exact(TccAction::CheckGaryInsets(InsetsCase {
            vis_top: vt,
            vis_bottom: vb,
            bar_top: bt,
            bar_bottom: bb,
            bar_left: bl,
            bar_right: br,
            pid,
            hostile,
        })));
    }
}
