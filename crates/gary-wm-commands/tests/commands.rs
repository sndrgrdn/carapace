#![cfg(test)]

use std::collections::{BTreeMap, BTreeSet};

use gary_wm_commands::cli_docs::REFERENCE;
use gary_wm_commands::*;
use gary_wm_config::Config;
use gary_wm_types::WindowId;

fn p(t: &str) -> Command {
    Command::parse(t).unwrap_or_else(|e| panic!("{t}: {e}"))
}

#[test]
fn commands_errors_schema_and_config_check() {
    let lines = "\
workspace 1\nworkspace-back-and-forth\nmove-window-to-workspace 2 --follow --window-id 7\n\
move-window-to-display next\nfocus left --boundaries all-monitors-outer-frame --boundaries-action fail\n\
focus-monitor next\nmove left\njoin-with left\nresize smart +10\nlayout floating tiling --window-id 7\n\
fullscreen\nflatten-workspace-tree\nbalance-sizes\nretile\nclear-minimum-sizes\nmode main\n\
reload-config\nenable on\ntheme set width 2.5\n\
list-workspaces --monitor all --format '%{monitor-id}:%{workspace}'\n\
list-windows --workspace 1 focused --app-id com.apple.Safari\nlist-monitors --focused no\n\
list-displays\nlist-modes --current\nlist-themes --json\ndebug-state\n\
exec-and-forget echo hi\nsubscribe focus-changed theme-changed trigger workspaces\n\
trigger night-shift ROOM=4 title='a b'";
    let mut names = BTreeSet::new();
    for l in lines.lines() {
        let cmd = p(l);
        assert!(p(&cmd.to_string()) == cmd, "{l}");
        names.insert(l.split(' ').next().unwrap());
    }
    assert!(names == REFERENCE.iter().map(Doc::name).collect());
    let eqs = "move-window-to-workspace --follow 3 --window-id 7|move-window-to-workspace 3 --follow --window-id 7\n\
focus down --wrap-around|focus down --boundaries-action wrap-around-the-workspace\n\
list-windows --all --app-id x|list-windows --all --app-bundle-id x\n\
list-monitors --focused|list-displays --focused\nworkspace +3|workspace 3";
    for row in eqs.lines() {
        let (a, b) = row.split_once('|').unwrap();
        assert!(p(a) == p(b), "{a}");
    }
    assert!(p("move-window-to-workspace 3 --window-id 7").window() == WindowId::new(7));
    assert!(Ordinal::new(0).is_none() && Ordinal::new(1) == Some(Ordinal::ONE));
    assert!(Ordinal::MAX.get() == i64::MAX);
    assert!(Command::parse("layout tiles --window-id -0").is_err());
    assert!(p("theme set width 2") != p("theme set active-width 2"));
    assert!(ModeName::new("e\u{301}") == ModeName::new("\u{e9}"));
    let errs = "|empty command\n\
workspace zero|can't parse 'workspace zero', expected 'workspace <number|prev|next>'\n\
focus left --boundaries-action wrap-around-all-monitors|wrap-around-all-monitors needs --boundaries all-monitors-outer-frame\n\
theme set width -1|width: must be a finite number, 0 or more\n\
theme set colour #fff|unknown theme key 'colour', expected one of: active-color, inactive-color, width, active-width\n\
subscribe nope|unknown event 'nope', expected one of: startup, workspace-changing, workspace-changed, focus-changed, focused-display-changed, mode-changed, display-changed, theme-changed, trigger, workspaces\n\
trigger t novalue|'novalue' is not KEY=VALUE\n\
trigger t k=1 K=2|'K' names the same variable as an earlier key";
    for row in errs.lines() {
        let (t, exp) = row.split_once('|').unwrap();
        let e = Command::parse(t).expect_err(t);
        assert!(e.input() == t && e.to_string().contains(exp), "{t}: {e}");
    }
    let unk = Command::parse("frobnicate").unwrap_err().to_string();
    assert!(unk.starts_with("unknown command 'frobnicate', expected one of: "));
    assert!(REFERENCE.iter().all(|d| unk.contains(d.name())));
    let fmt = Format::<WindowVariable>::parse("%{window-id}%{right-padding}").unwrap();
    let row = |id: &str| BTreeMap::from([(WindowVariable::WindowId, id.to_owned())]);
    assert!(fmt.render(&[row("7"), row("123")]) == "7  \n123");
    let combining = Format::<WorkspaceVariable>::parse("%{workspace}\u{FE0F}\u{20E3}").unwrap();
    assert_eq!(
        combining.render(&[BTreeMap::from([(WorkspaceVariable::Workspace, "1".into())])]),
        "1\u{FE0F}\u{20E3}"
    );
    let acute = Format::<WindowVariable>::parse("%{window-id}\u{301}").unwrap();
    assert_eq!(
        acute.render(&[BTreeMap::from([(WindowVariable::WindowId, "9".into())])]),
        "9\u{301}"
    );
    assert!(
        Format::<WindowVariable>::parse("%{\u{301}window-id}")
            .unwrap_err()
            .to_string()
            .contains("unknown format variable '%{\u{301}window-id}'")
    );
    assert_eq!(
        p("'exec-and-forget' echo hi"),
        Command::ExecAndForget(ShellCommand::new("echo hi").unwrap())
    );
    assert_eq!(
        p("exec-and-forget \u{301}x"),
        Command::ExecAndForget(ShellCommand::new("\u{301}x").unwrap())
    );
    let raw = include_str!("../../../docs/schemas/gary-wm.json");
    let s: serde_json::Value = serde_json::from_str(raw).unwrap();
    let pat = s["definitions"]["command"]["pattern"].as_str().unwrap();
    let re = fancy_regex::Regex::new(pat).unwrap();
    let ok = REFERENCE.iter().all(|d| re.is_match(d.syntax).unwrap());
    assert!(ok && !re.is_match("fly left").unwrap());
    assert!(check_config(Config::shipped()).is_empty());
    let def = check_config(&Config::default());
    assert!(def[0].level() == FindingLevel::Warning && def[0].message().contains("[mode.main]"));
    let toml = "[hooks]\ntheme-changed = ['theme --json', 'bogus']\ndisplay-changed = 'mode nope'\n\
         [triggers]\nnight = ['theme night', 'mode nope', 'subscribe nope']\n\
         [mode.main]\nalt-h = 'fly left'\n[mode.resize]\nesc = 'mode main'";
    let fs = check_config(&Config::parse(toml).unwrap());
    let head = |f: &ConfigFinding| f.message().split(':').next().unwrap_or("").to_owned();
    let pl: Vec<_> = fs.iter().map(head).collect();
    let exp =
        "mode.main.alt-h,hooks.display-changed,hooks.theme-changed,triggers.night,triggers.night";
    assert!(pl.join(",") == exp && fs[4].message().contains("unknown event 'nope'"));
}

