use std::sync::Arc;

use gary_wm_commands::{Command, ThemeCommand};
use gary_wm_config::gary::GaryPalette;
use gary_wm_config::theme::{ColorSpec, ThemeKey, ThemeSelection, ThemeTable, Themes, hex};
use gary_wm_config::{Borders, Color, Config};
use gary_wm_core::effect::Reply;
use gary_wm_core::theme::{AppearanceSample, Theme, ThemeConfig, ThemeEvent};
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum HostileGaryCase {
    InsetsHostileJson(u8),
    ZeroWidthBlankCommands(u8),
    ThemeSetGaryColor(u8),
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

pub(super) fn check_hostile_gary(case: HostileGaryCase) -> Result<(), Failure> {
    match case {
        HostileGaryCase::InsetsHostileJson(kind) => check_hostile_insets_json(kind),
        HostileGaryCase::ZeroWidthBlankCommands(kind) => check_zero_width_commands(kind),
        HostileGaryCase::ThemeSetGaryColor(kind) => check_theme_set_gary(kind),
    }
}

fn check_hostile_insets_json(kind: u8) -> Result<(), Failure> {
    match kind % 10 {
        0 => {
            // Missing pid is valid -> pid: None, displays populated.
            let p = gary_wm_config::gary::parse_insets(r#"{"displays":{"*":{"top":32}}}"#)
                .ok_or_else(|| Failure::assert("insets-missing-pid-valid", "returned None"))?;
            if p.pid.is_some() || p.for_display(1, "").top != 32 {
                return Err(Failure::assert(
                    "insets-missing-pid-fields",
                    format!("unexpected {p:?}"),
                ));
            }
        }
        1 => {
            // Null pid is valid -> pid: None.
            let p = gary_wm_config::gary::parse_insets(
                r#"{"pid":null,"displays":{"cg-2":{"bottom":24}}}"#,
            )
            .ok_or_else(|| Failure::assert("insets-null-pid-valid", "returned None"))?;
            if p.pid.is_some() || p.for_display(2, "").bottom != 24 {
                return Err(Failure::assert(
                    "insets-null-pid-fields",
                    format!("unexpected {p:?}"),
                ));
            }
        }
        2 => {
            // Zero, negative, u32-overflow, u64-overflow, string pid MUST all be rejected!
            for bad_pid in [
                "0",
                "-1",
                "4294967296",
                "18446744073709551616",
                "\"123\"",
                "true",
                "[]",
                "{}",
            ] {
                let raw = format!(r#"{{"pid":{bad_pid},"displays":{{"*":{{"top":32}}}}}}"#);
                if let Some(p) = gary_wm_config::gary::parse_insets(&raw) {
                    return Err(Failure::assert(
                        "insets-reject-bad-pid",
                        format!("bad pid {bad_pid} unexpectedly parsed as {p:?}"),
                    ));
                }
            }
        }
        3 => {
            // Negative, huge (> MAX_BAR_HEIGHT), overflow-to-inf, and non-numeric edges sanitize to 0!
            let raw = r#"{"pid":77,"displays":{"cg-1":{"top":-5,"bottom":10001,"left":1e309,"right":"abc"},"cg-2":{"top":null,"bottom":true,"left":{},"right":[]}}}"#;
            let p = gary_wm_config::gary::parse_insets(raw)
                .ok_or_else(|| Failure::assert("insets-sanitize-edges-parses", "returned None"))?;
            if !p.displays.is_empty() {
                return Err(Failure::assert(
                    "insets-invalid-edges-omitted",
                    format!("expected empty displays after sanitizing bad edges, got {p:?}"),
                ));
            }
        }
        4 => {
            // Non-JSON NaN/Infinity tokens MUST be rejected!
            for raw in [
                r#"{"pid":7,"displays":{"cg-1":{"top":NaN}}}"#,
                r#"{"pid":7,"displays":{"cg-1":{"top":Infinity}}}"#,
                r#"{"pid":7,"displays":{"cg-1":{"top":-Infinity}}}"#,
                r#"{"pid":7,"displays":{"cg-1":{"top":32}}} trailing"#,
            ] {
                if let Some(p) = gary_wm_config::gary::parse_insets(raw) {
                    return Err(Failure::assert(
                        "insets-reject-non-json-tokens",
                        format!("invalid JSON {raw} parsed as {p:?}"),
                    ));
                }
            }
        }
        5 => {
            // Fractional edges round cleanly and mix with bad sibling edges safely.
            let raw = r#"{"pid":42,"displays":{"cg-1":{"top":32.4,"bottom":15.6,"left":-9,"right":99999}}}"#;
            let p = gary_wm_config::gary::parse_insets(raw)
                .ok_or_else(|| Failure::assert("insets-round-edges", "returned None"))?;
            let ins = p.for_display(1, "");
            if ins.top != 32 || ins.bottom != 16 || ins.left != 0 || ins.right != 0 {
                return Err(Failure::assert(
                    "insets-round-values",
                    format!("unexpected rounded insets {ins:?}"),
                ));
            }
        }
        6 => {
            // Deeply nested JSON (> MAX_JSON_DEPTH = 128) MUST return None without stack overflow!
            let deep = format!("{}{}{}", "{\"x\":".repeat(140), "0", "}".repeat(140));
            if gary_wm_config::gary::parse_insets(&deep).is_some() {
                return Err(Failure::assert(
                    "insets-reject-deep-nesting",
                    "deep JSON > 128 levels unexpectedly parsed",
                ));
            }
        }
        7 => {
            // Missing or non-object `displays` MUST return None.
            for raw in [
                r#"{"pid":1}"#,
                r#"{"pid":1,"displays":null}"#,
                r#"{"pid":1,"displays":[]}"#,
                r#"{"pid":1,"displays":"cg-1"}"#,
            ] {
                if gary_wm_config::gary::parse_insets(raw).is_some() {
                    return Err(Failure::assert(
                        "insets-require-displays-object",
                        format!("{raw} unexpectedly parsed"),
                    ));
                }
            }
        }
        8 => {
            // Non-object display entry is ignored; valid sibling preserved.
            let raw = r#"{"pid":1,"displays":{"cg-1":"bad","UUID-X":{"left":20},"*":{"top":10}}}"#;
            let p = gary_wm_config::gary::parse_insets(raw)
                .ok_or_else(|| Failure::assert("insets-mixed-displays", "returned None"))?;
            if p.for_display(1, "UUID-X").left != 20 || p.for_display(9, "").top != 10 {
                return Err(Failure::assert(
                    "insets-precedence",
                    format!("unexpected precedence result: {p:?}"),
                ));
            }
        }
        _ => {
            // Boundary MAX_BAR_HEIGHT = 10_000 is accepted; 10_000.1 is rejected to 0.
            let raw = r#"{"pid":1,"displays":{"cg-1":{"top":10000,"bottom":10000.1}}}"#;
            let p = gary_wm_config::gary::parse_insets(raw)
                .ok_or_else(|| Failure::assert("insets-max-boundary", "returned None"))?;
            let ins = p.for_display(1, "");
            if ins.top != 10_000 || ins.bottom != 0 {
                return Err(Failure::assert(
                    "insets-max-boundary-values",
                    format!("unexpected boundary insets {ins:?}"),
                ));
            }
        }
    }
    Ok(())
}

fn check_zero_width_commands(kind: u8) -> Result<(), Failure> {
    let docs = [
        "[mode.main]\n'alt-a' = \"\u{200b} \u{200b}\"\n",
        "[mode.main]\n'alt-a' = ['focus left', \"\u{200b} \u{200b}\"]\n",
        "[[rules]]\napp-id = 'com.test.app'\nrun = [\"\u{200b} \u{200b}\"]\n",
        "[hooks]\nstartup = [\"\u{200b} \u{200b}\"]\n",
        "[triggers]\nmy-trig = [\"\u{200b} \u{200b}\"]\n",
        "[mode.main]\n'alt-a' = \"\u{a0}\u{200b}\u{3000}\"\n",
    ];
    let doc = docs[usize::from(kind) % docs.len()];
    match Config::parse(doc) {
        Ok(cfg) => Err(Failure::assert(
            "config-rejects-zwsp-blank-command",
            format!("Config::parse accepted zero-width blank command in {doc:?}: {cfg:?}"),
        )),
        Err(err) => {
            if err.message.is_empty() {
                return Err(Failure::assert(
                    "config-zwsp-err-nonempty",
                    "ConfigError had empty message",
                ));
            }
            Ok(())
        }
    }
}

fn check_theme_set_gary(kind: u8) -> Result<(), Failure> {
    let palette =
        GaryPalette::parse("mode = 'dark'\naccent = '#112233'\ncustom_glow = '#445566'\n");
    let sys_accent = Color::rgb(0.9, 0.1, 0.1);
    let mut theme = Theme::new();
    let cfg = Arc::new(ThemeConfig {
        borders: Borders::default(),
        base: ThemeTable::default(),
        themes: Themes::default(),
        selection: ThemeSelection::default(),
        gary_palette: palette,
    });
    let _ = theme.step(ThemeEvent::Config(cfg));
    let _ = theme.step(ThemeEvent::Launched(AppearanceSample {
        dark: true,
        accent: sys_accent,
        increase_contrast: false,
    }));

    match kind % 6 {
        0 => {
            // Present key without opacity
            let Command::Theme(cmd) = Command::parse("theme set active-color gary:custom_glow")
                .map_err(|e| Failure::assert("parse-theme-set-gary-present", format!("{e}")))?
            else {
                return Err(Failure::assert("expected-theme-cmd", "not Theme"));
            };
            let out = theme.step(ThemeEvent::Command(cmd));
            if !out.warnings.is_empty() {
                return Err(Failure::assert(
                    "gary-present-no-warnings",
                    format!("unexpected warnings: {:?}", out.warnings),
                ));
            }
            let got = hex(theme.resolved().expect("running").active_color);
            if got != "#445566ff" {
                return Err(Failure::assert(
                    "gary-present-resolves-exact",
                    format!("expected #445566ff, got {got}"),
                ));
            }
        }
        1 => {
            // Present key WITH opacity
            let Command::Theme(cmd) = Command::parse("theme set active-color gary:accent/0.5")
                .map_err(|e| Failure::assert("parse-theme-set-gary-alpha", format!("{e}")))?
            else {
                return Err(Failure::assert("expected-theme-cmd", "not Theme"));
            };
            let out = theme.step(ThemeEvent::Command(cmd));
            if !out.warnings.is_empty() {
                return Err(Failure::assert(
                    "gary-alpha-no-warnings",
                    format!("unexpected warnings: {:?}", out.warnings),
                ));
            }
            let c = theme.resolved().expect("running").active_color;
            if hex(c) != "#11223380" {
                return Err(Failure::assert(
                    "gary-alpha-resolves-exact",
                    format!("expected #11223380, got {}", hex(c)),
                ));
            }
        }
        2 => {
            // Missing key -> falls back to system accent AND emits warning!
            let Command::Theme(cmd) = Command::parse("theme set active-color gary:nonexistent_key")
                .map_err(|e| Failure::assert("parse-theme-set-gary-missing", format!("{e}")))?
            else {
                return Err(Failure::assert("expected-theme-cmd", "not Theme"));
            };
            let out = theme.step(ThemeEvent::Command(cmd));
            if !out.warnings.iter().any(|w| w.contains("nonexistent_key")) {
                return Err(Failure::assert(
                    "gary-missing-emits-warning",
                    format!("expected warning for missing key, got {:?}", out.warnings),
                ));
            }
            let got = theme.resolved().expect("running").active_color;
            if got != sys_accent {
                return Err(Failure::assert(
                    "gary-missing-falls-back-accent",
                    format!("expected fallback {sys_accent:?}, got {got:?}"),
                ));
            }
        }
        3 => {
            // Missing key with opacity -> still falls back and warns!
            let Command::Theme(cmd) =
                Command::parse("theme set active-color gary:no_such_key/0.25").map_err(|e| {
                    Failure::assert("parse-theme-set-gary-missing-alpha", format!("{e}"))
                })?
            else {
                return Err(Failure::assert("expected-theme-cmd", "not Theme"));
            };
            let out = theme.step(ThemeEvent::Command(cmd));
            if out.warnings.is_empty() {
                return Err(Failure::assert(
                    "gary-missing-alpha-warns",
                    "expected warning for missing key with opacity",
                ));
            }
            if theme.resolved().expect("running").active_color != sys_accent {
                return Err(Failure::assert(
                    "gary-missing-alpha-fallback",
                    "expected system accent fallback",
                ));
            }
        }
        4 => {
            // Query JSON roundtrip after `theme set active-color gary:custom_glow/0.5`
            let Command::Theme(cmd) = Command::parse("theme set active-color gary:custom_glow/0.5")
                .map_err(|e| Failure::assert("parse-theme-query", format!("{e}")))?
            else {
                return Err(Failure::assert("expected-theme-cmd", "not Theme"));
            };
            let _ = theme.step(ThemeEvent::Command(cmd));
            let q = theme.step(ThemeEvent::Command(ThemeCommand::Query));
            let Some(Reply::Ok(json)) = q.reply else {
                return Err(Failure::assert("theme-query-ok", format!("{:?}", q.reply)));
            };
            let val: serde_json::Value = serde_json::from_str(&json)
                .map_err(|e| Failure::assert("theme-query-valid-json", format!("{e}: {json}")))?;
            if val["overrides"]["active-color"] != "gary:custom_glow/0.5"
                || val["resolved"]["active-color"] != "#44556680"
            {
                return Err(Failure::assert(
                    "theme-query-gary-fields",
                    format!("unexpected query JSON: {val}"),
                ));
            }
        }
        _ => {
            // Hostile / invalid gary: specs MUST be rejected by Command::parse and ColorSpec::parse!
            let long_key = format!("gary:{}", "a".repeat(49));
            for bad in [
                "gary:",
                "gary:/0.5",
                "gary:bad!key",
                "gary:accent/1.5",
                "gary:accent/-0.1",
                "gary:accent/nan",
                "gary:accent/inf",
                "gary:accent/",
                &long_key,
            ] {
                if ColorSpec::parse(bad).is_ok() {
                    return Err(Failure::assert(
                        "colorspec-rejects-invalid-gary",
                        format!("ColorSpec::parse accepted invalid {bad:?}"),
                    ));
                }
                if Command::parse(&format!("theme set active-color {bad}")).is_ok() {
                    return Err(Failure::assert(
                        "command-rejects-invalid-gary",
                        format!("Command::parse accepted invalid {bad:?}"),
                    ));
                }
                if ThemeKey::ActiveColor.parse(bad).is_ok() {
                    return Err(Failure::assert(
                        "themekey-rejects-invalid-gary",
                        format!("ThemeKey::parse accepted invalid {bad:?}"),
                    ));
                }
            }
        }
    }
    theme
        .check_invariants()
        .map_err(|v| Failure::assert("theme-gary-invariants", format!("{v:?}")))?;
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
    for kind in 0..10 {
        c.push(Choice::exact(TccAction::CheckHostileGary(
            HostileGaryCase::InsetsHostileJson(kind),
        )));
    }
    for kind in 0..6 {
        c.push(Choice::exact(TccAction::CheckHostileGary(
            HostileGaryCase::ZeroWidthBlankCommands(kind),
        )));
    }
    for kind in 0..6 {
        c.push(Choice::exact(TccAction::CheckHostileGary(
            HostileGaryCase::ThemeSetGaryColor(kind),
        )));
    }
}
