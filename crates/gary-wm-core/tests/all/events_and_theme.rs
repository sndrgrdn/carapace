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
const SUB_CFG: &str = "workspaces = 4\n[bindings]\n[themes.night]\nactive-color = 'accent'\n[themes.paper]\nwidth = 3\n[theme]\ndark = 'night'\nhigh-contrast = 'paper'\n";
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
    assert_eq!(notices(&d, from, Some(EventName::ThemeChanged))[0].text_field("theme-reason"), Some("appearance"));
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
        r#"{"_event":"display-changed","_initial":"true","displays":"2"}"#,
    ] {
        assert!(lines.contains(&want.into()));
    }
    assert!(s.initial.iter().all(|n| !n.fields.keys().any(|k| k.starts_with("prev-"))));
    let id = d.command("subscribe display-changed theme-changed display-changed");
    assert_eq!(
        stream(&d, id).unwrap().1.initial.iter().map(|n| n.event).collect::<Vec<_>>(),
        [EventName::DisplayChanged, EventName::ThemeChanged]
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
    let mut d = launched("[bindings]\n[triggers]\nt = 'retile'\n", WorldConfig::default());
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

#[test]
fn subscribe_workspaces_snapshot_occupancy_and_dedup() {
    let cfg = format!("{SUB_CFG}[workspace-to-display]\n3 = 'secondary'\n4 = 'secondary'\n");
    let mut d = launched(&cfg, two_displays());
    d.world.apply(Op::LaunchApp(Some("com.example.App".into())));
    settle(&mut d, Duration::from_millis(500));

    // Initial snapshot on subscribe workspaces carries "_initial":"true" and structured workspaces array.
    let id = d.command("subscribe workspaces");
    let (_, s) = stream(&d, id).expect("workspaces stream");
    assert_eq!(s.initial.len(), 1);
    assert_eq!(s.initial[0].event, EventName::Workspaces);
    let init_line = s.initial[0].line();
    assert!(init_line.len() <= NOTICE_LINE_LIMIT);
    let init_json: serde_json::Value = serde_json::from_str(&init_line).expect("valid single-parse json");
    assert_eq!(init_json["_event"], "workspaces");
    assert_eq!(init_json["_initial"], "true");
    assert!(init_json.get("mode").is_none());
    let ws_arr = init_json["workspaces"].as_array().expect("workspaces array");
    // 4 workspaces across 2 displays: monitor 1 has [1, 2], monitor 2 has [3, 4].
    assert_eq!(ws_arr.len(), 4);
    assert_eq!(ws_arr[0]["id"], "1");
    assert_eq!(ws_arr[0]["focused"], true);
    assert_eq!(ws_arr[0]["visible"], true);
    assert_eq!(ws_arr[0]["occupied"], false);
    assert_eq!(ws_arr[0]["monitor"], "1");
    assert_eq!(ws_arr[1]["id"], "2");
    assert_eq!(ws_arr[1]["visible"], false);
    assert_eq!(ws_arr[1]["focused"], false);
    assert_eq!(ws_arr[1]["monitor"], "1");
    assert_eq!(ws_arr[2]["id"], "3");
    assert_eq!(ws_arr[2]["visible"], true);
    assert_eq!(ws_arr[2]["focused"], false);
    assert_eq!(ws_arr[2]["monitor"], "2");

    // --no-send-initial suppresses the initial snapshot line.
    let id = d.command("subscribe --no-send-initial workspaces");
    assert!(stream(&d, id).expect("no-initial stream").1.initial.is_empty());

    // Opening a window flips workspace 1 occupied=true.
    let from = d.effects.len();
    d.world.apply(Op::OpenWindow(0, Rect::new(40.0, 60.0, 500.0, 400.0)));
    settle(&mut d, Duration::from_millis(500));
    let ws_notices = notices(&d, from, Some(EventName::Workspaces));
    assert_eq!(ws_notices.len(), 1, "expected 1 workspaces notice on window open");
    let v: serde_json::Value = serde_json::from_str(&ws_notices[0].line()).unwrap();
    assert!(v.get("_initial").is_none());
    assert_eq!(v["workspaces"][0]["occupied"], true);

    // Opening a second window on the SAME workspace does not change occupancy -> deduped (0 notices).
    let from = d.effects.len();
    d.world.apply(Op::OpenWindow(0, Rect::new(560.0, 60.0, 500.0, 400.0)));
    settle(&mut d, Duration::from_millis(500));
    assert!(notices(&d, from, Some(EventName::Workspaces)).is_empty(), "unchanged occupancy must dedup");

    // Moving one window from ws 1 to ws 2 marks ws 2 occupied while ws 1 stays occupied.
    let wid0 = d.world.window_ids_sorted()[0];
    let from = d.effects.len();
    let _ = run_cmd(&mut d, &format!("move-window-to-workspace --window-id {} 2", wid0.get()));
    let ws_notices = notices(&d, from, Some(EventName::Workspaces));
    assert_eq!(ws_notices.len(), 1);
    let v: serde_json::Value = serde_json::from_str(&ws_notices[0].line()).unwrap();
    assert_eq!(v["workspaces"][0]["occupied"], true);
    assert_eq!(v["workspaces"][1]["id"], "2");
    assert_eq!(v["workspaces"][1]["occupied"], true);

    // Switching workspace 1 -> 2 updates visible/focused while keeping ws 1 occupied (parked window).
    let from = d.effects.len();
    let _ = run_cmd(&mut d, "workspace 2");
    let ws_notices = notices(&d, from, Some(EventName::Workspaces));
    assert!(!ws_notices.is_empty());
    let v: serde_json::Value = serde_json::from_str(&ws_notices.last().unwrap().line()).unwrap();
    assert_eq!(v["workspaces"][0]["visible"], false);
    assert_eq!(v["workspaces"][0]["focused"], false);
    assert_eq!(v["workspaces"][0]["occupied"], true);
    assert_eq!(v["workspaces"][1]["visible"], true);
    assert_eq!(v["workspaces"][1]["focused"], true);
    assert_eq!(v["workspaces"][1]["occupied"], true);

    // Repeating workspace 2 is a no-op -> deduped (0 notices).
    let from = d.effects.len();
    let _ = run_cmd(&mut d, "workspace 2");
    assert!(notices(&d, from, Some(EventName::Workspaces)).is_empty());

    // Focus monitor 2 shifts focused flag to monitor 2's visible workspace (ws 3).
    let from = d.effects.len();
    let _ = run_cmd(&mut d, "focus-monitor 2");
    let ws_notices = notices(&d, from, Some(EventName::Workspaces));
    assert_eq!(ws_notices.len(), 1);
    let v: serde_json::Value = serde_json::from_str(&ws_notices[0].line()).unwrap();
    assert_eq!(v["workspaces"][2]["focused"], true);
    assert_eq!(v["workspaces"][1]["focused"], false);

    // Closing the window on ws 2 flips ws 2 occupied=false.
    let from = d.effects.len();
    d.world.apply(Op::CloseWindow(0));
    settle(&mut d, Duration::from_millis(500));
    let ws_notices = notices(&d, from, Some(EventName::Workspaces));
    assert_eq!(ws_notices.len(), 1);
    let v: serde_json::Value = serde_json::from_str(&ws_notices[0].line()).unwrap();
    assert_eq!(v["workspaces"][1]["occupied"], false);

    // Disconnecting display 2 reassigns all 4 workspaces to monitor 1 and emits a snapshot.
    let from = d.effects.len();
    d.world.apply(Op::DisconnectDisplay(1));
    settle(&mut d, Duration::from_millis(500));
    let ws_notices = notices(&d, from, Some(EventName::Workspaces));
    assert!(!ws_notices.is_empty());
    let v: serde_json::Value = serde_json::from_str(&ws_notices.last().unwrap().line()).unwrap();
    assert!(v["workspaces"].as_array().unwrap().iter().all(|w| w["monitor"] == "1"));

    // Pre-startup subscriber (before Accessibility trust) receives no initial line, then receives
    // a live workspaces snapshot immediately once startup completes.
    let mut pre = Driver::new(WorldConfig { trusted: false, ..WorldConfig::default() });
    pre.world.apply(Op::WriteConfig("workspaces = 3\n".into()));
    pre.launch();
    settle(&mut pre, Duration::from_millis(100));
    let id = pre.command("subscribe workspaces");
    assert!(stream(&pre, id).expect("pre-startup stream").1.initial.is_empty());
    let from = pre.effects.len();
    pre.world.apply(Op::GrantAccessibility);
    settle(&mut pre, Duration::from_secs(2));
    let startup_ws = notices(&pre, from, Some(EventName::Workspaces));
    assert_eq!(startup_ws.len(), 1, "expected 1 workspaces notice on startup");
    let v: serde_json::Value = serde_json::from_str(&startup_ws[0].line()).unwrap();
    assert_eq!(v["workspaces"].as_array().unwrap().len(), 3);
}

#[test]
fn idle_ui_timers_are_gated_by_status_item_hotkeys_and_sleep_wake() {
    use gary_wm_core::ports::{Request, ScanRequest};
    use gary_wm_core::power::PowerEvent;
    use gary_wm_core::timer::{TimerCommand, TimerKind};

    let has_arm = |fx: &[Effect], kind: TimerKind| {
        fx.iter().any(|e| matches!(e, Effect::Timer(TimerCommand::Arm { id, .. }) if id.kind == kind))
    };
    let has_cancel = |fx: &[Effect], kind: TimerKind| {
        fx.iter().any(|e| matches!(e, Effect::Timer(TimerCommand::Cancel(id)) if id.kind == kind))
    };
    let has_tiler_scan_req =
        |fx: &[Effect]| fx.iter().any(|e| matches!(e, Effect::Request(Request::Scan(ScanRequest::OtherTilers(_)))));

    // Default config (`status-item = false`, hotkeys active): StatusRefresh is NOT armed and
    // OtherTilers scan is skipped, while TilerScan IS armed for drift/stall probes.
    let mut d = launched("", WorldConfig::default());
    assert!(!has_arm(&d.effects, TimerKind::StatusRefresh));
    assert!(has_arm(&d.effects, TimerKind::TilerScan));
    assert!(!has_tiler_scan_req(&d.effects));
    assert_eq!(d.wm.check_invariants(), Ok(()));

    // Hotkey tap failure arms StatusRefresh so tap creation retries; recovery cancels it.
    let fx = d.input(Event::TapStarted { running: false });
    assert!(has_arm(&fx, TimerKind::StatusRefresh));
    assert_eq!(d.wm.check_invariants(), Ok(()));

    let fx = d.input(Event::TapStarted { running: true });
    assert!(has_cancel(&fx, TimerKind::StatusRefresh));
    assert_eq!(d.wm.check_invariants(), Ok(()));

    // Enabling status-item arms StatusRefresh and triggers an OtherTilers scan.
    let fx = d.input(Event::ConfigChanged(Box::new(gary_wm_config::Config::parse("status-item = true\n"))));
    assert!(has_arm(&fx, TimerKind::StatusRefresh));
    assert!(has_tiler_scan_req(&fx));
    assert_eq!(d.wm.check_invariants(), Ok(()));

    // Sleep cancels both StatusRefresh and TilerScan; wake re-arms both once settled.
    let fx = d.input(Event::Power(PowerEvent::WillSleep));
    assert!(has_cancel(&fx, TimerKind::StatusRefresh));
    assert!(has_cancel(&fx, TimerKind::TilerScan));
    assert_eq!(d.wm.check_invariants(), Ok(()));

    let from = d.effects.len();
    d.input(Event::Power(PowerEvent::DidWake));
    settle(&mut d, Duration::from_secs(1));
    assert!(has_arm(&d.effects[from..], TimerKind::StatusRefresh));
    assert!(has_arm(&d.effects[from..], TimerKind::TilerScan));
    assert_eq!(d.wm.check_invariants(), Ok(()));

    // Disabling status-item cancels StatusRefresh again.
    let fx = d.input(Event::ConfigChanged(Box::new(gary_wm_config::Config::parse("status-item = false\n"))));
    assert!(has_cancel(&fx, TimerKind::StatusRefresh));
    assert_eq!(d.wm.check_invariants(), Ok(()));
}

#[test]
fn static_notice_fields_match_variable_notice_json() {
    let vars = std::collections::BTreeMap::from([
        ("GARY_WM_WORKSPACE".into(), "2".into()),
        ("GARY_WM_PREV_WORKSPACE".into(), "1".into()),
        ("GARY_WM_DISPLAY".into(), "1".into()),
    ]);
    let from_vars = Notice::from_variables(EventName::WorkspaceChanged, &vars);
    let from_static = Notice::from_static_fields(
        EventName::WorkspaceChanged,
        [("workspace", "2".into()), ("prev-workspace", "1".into()), ("display", "1".into())],
    );
    assert_eq!(from_static.line(), from_vars.line());
    assert_eq!(from_static.text_field("workspace"), Some("2"));
}

#[test]
fn gary_bus_events_update_theme_and_insets_preserve_preview_and_revert_on_disconnect() {
    use gary_wm_config::{Config, GaryInsets, GaryPalette, ScreenInsets};

    let toml = "[borders]\nenabled = true\nactive-color = 'gary:accent'\n";
    let mut d = launched(toml, WorldConfig::default());
    let disk_accent = d.wm.look().active_color;

    let preview = GaryPalette::parse("mode = 'dark'\nbackground = '#101018'\naccent = '#ff5500'\n");
    let preview_accent = preview.color("accent").expect("preview accent");
    assert_ne!(preview_accent, disk_accent);
    d.input(Event::GaryTheme { palette: preview.clone(), preview: true });
    assert_eq!(d.wm.look().active_color, preview_accent);
    assert_eq!(d.wm.check_invariants(), Ok(()));

    let reloaded = Config::parse(toml).expect("reload config");
    d.input(Event::ConfigChanged(Box::new(Ok(reloaded))));
    assert_eq!(d.wm.look().active_color, preview_accent);

    let mut live_insets = GaryInsets::default();
    live_insets.displays.insert("*".to_owned(), ScreenInsets { top: 44, bottom: 0, left: 0, right: 0 });
    d.input(Event::GaryInsets(live_insets.clone()));
    assert_eq!(d.wm.check_invariants(), Ok(()));

    d.input(Event::GaryBusDisconnected);
    assert_eq!(d.wm.look().active_color, disk_accent);
    assert_eq!(d.wm.check_invariants(), Ok(()));
}
