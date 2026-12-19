#![cfg(test)]
use gary_wm_commands::EventName;
use gary_wm_config::theme::ThemeName;
use gary_wm_config::{Color, NonNegativeWidth};
use gary_wm_core::effect::{Effect, Reply, Stream};
use gary_wm_core::event::{CommandId, CommandOrigin, Event};
use gary_wm_core::hooks::{TRIGGER_CHAIN_LIMIT, TRIGGER_STEP_LIMIT, theme_variables};
use gary_wm_core::model::DockSettings;
use gary_wm_core::notice::{NOTICE_LINE_LIMIT, Notice};
use gary_wm_core::ports::Request;
use gary_wm_core::sim::{Driver, Fault, Item, Op, WorldConfig};
use gary_wm_core::theme::{AppearanceSample, Reason, Reported, Resolved};
use gary_wm_core::timer::{TimerId, TimerKind};
use gary_wm_types::Rect;
use std::time::Duration;

const THEMED: &str = "[borders]\nwidth = 2\n[theme]\ndark = 'night'\n[themes.night]\nactive-color = 'accent'\n[themes.paper]\ninactive-color = '#ff000080'\nwidth = 4\n";
const SUB_CFG: &str = "workspaces = 4\n[mode.main]\n[mode.service]\n[themes.night]\nactive-color = 'accent'\n[themes.paper]\nwidth = 3\n[theme]\ndark = 'night'\nhigh-contrast = 'paper'\n";
fn is_repeating_ui_timer(item: &Item) -> bool {
    matches!(item, Item::Event(Event::Timer(TimerId { kind: TimerKind::StatusRefresh | TimerKind::TilerScan, .. })))
}
fn is_quiet(d: &Driver) -> bool {
    !d.wm.phase().is_busy() && d.world.outbox.iter().all(|p| is_repeating_ui_timer(&p.item))
}
fn settle(d: &mut Driver, duration: Duration) {
    let end = d.world.now.saturating_add(duration);
    for _ in 0..1000 {
        if is_quiet(d) {
            break;
        }
        let Some(due) = d.world.outbox.iter().map(|p| p.due).min() else { break };
        if due > end {
            break;
        }
        d.deliver();
    }
}
fn launched(config: &str, world: WorldConfig) -> Driver {
    let mut d = Driver::new(world);
    d.world.apply(Op::WriteConfig(config.into()));
    d.world.apply(Op::GrantAccessibility);
    d.launch();
    settle(&mut d, Duration::from_millis(500));
    d
}
fn quiet() -> WorldConfig {
    WorldConfig { dock: DockSettings { auto_swoosh: false, ..DockSettings::default() }, ..WorldConfig::default() }
}
fn two_displays() -> WorldConfig {
    WorldConfig {
        displays: vec![Rect::new(0.0, 0.0, 1512.0, 982.0), Rect::new(1512.0, 0.0, 1920.0, 1080.0)],
        ..WorldConfig::default()
    }
}
fn run_cmd(d: &mut Driver, line: &str) -> Reply {
    let id = d.command(line);
    settle(d, Duration::from_millis(500));
    assert_eq!(d.wm.check_invariants(), Ok(()));
    d.reply(id).cloned().expect("one reply")
}
fn notices(d: &Driver, from: usize, event: Option<EventName>) -> Vec<Notice> {
    d.effects[from..]
        .iter()
        .filter_map(|e| match e {
            Effect::Notice(n) if event.is_none_or(|ev| n.event == ev) => Some(n.clone()),
            _ => None,
        })
        .collect()
}
fn stream(d: &Driver, id: CommandId) -> Option<(usize, Stream)> {
    d.effects.iter().enumerate().find_map(|(at, e)| match e {
        Effect::Reply { id: a, reply: Reply::Stream(s) } if *a == id => Some((at, s.clone())),
        _ => None,
    })
}

