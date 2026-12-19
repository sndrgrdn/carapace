use gary_wm::cli::{
    Bundle, DoctorFinding, DoctorLevel, DoctorSystemSnapshot, Environment, ExitStatus, Host,
    evaluate_system_checks, other_tilers, run,
};
use gary_wm_macos::appkit::workspace::SecureInputStatus;
use gary_wm_macos::spi::SpiProbeReport;
use gary_wm_types::Pid;

#[derive(Default)]
struct DoctorHost {
    stdout: String,
    stderr: String,
}

impl Host for DoctorHost {
    fn stdout(&mut self, text: &str) -> bool {
        self.stdout.push_str(text);
        true
    }
    fn stderr(&mut self, text: &str) {
        self.stderr.push_str(text);
    }
}

#[test]
fn other_tilers_and_core_tilers_named_match_all_tilers() {
    let inputs = [
        "AeroSpace",
        "amethyst",
        "yabai",
        "KIWIDESK",
        "spaceman",
        "Rift",
        "OmniWM",
        "paneru",
        "yashiki",
        "defi",
        "tatami",
        "trimwm",
        "parket",
        "mimi",
        "bobrwm",
        "nehir",
        "komorebi",
        "FlashSpace",
        "Loop",
        "Safari",
        "Finder",
        "yabai",
    ];
    let cli_found = other_tilers(inputs);
    let core_found = gary_wm_core::ui::tilers_named(&inputs);
    assert_eq!(cli_found.len(), 19);
    assert_eq!(core_found.len(), 19);
    assert_eq!(gary_wm_core::ui::tilers_named(&core_found), core_found);
    for expected in [
        "AeroSpace",
        "Amethyst",
        "BobrWM",
        "Defi",
        "FlashSpace",
        "KiwiDesk",
        "Komorebi",
        "Loop",
        "Mimi",
        "Nehir",
        "OmniWM",
        "Paneru",
        "Parket",
        "Rift",
        "Spaceman",
        "Tatami",
        "TrimWM",
        "Yashiki",
        "yabai",
    ] {
        assert!(cli_found.iter().any(|name| name == expected), "{expected}");
        assert!(core_found.iter().any(|name| name == expected), "{expected}");
    }
    assert!(other_tilers(["Safari", "Terminal"]).is_empty());
}

fn healthy_doctor_snapshot() -> DoctorSystemSnapshot {
    DoctorSystemSnapshot {
        os_version: (27, 3, 0),
        all_apps_trust_keys_present: true,
        trusted_standard: true,
        trusted_all_apps: true,
        display_count: 2,
        screens_have_separate_spaces: Some(true),
        user_spaces_per_display: vec![("display 1".into(), 1), ("display 2".into(), 1)],
        stage_manager_enabled: Some(false),
        expose_group_apps: Some(true),
        spi_probe: SpiProbeReport {
            set_front_process_with_options: true,
            post_event_record_to: true,
            get_key_focus_process: true,
            get_process_for_pid: true,
            copy_managed_display_spaces: true,
            managed_displays_copy_role_windows: true,
        },
        secure_event_input: SecureInputStatus::Inactive,
        swipe_enabled: false,
        swipe_animate: true,
        swipe_fingers: 3,
        native_horiz_swipe_conflict: None,
    }
}

fn warnings_of(findings: &[DoctorFinding]) -> Vec<String> {
    findings
        .iter()
        .filter(|f| f.level == DoctorLevel::Warning)
        .map(|f| f.message.clone())
        .collect()
}

