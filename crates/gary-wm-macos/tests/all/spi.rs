#![cfg(all(test, target_os = "macos"))]
use gary_wm_macos::spi::{
    FLOATING_TAG, WindowRow, filter_space_window_ids, is_27_3_or_later, is_minimized, is_visible,
    pick_focused_window,
};
use gary_wm_types::WindowId;

#[test]
fn focused_window_filter_covers_pre_26_3_and_ordered_in_zero_attributes() {
    let row =
        |id: u32, parent: Option<u32>, tags: u64, attributes: u64, level: i32, ordered_in: bool| {
            WindowRow {
                id: WindowId::new(id),
                parent: parent.and_then(WindowId::new),
                tags,
                attributes,
                level,
                ordered_in,
                is_sticky: false,
            }
        };
    let doc_floating = FLOATING_TAG | (1 << 31);
    assert_eq!(
        pick_focused_window([
            row(1, None, doc_floating, 0x2, 3, false),
            row(2, Some(1), doc_floating, 0x2, 0, false),
            row(3, None, doc_floating | (1 << 7), 0x2, 0, false),
            row(4, None, doc_floating | (1 << 18), 0x2, 0, false),
            row(5, None, doc_floating, 0, 0, false),
            WindowRow {
                id: None,
                parent: None,
                tags: 1,
                attributes: 0x2,
                level: 0,
                ordered_in: false,
                is_sticky: false,
            },
            row(6, None, doc_floating, 0x2, 0, false),
            row(7, None, 1, 0x2, 0, false),
        ]),
        WindowId::new(6)
    );
    assert_eq!(
        pick_focused_window([row(8, None, 1, 0x2, 0, false)]),
        WindowId::new(8)
    );
    // macOS 26.3+/27.3: attributes == 0, visibility determined via SLSWindowIsOrderedIn.
    assert_eq!(
        pick_focused_window([row(9, None, 1, 0, 0, false), row(10, None, 1, 0, 0, true),]),
        WindowId::new(10)
    );
    assert_eq!(
        pick_focused_window([row(11, None, doc_floating, 0, 0, true)]),
        WindowId::new(11)
    );
    assert_eq!(pick_focused_window([]), None);
}

#[test]
fn visibility_minimization_and_space_window_filtering_with_zero_attributes() {
    let min_tag = 0x1000_0000_0000_0000_u64;
    // Ordered-in window with attributes == 0 is visible and never minimized.
    assert!(is_visible(0, 1, true));
    assert!(!is_minimized(0, 1 | min_tag, true));
    // Pre-26.3 window with attributes == 0x2 is visible and not minimized.
    assert!(is_visible(0x2, 1, false));
    assert!(!is_minimized(0x2, 1 | min_tag, false));
    // Ordered-out window with attributes == 0 and min tag is not visible, is minimized.
    assert!(!is_visible(0, 1 | min_tag, false));
    assert!(is_minimized(0, 1 | min_tag, false));

    let rows = [
        WindowRow {
            id: WindowId::new(1),
            parent: None,
            tags: 1,
            attributes: 0x2,
            level: 0,
            ordered_in: false,
            is_sticky: false,
        },
        WindowRow {
            id: WindowId::new(2),
            parent: None,
            tags: 1 | min_tag,
            attributes: 0,
            level: 0,
            ordered_in: true,
            is_sticky: false,
        },
        WindowRow {
            id: WindowId::new(3),
            parent: None,
            tags: 1 | min_tag,
            attributes: 0,
            level: 0,
            ordered_in: false,
            is_sticky: false,
        },
        WindowRow {
            id: WindowId::new(4),
            parent: None,
            tags: 1,
            attributes: 0,
            level: 0,
            ordered_in: false,
            is_sticky: false,
        },
    ];
    assert_eq!(
        filter_space_window_ids(rows, false),
        vec![WindowId::new(1).unwrap(), WindowId::new(2).unwrap()]
    );
    assert_eq!(
        filter_space_window_ids(rows, true),
        vec![
            WindowId::new(1).unwrap(),
            WindowId::new(2).unwrap(),
            WindowId::new(3).unwrap(),
        ]
    );
}

#[test]
fn macos_27_3_version_gate() {
    assert!(!is_27_3_or_later((26, 9, 9)));
    assert!(!is_27_3_or_later((27, 0, 0)));
    assert!(!is_27_3_or_later((27, 2, 9)));
    assert!(is_27_3_or_later((27, 3, 0)));
    assert!(is_27_3_or_later((27, 3, 1)));
    assert!(is_27_3_or_later((27, 4, 0)));
    assert!(is_27_3_or_later((28, 0, 0)));
}

#[test]
fn all_apps_trust_keys_resolve_on_macos_27_3_and_later() {
    let ver = gary_wm_macos::spi::os_version();
    let keys = gary_wm_macos::spi::ax_private::all_apps_trust_key_names();
    if is_27_3_or_later(ver) {
        let (opt, target) = keys.expect("all-apps trust keys must resolve on macOS 27.3+");
        assert!(!opt.is_empty() && !target.is_empty());
    }
}