#[test]
fn theme_commands_hooks_appearance_and_reload_law() {
    let mut d = launched(THEMED, quiet());
    assert_eq!(run_cmd(&mut d, "theme paper"), Reply::Ok(String::new()));
    assert_eq!((d.wm.theme().pinned().map(ThemeName::as_str), d.wm.look().width.get()), (Some("paper"), 4.0));
    assert_eq!(run_cmd(&mut d, "theme nigth"), Reply::Error("unknown theme 'nigth' (themes: 'night', 'paper')".into()));
    for (cmd, want) in [
        ("theme auto", ""),
        ("theme auto", "nothing to do"),
        ("theme set active-color '#ff5555'", ""),
        ("theme set inactive-color accent/0.5", ""),
        ("theme set width -0", ""),
    ] {
        assert_eq!(run_cmd(&mut d, cmd), Reply::Ok(want.into()), "{cmd}");
    }
    assert_eq!(d.wm.look().active_color, Color::from_hex("#ff5555").unwrap());
    assert_eq!(d.wm.look().inactive_color, Color { alpha: 0.5, ..d.world.appearance().accent });
    let Reply::Ok(json) = run_cmd(&mut d, "theme --json") else { panic!("json") };
    assert!(json.contains("\"width\":0,") && !json.contains("-0"), "{json}");
    for (cmd, want) in [
        ("theme unset width", ""),
        ("theme unset width", "nothing to do"),
        ("theme unset --all", ""),
        ("theme unset --all", "nothing to do"),
        ("list-themes", "night\npaper"),
        ("list-themes --json", r#"["night","paper"]"#),
    ] {
        assert_eq!(run_cmd(&mut d, cmd), Reply::Ok(want.into()), "{cmd}");
    }
    assert_eq!(&d.wm.look(), &d.wm.config().borders);
    for bad in
        ["theme set width -1", "theme set width 1e300", "theme set active-color teal", "theme set", "theme unset"]
    {
        assert!(!run_cmd(&mut d, bad).is_ok(), "{bad}");
    }
    let base = gary_wm_config::Config::parse("[borders]\nwidth = 2.5\nactive-color = '#ff0000'\ninactive-color = '#00ff0080'\n[themes.night]\nactive-width = 3\n").unwrap();
    let app = AppearanceSample { dark: true, accent: Color::rgb(1.0, 1.0, 1.0), increase_contrast: false };
    let plain = Resolved::plain(&base.borders);
    let look = Resolved {
        name: base.themes.names().next().cloned(),
        active_width: NonNegativeWidth::new(3.0),
        ..plain.clone()
    };
    let vars = theme_variables(&gary_wm_core::theme::ThemeChange {
        prev: Reported::new(&plain, &app),
        now: Reported::new(&look, &app),
        reason: Reason::Appearance,
    });
    for (k, v) in [
        ("GARY_WM_THEME", "night"),
        ("GARY_WM_PREV_THEME", ""),
        ("GARY_WM_APPEARANCE", "dark"),
        ("GARY_WM_ACCENT", "#ffffffff"),
        ("GARY_WM_THEME_REASON", "appearance"),
        ("GARY_WM_THEME_WIDTH", "2.5"),
        ("GARY_WM_THEME_ACTIVE_WIDTH", "3"),
    ] {
        assert_eq!(vars.get(k).map(String::as_str), Some(v), "{k}");
    }
    let hook_cfg = "[hooks]\ntheme-changed = 'exec-and-forget bar'\n[themes.night]\nactive-color = '#ff0000'\n[theme]\ndark = 'night'\n";
    let mut d = launched(hook_cfg, quiet());
    let from = d.effects.len();
    d.world.apply(Op::SetDark(true));
    settle(&mut d, Duration::from_millis(500));
    assert_eq!(notices(&d, from, Some(EventName::ThemeChanged)).len(), 1);
    assert_eq!(d.effects[from..].iter().filter(|e| matches!(e, Effect::Request(Request::Spawn(_)))).count(), 1);
    let from = d.effects.len();
    d.world.apply(Op::SetIncreaseContrast(true));
    settle(&mut d, Duration::from_millis(500));
    assert!(notices(&d, from, Some(EventName::ThemeChanged)).is_empty());
    let from = d.effects.len();
    d.world.apply(Op::WriteConfig(format!("{hook_cfg}[borders]\norder = 'above'\n")));
    settle(&mut d, Duration::from_millis(500));
    assert!(
        notices(&d, from, Some(EventName::ThemeChanged)).is_empty()
            && !d.effects[from..].iter().any(|e| matches!(e, Effect::Request(Request::Spawn(_))))
    );
    let mut d = launched(
        "[themes.a]\nactive-color = '#ff0000'\n[themes.b]\nactive-color = '#00ff00'\n[theme]\nlight = 'a'\ndark = 'b'\nhigh-contrast = 'b'\n",
        quiet(),
    );
    d.world.apply(Op::Inject(Fault::CoalesceNextAppearance));
    d.world.apply(Op::SetIncreaseContrast(true));
    d.world.apply(Op::SetDark(true));
    let from = d.effects.len();
    settle(&mut d, Duration::from_millis(500));
    assert_eq!(
        notices(&d, from, Some(EventName::ThemeChanged))[0].fields.get("theme-reason").map(String::as_str),
        Some("appearance")
    );
    let mut d = Driver::new(WorldConfig { trusted: false, ..WorldConfig::default() });
    d.world.apply(Op::WriteConfig(THEMED.into()));
    d.launch();
    d.world.apply(Op::SetDark(true));
    settle(&mut d, Duration::from_millis(500));
    assert!(notices(&d, 0, Some(EventName::ThemeChanged)).is_empty());
}

#[test]
fn subscribe_and_trigger_bounds_scenarios() {
    let mut d = launched(SUB_CFG, two_displays());
    let id = d.command("subscribe");
    let (_, s) = stream(&d, id).expect("stream");
    let lines: Vec<_> = s.initial.iter().map(Notice::line).collect();
    for want in [
        r#"{"_event":"workspace-changed","_initial":"true","display":"1","workspace":"1"}"#,
        r#"{"_event":"mode-changed","_initial":"true","mode":"main"}"#,
        r#"{"_event":"display-changed","_initial":"true","displays":"2"}"#,
    ] {
        assert!(lines.contains(&want.into()));
    }
    assert!(s.initial.iter().all(|n| !n.fields.keys().any(|k| k.starts_with("prev-"))));
    let id = d.command("subscribe mode-changed display-changed mode-changed");
    assert_eq!(
        stream(&d, id).unwrap().1.initial.iter().map(|n| n.event).collect::<Vec<_>>(),
        [EventName::ModeChanged, EventName::DisplayChanged]
    );
    let id = d.command("subscribe --no-send-initial");
    assert!(stream(&d, id).unwrap().1.initial.is_empty());
    for origin in [CommandOrigin::Menu, CommandOrigin::Binding, CommandOrigin::Hook, CommandOrigin::Rule] {
        let id = d.command_from(origin, "subscribe");
        assert_eq!(d.reply(id), Some(&Reply::Error("subscribe works only over the socket".into())));
    }
    let mut d = launched("", WorldConfig::default());
    let from = d.effects.len();
    let id = d.command("trigger ping who=me");
    assert_eq!(d.reply(id), Some(&Reply::Ok("no commands bound".into())));
    assert_eq!(
        notices(&d, from, None).iter().map(Notice::line).collect::<Vec<_>>(),
        [r#"{"_event":"trigger","trigger":"ping","trigger-who":"me"}"#]
    );
    for (cfg, cmd, limit, want) in [
        (
            "[triggers]\nloop = 'trigger loop'\n",
            "trigger loop",
            TRIGGER_CHAIN_LIMIT,
            format!("hook trigger loop: trigger loop: more than {TRIGGER_CHAIN_LIMIT} triggers deep; not run"),
        ),
        (
            "[triggers]\nt = ['trigger t', 'trigger t', 'trigger t']\n",
            "trigger t",
            TRIGGER_STEP_LIMIT,
            format!("hook trigger t: trigger t: more than {TRIGGER_STEP_LIMIT} triggers in one step; not run"),
        ),
    ] {
        let mut d = launched(cfg, WorldConfig::default());
        let (from, logs) = (d.effects.len(), d.logs.len());
        let id = d.command(cmd);
        assert_eq!(d.reply(id), Some(&Reply::Ok(String::new())));
        assert_eq!(notices(&d, from, Some(EventName::Trigger)).len(), limit as usize);
        assert!(d.logs[logs..].iter().any(|l| l.message == want));
    }
    let mut d = launched(
        "[hooks]\nworkspace-changed = 'trigger hop'\n[triggers]\nhop = 'workspace-back-and-forth'\n",
        WorldConfig::default(),
    );
    d.command("workspace 2");
    settle(&mut d, Duration::from_secs(2));
    let (from, logs) = (d.effects.len(), d.logs.len());
    d.command("trigger hop");
    settle(&mut d, Duration::from_secs(5));
    assert_eq!(notices(&d, from, Some(EventName::Trigger)).len(), TRIGGER_CHAIN_LIMIT as usize);
    assert!(d.logs[logs..].iter().any(|l| l.message.contains("triggers deep; not run")));
    let fixed = r#"{"_event":"trigger","trigger":"t","trigger-v":""}"#.len();
    let mut d = launched("[mode.main]\n[mode.service]\n[triggers]\nt = 'mode service'\n", WorldConfig::default());
    let from = d.effects.len();
    let id = d.command(&format!("trigger t V={}", "x".repeat(NOTICE_LINE_LIMIT + 1 - fixed)));
    settle(&mut d, Duration::from_millis(500));
    assert!(
        matches!(d.reply(id), Some(Reply::Error(m)) if m.contains("longer than")) && notices(&d, from, None).is_empty()
    );
    let from = d.effects.len();
    let id = d.command(&format!("trigger t V={}", "x".repeat(NOTICE_LINE_LIMIT - fixed)));
    assert_eq!(d.reply(id), Some(&Reply::Ok(String::new())));
    assert_eq!(
        notices(&d, from, Some(EventName::Trigger)).iter().map(|n| n.line().len()).collect::<Vec<_>>(),
        [NOTICE_LINE_LIMIT]
    );
}

#[test]
fn status_item_toggle_emits_hidden_and_shown() {
    use gary_wm_core::effect::StatusView;

    let mut d = launched("", WorldConfig::default());
    let statuses = |d: &Driver, from: usize| {
        d.effects[from..]
            .iter()
            .filter_map(|e| match e {
                Effect::Status(v) => Some(v.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(statuses(&d, 0).last(), Some(&StatusView::Hidden));

    let from = d.effects.len();
    d.input(Event::ConfigChanged(Box::new(gary_wm_config::Config::parse("status-item = true\n"))));
    assert!(matches!(statuses(&d, from).last(), Some(StatusView::Shown { .. })));

    let from = d.effects.len();
    d.input(Event::ConfigChanged(Box::new(gary_wm_config::Config::parse("status-item = false\n"))));
    assert_eq!(statuses(&d, from).last(), Some(&StatusView::Hidden));
}
