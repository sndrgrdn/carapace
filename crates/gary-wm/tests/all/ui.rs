use gary_wm::platform::ui::{MenuOpenings, accessibility_onboarding_body, appkit_frame};
use gary_wm_core::event::MenuItemId;
use gary_wm_types::Rect;

#[test]
fn onboarding_accessibility_copy_mentions_protection_override_on_27_3() {
    let legacy = accessibility_onboarding_body(false);
    assert!(!legacy.contains("System & App Protection Override"));
    let modern = accessibility_onboarding_body(true);
    assert!(
        modern.contains("System Settings > Privacy & Security > System & App Protection Override")
    );
}

#[test]
fn menu_tags_expire_on_reopen() {
    let mut openings = MenuOpenings::default();
    assert_eq!(openings.chosen(1 << 32), None);
    let first = openings.open();
    let tag = MenuOpenings::tag(first, MenuItemId(7));
    assert_eq!(openings.chosen(tag), Some(MenuItemId(7)));
    let _ = openings.open();
    assert_eq!(openings.chosen(tag), None);
    assert_eq!(openings.chosen(-1), None);
}

#[test]
fn placeholder_appkit_frame_flips_around_primary_screen() {
    assert_eq!(
        appkit_frame(Rect::new(100.0, 40.0, 500.0, 300.0), 1080.0),
        Rect::new(100.0, 740.0, 500.0, 300.0)
    );
    assert_eq!(
        appkit_frame(Rect::new(0.0, 0.0, 1920.0, 1080.0), 1080.0),
        Rect::new(0.0, 0.0, 1920.0, 1080.0)
    );
}
