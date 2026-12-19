#![cfg(test)]

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroUsize;
use std::time::Duration;

use gary_wm_config::theme::{ColorSpec, GaryKey, ThemeKey, ThemeName, ThemeSetting, Themes};
use gary_wm_config::triggers::{TriggerKey, TriggerName};
use gary_wm_config::watcher::fake::{FakeDriver, FakeFilesystem};
use gary_wm_config::*;

fn ok(s: &str) -> Config {
    Config::parse(s).expect("ok")
}

#[test]
fn config_plans_and_watcher() {
    let c = ok(DEFAULT_TOML);
    assert!(
        c == *Config::shipped() && c.start_at_login && !c.status_item && c.workspaces.get() == 5
    );
    assert!((c.rules.len(), c.bindings.len()) == (1, 38));
    let mut bare = c.clone();
    (bare.rules, bare.bindings) = (Vec::new(), BTreeMap::new());
    assert!(bare == Config::default() && ok("") == Config::default());
    let doc = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/configuration.md");
    let text = std::fs::read_to_string(doc).expect("docs");
    let s = text.find("## Default config\n").expect("sec") + 18;
    let o = s + text[s..].find("```toml\n").expect("open") + 8;
    assert!(&text[o..o + text[o..].find("\n```").expect("end")] == DEFAULT_TOML);

    let c = ok(
        "start-at-login = false\nstatus-item = true\nworkspaces = 3\ndefault-layout = 'accordion'\n\
         fullscreen-width = 0.8\nlone-window-width = 0.75\n\
         [gaps]\ninner = { horizontal = 8, vertical = -1 }\nouter = { top = 44, left = -8 }\n\
         [display.main]\ngaps.outer.top = 1\n[display.built-in]\ngaps.outer.top = 2\n\
         [display.secondary]\ngaps.outer.top = 3\n\
         [borders]\nwidth = 3\nactive-width = 5\nactive-color = '#e1e3e4'\n\
         inactive-color = 'accent/0.5'\norder = 'above'\nexclude-apps = ['com.skip']\n\
         [theme]\nlight = 'paper'\ndark = 'night'\nhigh-contrast = 'night'\n\
         [themes.paper]\nactive-color = 'accent'\ninactive-color = '#c0c0c080'\nwidth = 3\n\
         [themes.night]\nactive-width = 2\n[hooks]\nstartup = 'exec-and-forget start'\n\
         [triggers]\nnight = 'theme night'\n[[rules]]\napp-id = 'com.a'\nrun = 'layout floating'\n\
         [bindings]\nalt-h = 'focus left'\n[workspace-to-display]\n3 = 'secondary'\n2 = ['main', 'dell']\n",
    );
    let bi = Monitor::new("Built-in Retina Display", true, 2);
    let dl = Monitor::new("DELL U2720Q", false, 2);
    let paper = ThemeName::new("paper").expect("p");
    let tw = c.themes.get(&paper).and_then(|t| t.get(ThemeKey::Width));
    let tn = TriggerName::new("night").expect("n");
    assert!(
        !c.start_at_login && c.status_item && c.workspaces.get() == 3 && c.fullscreen_width == 0.8
    );
    assert!(c.default_layout == LayoutKind::Accordion && c.lone_window_share().get() == 0.75);
    assert!(c.warnings.len() == 2 && c.warnings[0].fix == Some(ConfigFix::new("-1", "0")));
    assert!((c.gaps_for(&bi).outer.top, c.gaps_for(&dl).outer.top) == (2, 3));
    assert!(MonitorPattern::new("built-in").specificity() == 8);
    assert!(MonitorPattern::new("main").specificity() == -1);
    assert!(c.borders.width == 3.0 && c.borders.order == BorderOrder::Above);
    assert!(c.border_specs.inactive_color == Some(ColorSpec::Accent { alpha: 0.5 }));
    assert!(c.borders.style(Some("com.skip")).is_none());
    assert!(c.borders.style(None).map(|s| s.width(Focus::Focused)) == Some(5.0));
    assert!(c.theme.for_appearance(false, false) == Some(&paper));
    assert!(c.theme.for_appearance(true, true).map(ThemeName::as_str) == Some("night"));
    assert!(c.themes.listing() == "themes: 'night', 'paper'");
    assert!(Themes::default().listing() == "no [themes] are defined");
    assert!(tw.map(|s| s.to_string()).as_deref() == Some("3"));
    assert!(c.hooks.startup == ["exec-and-forget start"] && c.triggers.get(&tn).is_some());
    assert!(TriggerKey::new("room").expect("k").variable() == "GARY_WM_TRIGGER_ROOM");
    assert!(c.rules[0].app_id.as_deref() == Some("com.a") && c.workspace_displays.len() == 2);
    assert!(ok("[borders]\nwidth = 100\n").borders.width == 100.0);

    for z in ["-0", "-0.0"] {
        let c = ok(&format!("[borders]\nwidth = {z}\n"));
        assert!(c.borders.width == 0.0 && c.warnings.is_empty());
    }
    for nf in ["inf", "-inf", "nan"] {
        let c = ok(&format!("[borders]\nwidth = {nf}\n"));
        assert!(c.borders.width == BorderWidth::DEFAULT && c.warnings.len() == 1);
    }
    let neg = ok("[borders]\nwidth = -2.5\n");
    assert!(neg.warnings[0].message == "should be 0 or more; still read as -2.5");
    assert!(ColorSpec::parse("accent/-0").expect("-0") == ColorSpec::Accent { alpha: 0.0 });
    let e4 =
        "'red' is not a colour, expected '#rrggbb', '#rrggbbaa', 'accent' or 'accent/<opacity>'";
    let eo = "'accent/2' is not a colour: the accent's opacity must be a number from 0 to 1";
    let e2 = "'#abc' is not a colour, expected '#rrggbb' or '#rrggbbaa'";
    assert!(ColorSpec::parse("red").expect_err("r").message == e4);
    assert!(ColorSpec::parse("accent/2").expect_err("o").message == eo);
    assert!(Color::from_hex("#abc").expect_err("h").message == e2);
    let g = ok("[theme]\nlight = 'ghost'\n");
    assert!(g.theme.light.is_none() && g.warnings[0].message.contains("no theme 'ghost'"));
    let nw = NonNegativeWidth::new(2.0).expect("w");
    assert!(ThemeSetting::Width(nw).key() == ThemeKey::Width);

    let err_rows = "\
workspaces = 0|workspaces|1|at least 1;workspaces = 10001|workspaces|1|at most 10000;\
gap = 8|gap|1|unknown key;fullscreen-width = 0.0|fullscreen-width|1|0.1 to 1;\
[display.main]\\nworkspaces = 2|display.main.workspaces|2|numbered across;\
[borders]\\nwidth = 101|borders.width|2|must be 100 or less;\
[borders]\\nactive-width = -1|borders.active-width|2|0 or more;\
[borders]\\nactive-width = 101|borders.active-width|2|must be 100 or less;\
[themes.p]\\nactive-color = 'red'|themes.p.active-color|2|expected '#rrggbb';\
[themes.p]\\nwidth = 101|themes.p.width|2|must be 100 or less;\
[themes.set]|themes.set|1|reserved;[themes.unset]|themes.unset|1|reserved;\
[themes.auto]|themes.auto|1|reserved;[themes.\"-x\"]|themes.-x|1|cannot start with '-';\
[themes.\"\"]|themes.|1|needs a name;[hooks]\\nstartup = ''|hooks.startup|2|commands can't be empty;\
[triggers]\\n\"a b\" = 'x'|triggers.a b|2|ASCII letters;\
[[rules]]\\napp-id = 'x'|rules[0].run|0|every rule needs 'run';\
[bindings]\\nalt-cmd-h = 'x'\\ncmd-alt-h = 'y'|bindings.cmd-alt-h|3|bound twice;\
[workspace-to-display]\\n6 = 'main'|workspace-to-display.6|2|workspace number;\
[animations] # x\\nduration-ms = 5000|animations.duration-ms|2|0 to 1000;\
[accordion]\\r\\npadding = 'x'|accordion.padding|2|expected an integer;\
default-layout = x||0|(Line 1) Syntax error:;\
workspaces = [||0|(Line 1) Syntax error:";
    for row in err_rows.split(';') {
        let p: Vec<_> = row.split('|').collect();
        let src = p[0].replace("\\r\\n", "\r\n").replace("\\n", "\n");
        let err = Config::parse(&src).expect_err(row);
        assert!(err.path == p[1] && err.to_string().contains(p[3]), "{err}");
        let line: usize = p[2].parse().expect("ln");
        assert!(
            line == 0 || err.line.map(NonZeroUsize::get) == Some(line),
            "{err}"
        );
    }
    let sels = "app-id-regex,app-name,title,window-identifier,exclude-window-identifier,kind";
    let skip = "no longer supported; this rule is skipped";
    for sel in sels.split(',') {
        let r = ok(&format!(
            "[[rules]]\n{sel} = 'x'\nrun = 'layout floating'\n"
        ));
        let w = ConfigWarning::at(format!("rules[0].{sel}"), skip).on_line(NonZeroUsize::new(2));
        assert!(r.rules.is_empty() && r.warnings == [w]);
    }
    let rem = ok("follow-space-order = 'yes'\n[scrolling]\nx = 1\n\
         [drag]\nsplit-trigger = 's'\n[display.main]\nlone-window-width = 0.0\n");
    let ign = "no longer supported; ignored";
    assert!(rem.warnings.len() == 4 && rem.warnings.iter().all(|w| w.message == ign));

    let dir = std::env::temp_dir().join(format!("gary-wm-config-test-{}", std::process::id()));
    let path = default_config_path(&dir);
    drop(std::fs::remove_dir_all(&dir));
    write_default_if_missing(&path);
    assert!(std::fs::read_to_string(&path).expect("r") == format!("{DEFAULT_TOML}\n"));
    std::fs::write(&path, "workspaces = 2\n").expect("w");
    write_default_if_missing(&path);
    assert!(Config::load(&path).expect("l").workspaces.get() == 2);

    let gary_dir = path.parent().expect("parent");
    std::fs::write(
        gary_dir.join("palette.toml"),
        "# Gary palette\nmode = \"dark\"\naccent = \"#89b4fa\"\ncolor8 = \"#585b70\"\nshort = \"#abc\"\n",
    )
    .expect("palette");
    std::fs::write(gary_dir.join("theme.json"), r#"{"bar":{"height":36}}"#).expect("theme");
    std::fs::write(
        &path,
        "[gaps]\nouter = { top = 'gary-bar+8', bottom = 8, left = 8, right = 8 }\n\
         [display.dell]\ngaps.outer.top = 'gary-bar'\n\
         [borders]\nactive-color = 'gary:accent'\ninactive-color = 'gary:muted/0.5'\n\
         [themes.short]\nactive-color = 'gary:short'\n",
    )
    .expect("wm");
    let loaded = Config::load(&path).expect("gary load");
    let dell = Monitor::new("DELL U2720Q", false, 2);
    assert!(loaded.gaps.outer.top == 44 && loaded.gaps_for(&dell).outer.top == 36);
    assert!(loaded.borders.active_color == Color::from_hex("#89b4fa").expect("ac"));
    let muted = Color::from_hex("#585b70").expect("ic");
    assert!(
        loaded.borders.inactive_color
            == Color {
                alpha: 0.5,
                ..muted
            }
    );
    let short_theme = ThemeName::new("short").expect("short");
    assert!(
        loaded.themes.get(&short_theme).and_then(|t| t.active_color)
            == Some(ColorSpec::Fixed(Color::from_hex("#aabbcc").expect("abc")))
    );
    assert!(loaded.warnings.is_empty());

    let prev = loaded.clone();
    std::fs::write(gary_dir.join("palette.toml"), "accent = \"#f38ba8\"\n").expect("p2");
    let recolored = Config::load(&path).expect("recolored");
    assert!(!recolored.requires_window_update(&prev));
    let borders_only_toml = "[borders]\nactive-color = 'gary:accent'\n";
    let b1 = Config::parse_with_gary(
        borders_only_toml,
        &GaryEnv {
            palette: GaryPalette::parse("accent = \"#112233\"\n"),
            bar_height: 32,
            insets: GaryInsets::default(),
        },
    )
    .expect("b1");
    let b2 = Config::parse_with_gary(
        borders_only_toml,
        &GaryEnv {
            palette: GaryPalette::parse("accent = \"#445566\"\n"),
            bar_height: 32,
            insets: GaryInsets::default(),
        },
    )
    .expect("b2");
    assert!(!b2.requires_window_update(&b1));
    std::fs::write(
        gary_dir.join("insets.json"),
        r#"{"pid": 1234, "displays": {"cg-1": {"top": 32, "bottom": 0, "left": 0, "right": 0}, "cg-2": {"top": 40, "bottom": 52}}}"#,
    )
    .expect("insets");
    let with_insets = Config::load(&path).expect("load with insets");
    assert_eq!(with_insets.gary_insets.pid, Some(1234));
    assert_eq!(
        with_insets.gary_insets.for_display(1, "UUID-1"),
        ScreenInsets {
            top: 32,
            bottom: 0,
            left: 0,
            right: 0,
        }
    );
    assert_eq!(
        with_insets.gary_insets.for_display(2, "UUID-2"),
        ScreenInsets {
            top: 40,
            bottom: 52,
            left: 0,
            right: 0,
        }
    );
    assert!(with_insets.requires_window_update(&recolored));
    assert!(gary_wm_config::gary::parse_insets("not json").is_none());
    assert!(gary_wm_config::gary::parse_insets(r#"{"pid":0,"displays":{}}"#).is_none());
    let sanitized = gary_wm_config::gary::parse_insets(
        r#"{"displays":{"cg-1":{"top":-5,"bottom":999999,"left":12.4,"right":"bad"}}}"#,
    )
    .expect("sanitized");
    assert_eq!(
        sanitized.for_display(1, ""),
        ScreenInsets {
            top: 0,
            bottom: 0,
            left: 12,
            right: 0,
        }
    );
    assert!(
        ok("[borders]\nactive-color = 'gary:unknown_key'\n")
            .warnings
            .len()
            == 1
    );
    assert!(Config::parse("[borders]\nactive-color = 'gary:'\n").is_err());
    assert!(Config::parse("[borders]\nactive-color = 'gary:accent/2'\n").is_err());
    assert!(Config::parse("[gaps]\nouter.top = 'gary-bar+x'\n").is_err());
    assert!(ok("[gaps]\nouter.top = 'gary-bar-40'\n").gaps.outer.top == -8);
    drop(std::fs::remove_dir_all(&dir));

    let codes: BTreeSet<_> = Key::ALL.iter().map(|k| k.code()).collect();
    assert!(Key::ALL.len() == 100 && codes.len() == 100);
    assert!(KeyCombo::parse("shift-cmd-alt-h").expect("c").to_string() == "alt-cmd-shift-h");
    assert!(KeyCombo::parse("hyper-a").expect("h").modifiers == Modifiers::HYPER);
    assert!(KeyCombo::parse("meh-a").expect("m").modifiers == Modifiers::MEH);
    assert!(KeyCombo::parse("alt-").is_err() && KeyCombo::parse("A").is_err());

    let wn = |n| WorkspaceNumber::new(n).expect("w");
    let ds = vec![
        PlanDisplay {
            uuid: "main-u".into(),
            monitor: Monitor::new("Built-in Retina Display", true, 2),
        },
        PlanDisplay {
            uuid: "ext-u".into(),
            monitor: Monitor::new("DELL U2720Q", false, 2),
        },
    ];
    let mut assigns = BTreeMap::new();
    assigns.insert(wn(2), NonEmpty::one(MonitorPattern::new("secondary")));
    assigns.insert(wn(3), NonEmpty::one(MonitorPattern::new("dell")));
    let homes = WorkspacePlan::new(3, assigns).homes(&ds);
    assert_eq!(homes[&wn(1)], "main-u");
    assert_eq!(homes[&wn(2)], "ext-u");
    assert_eq!(homes[&wn(3)], "ext-u");
    assert!(WorkspacePlan::new(3, BTreeMap::new()).homes(&[]).is_empty());

    const CFG: &str = "/tmp/w/conf/wm.toml";
    let fresh = || {
        let mut fs = FakeFilesystem::new();
        let _r = fs.create_dir("/tmp/w/conf");
        let _r = fs.write(CFG, "workspaces = 3\n");
        FakeDriver::start(fs, CFG)
    };
    let tick = |d: &mut FakeDriver| {
        d.deliver();
        d.advance(Duration::from_millis(600));
        std::mem::take(&mut d.reloads)
    };
    let mut d = fresh();
    assert!(d.watcher.watches().len() == 5);
    let _r = d.fs.write(CFG, "workspaces = 4\n");
    d.deliver();
    assert!(d.reloads.is_empty() && tick(&mut d)[0].as_ref().map(|c| c.workspaces.get()) == Ok(4));
    let _r = d.fs.write("/tmp/w/conf/notes.txt", "hi");
    assert!(tick(&mut d).is_empty() && d.watcher.check_invariants().is_ok());
    let _r = d.fs.save_atomically(CFG, "workspaces = 5\n");
    assert!(tick(&mut d)[0].as_ref().map(|c| c.workspaces.get()) == Ok(5));
    let _r = d.fs.remove(CFG);
    assert!(tick(&mut d)[0].is_err());
    d.step(watcher::WatcherEvent::Stop);
    let mut d = fresh();
    d.fs.set_observable("/tmp/w/conf", false);
    let _r = d.fs.write(CFG, "workspaces = 6\n");
    assert!(tick(&mut d).len() == 1);
    d.fs.set_observable("/tmp/w/conf", true);
    assert!(tick(&mut d).len() == 1);
    d.step(watcher::WatcherEvent::Stop);
    assert!(d.watcher.watches().is_empty());
}

#[test]
fn swipe_config_parses_validates_and_avoids_retile() {
    let base = Config::parse("").expect("default config");
    assert!(!base.swipe.enabled);
    assert_eq!(base.swipe.fingers, 3);
    assert!(base.swipe.natural);
    assert!((base.swipe.threshold - 0.08).abs() < f64::EPSILON);
    assert!(!base.swipe.wrap_around);
    assert!(!base.swipe.skip_empty);
    assert!(base.warnings.is_empty());

    let enabled = Config::parse(
        "[swipe]\nenabled = true\nfingers = 4\nnatural = false\nthreshold = 0.12\nwrap-around = true\nskip-empty = true\n",
    )
    .expect("valid swipe");
    assert!(enabled.swipe.enabled);
    assert_eq!(enabled.swipe.fingers, 4);
    assert!(!enabled.swipe.natural);
    assert!((enabled.swipe.threshold - 0.12).abs() < f64::EPSILON);
    assert!(enabled.swipe.wrap_around);
    assert!(enabled.swipe.skip_empty);
    assert!(enabled.warnings.is_empty());
    assert!(!enabled.requires_window_update(&base));

    assert!(Config::parse("[swipe]\nfingers = 2\n").is_err());
    assert!(Config::parse("[swipe]\nfingers = 5\n").is_err());
    assert!(Config::parse("[swipe]\nthreshold = 0.01\n").is_err());
    assert!(Config::parse("[swipe]\nthreshold = 0.6\n").is_err());
    assert!(Config::parse("[swipe]\nthreshold = nan\n").is_err());
}

#[test]
fn config_diff_predicates_classify_every_field() {
    let base = Config::default();
    assert!(!base.requires_retrack(&base));
    assert!(!base.requires_refit(&base));
    assert!(!base.requires_window_update(&base));

    let shipped = Config::shipped();
    assert!(!shipped.requires_retrack(shipped));
    assert!(!shipped.requires_refit(shipped));
    assert!(!shipped.requires_window_update(shipped));

    let retrack_only = [
        "workspaces = 6\n",
        "[workspace-to-display]\n1 = 'main'\n",
        "default-layout = 'accordion'\n",
        "default-tiling = false\n",
        "float-windows-without-fullscreen = false\n",
        "fullscreen-width = 0.8\n",
        "lone-window-width = 0.7\n",
        "[accordion]\npadding = 10\n",
        "[accordion]\norientation = 'keep'\n",
        "[[rules]]\napp-id = 'com.example'\nrun = 'layout floating'\n",
    ];
    for src in retrack_only {
        let next = ok(src);
        assert!(next.requires_retrack(&base), "expected retrack for {src:?}");
        assert!(!next.requires_refit(&base), "unexpected refit for {src:?}");
        assert!(
            next.requires_window_update(&base),
            "expected update for {src:?}"
        );
    }

    let refit_only = [
        "[gaps]\ninner = 12\n",
        "[gaps]\nouter.top = 20\n",
        "[display.main]\ngaps.outer.top = 40\n",
    ];
    for src in refit_only {
        let next = ok(src);
        assert!(
            !next.requires_retrack(&base),
            "unexpected retrack for {src:?}"
        );
        assert!(next.requires_refit(&base), "expected refit for {src:?}");
        assert!(
            next.requires_window_update(&base),
            "expected update for {src:?}"
        );
    }

    let bar_toml = "[gaps]\nouter.top = 'gary-bar'\n";
    let bar_a = Config::parse_with_gary(
        bar_toml,
        &GaryEnv {
            bar_height: 32,
            ..GaryEnv::default()
        },
    )
    .expect("bar_a");
    let bar_b = Config::parse_with_gary(
        bar_toml,
        &GaryEnv {
            bar_height: 44,
            ..GaryEnv::default()
        },
    )
    .expect("bar_b");
    assert!(!bar_b.requires_retrack(&bar_a));
    assert!(bar_b.requires_refit(&bar_a));
    assert!(bar_b.requires_window_update(&bar_a));

    let insets_a = Config::parse_with_gary("", &GaryEnv::default()).expect("insets_a");
    let insets_b = Config::parse_with_gary(
        "",
        &GaryEnv {
            insets: gary_wm_config::gary::parse_insets(
                r#"{"pid": 42, "displays": {"cg-1": {"top": 32}}}"#,
            )
            .expect("insets"),
            ..GaryEnv::default()
        },
    )
    .expect("insets_b");
    assert!(!insets_b.requires_retrack(&insets_a));
    assert!(insets_b.requires_refit(&insets_a));
    assert!(insets_b.requires_window_update(&insets_a));

    let no_update = [
        "start-at-login = false\n",
        "status-item = true\n",
        "follow-app-activation = false\n",
        "[borders]\nwidth = 8\nactive-color = '#112233'\ninactive-color = 'accent/0.4'\n",
        "[themes.night]\nactive-color = '#112233'\n",
        "[themes.night]\nwidth = 2\n[theme]\ndark = 'night'\n",
        "[animations]\nenabled = false\nduration-ms = 50\n",
        "[drag]\nplaceholders = false\n",
        "[swipe]\nenabled = true\n",
        "[hooks]\nstartup = 'retile'\n",
        "[triggers]\nnight = 'theme night'\n",
        "[bindings]\nalt-h = 'focus left'\n",
        "follow-space-order = 'yes'\n",
    ];
    for src in no_update {
        let next = ok(src);
        assert!(
            !next.requires_retrack(&base),
            "unexpected retrack for {src:?}"
        );
        assert!(!next.requires_refit(&base), "unexpected refit for {src:?}");
        assert!(
            !next.requires_window_update(&base),
            "unexpected update for {src:?}"
        );
    }

    let pal_a = Config::parse_with_gary(
        "[borders]\nactive-color = 'gary:accent'\n",
        &GaryEnv {
            palette: GaryPalette::parse("accent = '#112233'\n"),
            ..GaryEnv::default()
        },
    )
    .expect("pal_a");
    let pal_b = Config::parse_with_gary(
        "[borders]\nactive-color = 'gary:accent'\n",
        &GaryEnv {
            palette: GaryPalette::parse("accent = '#445566'\n"),
            ..GaryEnv::default()
        },
    )
    .expect("pal_b");
    assert_ne!(pal_a.gary_palette, pal_b.gary_palette);
    assert!(!pal_b.requires_retrack(&pal_a));
    assert!(!pal_b.requires_refit(&pal_a));
    assert!(!pal_b.requires_window_update(&pal_a));

    let both = ok("workspaces = 7\n[gaps]\ninner = 16\n");
    assert!(both.requires_retrack(&base) && both.requires_refit(&base));
}

#[test]
fn parse_insets_hostile_inputs_and_zero_alloc_lookup() {
    use gary_wm_config::gary::parse_insets;

    let empty = parse_insets(r#"{"displays":{}}"#).expect("empty displays");
    assert!(empty.pid.is_none() && empty.is_empty());
    assert_eq!(empty.for_display(1, "UUID-1"), ScreenInsets::default());

    let null_pid = parse_insets(r#"{"pid":null,"displays":{}}"#).expect("null pid");
    assert!(null_pid.pid.is_none() && null_pid.is_empty());

    let max = parse_insets(
        r#"{"pid":4294967295,"displays":{"cg-4294967295":{"top":10000,"bottom":0.6,"left":0.4,"right":12.5}}}"#,
    )
    .expect("u32 max");
    assert_eq!(max.pid, Some(u32::MAX));
    assert_eq!(
        max.for_display(u32::MAX, ""),
        ScreenInsets {
            top: 10_000,
            bottom: 1,
            left: 0,
            right: 13,
        }
    );

    let escaped = parse_insets(
        r#"{"extra":"hi\n\t\"\\\/\b\f\uD83D\uDE00","displays":{"cg-\u0031":{"top":32,"ignored":[true,false,null,{"a":1}]}}}"#,
    )
    .expect("escaped");
    assert_eq!(escaped.for_display(1, "").top, 32);

    let dupes = parse_insets(
        r#"{"pid":0,"pid":77,"displays":{"cg-1":{"top":32},"cg-1":{"top":0},"cg-2":{"top":10},"cg-2":{"top":20}}}"#,
    )
    .expect("dupes");
    assert_eq!(dupes.pid, Some(77));
    assert_eq!(dupes.for_display(1, ""), ScreenInsets::default());
    assert_eq!(dupes.for_display(2, "").top, 20);

    let filtered = parse_insets(
        r#"{"displays":{"":{"top":32},"cg-0":{"top":14},"cg-1":[1,2],"cg-2":"bad","cg-3":null,"UUID-A":{"bottom":18},"*":{"left":6}}}"#,
    )
    .expect("filtered");
    assert_eq!(filtered.for_display(0, "UUID-A").top, 14);
    assert_eq!(filtered.for_display(9, "UUID-A").bottom, 18);
    assert_eq!(filtered.for_display(9, "UUID-OTHER").left, 6);
    assert_eq!(filtered.for_display(9, "").left, 6);

    let clamped = parse_insets(
        r#"{"displays":{"cg-1":{"top":1e400,"bottom":-1,"left":10000.1,"right":0},"cg-2":{"top":1e400,"bottom":28}}}"#,
    )
    .expect("clamped");
    assert!(!clamped.displays.contains_key("cg-1"));
    assert_eq!(
        clamped.for_display(2, ""),
        ScreenInsets {
            top: 0,
            bottom: 28,
            left: 0,
            right: 0,
        }
    );

    let deep_array = format!(
        "{{\"x\":{}{},\"displays\":{{}}}}",
        "[".repeat(200),
        "]".repeat(200)
    );
    let deep_object = format!(
        "{{\"x\":{}{},\"displays\":{{}}}}",
        "{\"a\":".repeat(200),
        "}".repeat(200)
    );
    let hostile = [
        "",
        "   ",
        "[]",
        "null",
        "123",
        "\"str\"",
        "{}",
        r#"{"displays":null}"#,
        r#"{"displays":[]}"#,
        r#"{"pid":0,"displays":{}}"#,
        r#"{"pid":-1,"displays":{}}"#,
        r#"{"pid":1.5,"displays":{}}"#,
        r#"{"pid":1e2,"displays":{}}"#,
        r#"{"pid":4294967296,"displays":{}}"#,
        r#"{"pid":"123","displays":{}}"#,
        r#"{"pid":true,"displays":{}}"#,
        r#"{"displays":{}} extra"#,
        r#"{"displays":{},}"#,
        r#"{"displays":{"cg-1":{"top":32,}}}"#,
        r#"{"displays":{"cg-1":{"top":01}}}"#,
        r#"{"displays":{"cg-1":{"top":1.}}}"#,
        r#"{"displays":{"cg-1":{"top":.5}}}"#,
        r#"{"displays":{"cg-1":{"top":+5}}}"#,
        r#"{"displays":{"cg-1":{"top":NaN}}}"#,
        r#"{"displays":{"cg-1":{"top":Infinity}}}"#,
        "{\"displays\":{\"cg-\n1\":{\"top\":32}}}",
        r#"{"displays":{"\uD800":{"top":32}}}"#,
        r#"{"displays":{"\uDC00":{"top":32}}}"#,
        r#"{"displays":{"\uD800\u0041":{"top":32}}}"#,
        r#"{"displays":{"cg-1":{"top":32"#,
        &deep_array,
        &deep_object,
    ];
    for input in hostile {
        assert!(parse_insets(input).is_none(), "should reject {input:?}");
    }
}

#[test]
fn swift_text_whitespace_and_removed_keys() {
    for src in [
        "[hooks]\nstartup = '\u{200b} \u{200b}'\n",
        "[bindings]\nalt-h = '\u{200b} \u{200b}'\n",
        "[[rules]]\napp-id = 'com.a'\nrun = '\u{200b} \u{200b}'\n",
        "[triggers]\nt = '\u{200b} \u{200b}'\n",
    ] {
        let err = Config::parse(src).expect_err(src);
        assert!(err.message.contains("commands can't be empty"), "{err}");
    }

    let palette =
        GaryPalette::parse("\u{200b} accent \u{00a0} = \u{3000} '#112233' \u{200b} # ok\n");
    assert_eq!(
        palette.color("accent"),
        Some(Color::from_hex("#112233").expect("hex"))
    );

    let width = ThemeKey::Width
        .parse("\u{200b} 3.5 \u{200b}")
        .expect("trimmed width");
    assert_eq!(
        width,
        ThemeSetting::Width(NonNegativeWidth::new(3.5).expect("3.5"))
    );

    assert_eq!(REMOVED_KEYS.len(), 19);
    assert!(REMOVED_KEYS.contains(&"follow-space-order"));
    assert!(REMOVED_KEYS.contains(&"mode"));
    assert!(REMOVED_KEYS.contains(&"hooks.mode-changed"));
    assert!(REMOVED_KEYS.contains(&"display.*.fullscreen-width"));
    assert!(REMOVED_KEYS.contains(&"borders.rules"));
    assert!(REMOVED_KEYS.contains(&"drag.split-trigger"));
    assert!(REMOVED_KEYS.contains(&"rules.app-id-regex"));

    for &entry in REMOVED_KEYS {
        let src = match entry.split_once('.') {
            None => format!("{entry} = 'x'\n"),
            Some(("display", rest)) => {
                let key = rest.strip_prefix("*.").expect("display wildcard");
                format!("[display.main]\n{key} = 'x'\n")
            }
            Some(("rules", key)) => format!("[[rules]]\n{key} = 'x'\nrun = 'retile'\n"),
            Some((table, key)) => format!("[{table}]\n{key} = 'x'\n"),
        };
        let cfg = ok(&src);
        assert_eq!(cfg.warnings.len(), 1, "expected 1 warning for {entry}");
    }
}

#[test]
fn gary_color_spec_and_palette_resolution() {
    let spec = ColorSpec::parse("gary:accent/0.67").expect("gary accent");
    assert_eq!(
        spec,
        ColorSpec::Gary {
            key: GaryKey::new("accent").expect("key"),
            alpha: Some(0.67),
        }
    );
    assert_eq!(spec.to_string(), "gary:accent/0.67");

    let bare = ColorSpec::parse("gary:muted").expect("gary muted");
    assert_eq!(
        bare,
        ColorSpec::Gary {
            key: GaryKey::new("muted").expect("key"),
            alpha: None,
        }
    );
    assert_eq!(bare.to_string(), "gary:muted");

    let neg_zero = ColorSpec::parse("gary:accent/-0").expect("gary -0");
    assert_eq!(
        neg_zero,
        ColorSpec::Gary {
            key: GaryKey::new("accent").expect("key"),
            alpha: Some(0.0),
        }
    );
    assert_eq!(neg_zero.to_string(), "gary:accent/0");

    assert!(GaryKey::new("").is_none());
    assert!(GaryKey::new(&"a".repeat(GaryKey::MAX_LEN)).is_some());
    assert!(GaryKey::new(&"a".repeat(GaryKey::MAX_LEN + 1)).is_none());
    assert!(GaryKey::new("bad key").is_none());

    assert!(ColorSpec::parse("gary:").is_err());
    assert!(ColorSpec::parse("gary:bad key").is_err());
    assert!(ColorSpec::parse("gary:accent/2").is_err());
    assert!(ColorSpec::parse(&format!("gary:{}", "a".repeat(GaryKey::MAX_LEN + 1))).is_err());

    let palette = GaryPalette::parse("accent = '#102030'\nmuted = '#405060'\n");
    let sys_accent = Color::from_hex("#abcdef").expect("sys accent");
    let expected_accent = Color::from_hex("#102030").expect("pal accent");
    assert_eq!(
        spec.resolve_with(sys_accent, &palette),
        Some(Color {
            alpha: 0.67,
            ..expected_accent
        })
    );
    assert_eq!(
        bare.resolve_with(sys_accent, &palette),
        Some(Color::from_hex("#405060").expect("pal muted"))
    );

    let unknown = ColorSpec::parse("gary:missing_key/0.4").expect("unknown key syntax");
    assert_eq!(unknown.resolve_with(sys_accent, &palette), None);
    assert_eq!(
        unknown.resolve(sys_accent),
        Color {
            alpha: 0.4,
            ..sys_accent
        }
    );
    let builtin_accent = GaryPalette::default().color("accent").expect("builtin");
    assert_eq!(
        spec.resolve(sys_accent),
        Color {
            alpha: 0.67,
            ..builtin_accent
        }
    );

    let setting = ThemeKey::ActiveColor
        .parse("gary:accent/0.67")
        .expect("theme key parse");
    assert_eq!(setting, ThemeSetting::ActiveColor(spec));
    assert_eq!(setting.to_string(), "gary:accent/0.67");

    let cfg = Config::parse_with_gary(
        "",
        &GaryEnv {
            palette: palette.clone(),
            ..GaryEnv::default()
        },
    )
    .expect("cfg");
    assert_eq!(cfg.gary_palette, palette);
}