#[test]
fn theme_set_gary_palette_colors() {
    use gary_wm_config::theme::{ColorSpec, GaryKey, ThemeSetting};

    let cmd = p("theme set active-color gary:accent/0.67");
    assert_eq!(
        cmd,
        Command::Theme(ThemeCommand::Set(ThemeSetting::ActiveColor(
            ColorSpec::Gary {
                key: GaryKey::new("accent").expect("key"),
                alpha: Some(0.67),
            }
        )))
    );
    assert_eq!(cmd.to_string(), "theme set active-color gary:accent/0.67");
    assert_eq!(p(&cmd.to_string()), cmd);

    let muted = p("theme set inactive-color gary:muted");
    assert_eq!(muted.to_string(), "theme set inactive-color gary:muted");
    assert_eq!(p(&muted.to_string()), muted);

    let neg_zero = p("theme set active-color gary:accent/-0");
    assert_eq!(neg_zero.to_string(), "theme set active-color gary:accent/0");
    assert_eq!(p(&neg_zero.to_string()), neg_zero);

    let bad_gary = Command::parse("theme set active-color gary:").unwrap_err();
    assert!(bad_gary.to_string().contains("Gary palette colour"));

    let bad_opacity = Command::parse("theme set active-color gary:accent/2").unwrap_err();
    assert!(
        bad_opacity
            .to_string()
            .contains("opacity must be a number from 0 to 1")
    );

    let bad_red = Command::parse("theme set active-color red").unwrap_err();
    assert!(
        bad_red
            .to_string()
            .contains("expected '#rrggbb', '#rrggbbaa', 'accent' or 'accent/<opacity>'")
    );

    let bad_accent = Command::parse("theme set active-color accent/2").unwrap_err();
    assert!(
        bad_accent
            .to_string()
            .contains("the accent's opacity must be a number from 0 to 1")
    );

    let cfg = Config::parse(
        "[mode.main]\nalt-t = 'theme set active-color gary:accent/0.67'\n\
         [hooks]\ntheme-changed = 'theme set inactive-color gary:muted'\n",
    )
    .expect("config");
    assert!(check_config(&cfg).is_empty());
}