#[test]
fn doctor_system_checks_cover_all_seven_diagnostics_and_clean_baseline() {
    let healthy = healthy_doctor_snapshot();
    let baseline = evaluate_system_checks(&healthy);
    assert!(warnings_of(&baseline).is_empty(), "{baseline:?}");

    let mut tcc_split = healthy.clone();
    tcc_split.trusted_all_apps = false;
    let tcc_warns = warnings_of(&evaluate_system_checks(&tcc_split));
    assert_eq!(tcc_warns.len(), 1);
    assert!(tcc_warns[0].contains("System & App Protection Override"));

    let mut no_separate = healthy.clone();
    no_separate.screens_have_separate_spaces = Some(false);
    let sep_warns = warnings_of(&evaluate_system_checks(&no_separate));

    let mut swipe_conflict = healthy.clone();
    swipe_conflict.swipe_enabled = true;
    swipe_conflict.swipe_fingers = 3;
    swipe_conflict.native_horiz_swipe_conflict = Some(true);
    let swipe_warns = warnings_of(&evaluate_system_checks(&swipe_conflict));
    assert_eq!(swipe_warns.len(), 1);
    assert!(swipe_warns[0].contains("3-finger horizontal trackpad swipe"));

    let mut swipe_clean = swipe_conflict;
    swipe_clean.native_horiz_swipe_conflict = Some(false);
    assert!(warnings_of(&evaluate_system_checks(&swipe_clean)).is_empty());
    assert_eq!(sep_warns.len(), 1);
    assert!(sep_warns[0].contains("Displays have separate Spaces"));

    let mut single_display = no_separate;
    single_display.display_count = 1;
    assert!(warnings_of(&evaluate_system_checks(&single_display)).is_empty());

    let mut multi_spaces = healthy.clone();
    multi_spaces.user_spaces_per_display = vec![("display 1 (Built-in)".into(), 3)];
    let space_warns = warnings_of(&evaluate_system_checks(&multi_spaces));
    assert_eq!(space_warns.len(), 1);
    assert!(space_warns[0].contains("3 native Desktop Spaces"));

    let mut stage_mgr = healthy.clone();
    stage_mgr.stage_manager_enabled = Some(true);
    let stage_warns = warnings_of(&evaluate_system_checks(&stage_mgr));
    assert_eq!(stage_warns.len(), 1);
    assert!(stage_warns[0].contains("Stage Manager"));

    let mut no_group = healthy.clone();
    no_group.expose_group_apps = Some(false);
    let group_warns = warnings_of(&evaluate_system_checks(&no_group));
    assert_eq!(group_warns.len(), 1);
    assert!(group_warns[0].contains("defaults write com.apple.dock expose-group-apps -bool true"));
    let mut unset_group = healthy.clone();
    unset_group.expose_group_apps = None;
    assert!(warnings_of(&evaluate_system_checks(&unset_group)).is_empty());

    let mut missing_spi = healthy.clone();
    missing_spi.spi_probe.post_event_record_to = false;
    missing_spi.spi_probe.managed_displays_copy_role_windows = false;
    let spi_warns = warnings_of(&evaluate_system_checks(&missing_spi));
    assert_eq!(spi_warns.len(), 1);
    assert!(spi_warns[0].contains("SLPSPostEventRecordTo"));
    assert!(spi_warns[0].contains("SLSManagedDisplaysCopyRoleWindows"));

    let mut secure_pid = healthy.clone();
    secure_pid.secure_event_input = SecureInputStatus::Active {
        pid: Some(Pid::new(777).unwrap()),
    };
    let sec_pid_warns = warnings_of(&evaluate_system_checks(&secure_pid));
    assert_eq!(sec_pid_warns.len(), 1);
    assert!(sec_pid_warns[0].contains("Secure Event Input"));
    assert!(sec_pid_warns[0].contains("777"));

    let mut secure_no_pid = healthy;
    secure_no_pid.secure_event_input = SecureInputStatus::Active { pid: None };
    let sec_no_pid_warns = warnings_of(&evaluate_system_checks(&secure_no_pid));
    assert_eq!(sec_no_pid_warns.len(), 1);
    assert!(sec_no_pid_warns[0].contains("Secure Event Input"));
}

#[test]
fn doctor_cli_runs_read_only_in_temp_environment() {
    let tmp = std::env::temp_dir().join(format!("gary-wm-doctor-cli-{}", std::process::id()));
    let _ignored = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let env = Environment {
        home: tmp.clone(),
        temp_dir: tmp.clone(),
        current_dir: tmp.clone(),
        bundle: Bundle::default(),
    };
    let mut host = DoctorHost::default();
    let status = run(vec!["doctor".into()], env, &mut host);
    assert_eq!(status, ExitStatus::Success);
    assert!(host.stdout.contains("gary-wm doctor"));
    assert!(host.stdout.contains("Stage Manager"));
    assert!(host.stdout.contains("SkyLight/HIServices SPI"));
    assert!(host.stdout.contains("Secure Event Input"));
    assert!(host.stdout.contains("0 errors,"));
    let _ignored = std::fs::remove_dir_all(&tmp);
}
