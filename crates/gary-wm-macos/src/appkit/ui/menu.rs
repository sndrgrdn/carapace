use std::cell::Cell;

use gary_wm_types::swift::text;
use objc2::rc::Retained;
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSControlStateValueOff, NSControlStateValueOn, NSEventModifierFlags, NSFont, NSFontWeightBold,
    NSMenu, NSMenuDelegate, NSMenuItem, NSStatusBar, NSStatusItem, NSVariableStatusItemLength,
};
use objc2_foundation::{NSObject, NSString, ns_string};

use crate::appkit::guarded;

const _: () = assert!(isize::BITS == 64);

/// Tracks menu-opening generations so stale `NSMenuItem` tags cannot fire after a rebuild.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MenuTagTracker(u32);

impl MenuTagTracker {
    /// Advances the opening generation and returns the new non-zero generation number.
    pub fn open(&mut self) -> u32 {
        self.0 = if self.0 < i32::MAX.cast_unsigned() {
            self.0 + 1
        } else {
            1
        };
        self.0
    }

    /// Encodes `(opening, item_id)` into an `NSMenuItem` tag.
    #[must_use]
    pub fn tag(opening: u32, id: u32) -> isize {
        isize::try_from((i64::from(opening) << 32) | i64::from(id)).unwrap_or(-1)
    }

    /// Decodes a tag if and only if its opening generation matches the latest `open()`.
    #[must_use]
    pub fn chosen(&self, tag: isize) -> Option<u32> {
        let t = i64::try_from(tag).ok()?;
        let n = u32::try_from(t >> 32).ok()?;
        (self.0 != 0 && self.0 == n).then_some(u32::try_from(t & 0xFFFF_FFFF).ok()?)
    }
}

/// Modifier flags for a menu item keyboard equivalent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct KeyModifiers {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub cmd: bool,
}

/// Keyboard equivalent displayed on a menu item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuShortcut {
    pub key: String,
    pub modifiers: KeyModifiers,
}

/// Specification for one actionable `NSMenuItem`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuItemSpec {
    pub id: u32,
    pub title: String,
    pub enabled: bool,
    pub checked: bool,
    pub tool_tip: Option<String>,
    pub shortcut: Option<MenuShortcut>,
}

/// Plain-data specification of an entry in a status-bar `NSMenu`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuEntrySpec {
    Separator,
    Label(String),
    Item(MenuItemSpec),
    Submenu {
        title: String,
        entries: Vec<MenuEntrySpec>,
    },
}

const SPECIAL_KEYS: &str = "\
minus\t-\nequal\t=\nleft-bracket\t[\nright-bracket\t]\nbackslash\t\\\n\
semicolon\t;\nquote\t'\ncomma\t,\nperiod\t.\nslash\t/\nbacktick\t`\n\
section\t§\nspace\t \nenter\t\r\nesc\t\x1b\ntab\t\t\nbackspace\t\x08\n\
left\t\u{F702}\nright\t\u{F703}\nup\t\u{F700}\ndown\t\u{F701}\n\
page-up\t\u{F72C}\npage-down\t\u{F72D}\nhome\t\u{F729}\nend\t\u{F72B}\n\
forward-delete\t\u{F728}";

fn key_equiv(name: &str) -> Option<char> {
    if let Some(f) = name.strip_prefix('f').and_then(|s| s.parse::<u32>().ok()) {
        return char::from_u32(0xF703 + f);
    }
    SPECIAL_KEYS
        .split('\n')
        .find_map(|r| {
            r.split_once('\t')
                .filter(|(k, _)| *k == name)?
                .1
                .chars()
                .next()
        })
        .or_else(|| {
            (name.chars().count() == 1)
                .then(|| name.chars().next())
                .flatten()
        })
}

struct MenuIvars {
    on_open: Box<dyn Fn() -> Vec<MenuEntrySpec>>,
    on_choose: Box<dyn Fn(u32)>,
    on_stale: Box<dyn Fn(String)>,
    openings: Cell<MenuTagTracker>,
}

define_class!(
    // SAFETY: `NSObject` has no subclassing requirements and this class has no `Drop`.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[name = "GaryWmUiMenuDelegate"]
    #[ivars = MenuIvars]
    struct MenuDelegate;
    // SAFETY: `NSObjectProtocol` has no safety requirements.
    unsafe impl NSObjectProtocol for MenuDelegate {}
    // SAFETY: `menuNeedsUpdate:` matches `NSMenuDelegate`.
    unsafe impl NSMenuDelegate for MenuDelegate {
        // SAFETY: takes the menu about to open and returns nothing.
        #[unsafe(method(menuNeedsUpdate:))]
        fn menu_needs_update(&self, menu: &NSMenu) {
            let _ = guarded(|| {
                let iv = self.ivars();
                let entries = (iv.on_open)();
                let mut o = iv.openings.get();
                let opening = o.open();
                iv.openings.set(o);
                menu.removeAllItems();
                menu.setAutoenablesItems(false);
                fill_menu(self.mtm(), menu, &entries, self, opening);
            });
        }
    }
    impl MenuDelegate {
        // SAFETY: action method taking the chosen `NSMenuItem`.
        #[unsafe(method(chosen:))]
        fn chosen(&self, item: &NSMenuItem) {
            let _ = guarded(|| {
                let iv = self.ivars();
                match iv.openings.get().chosen(item.tag()) {
                    Some(id) => (iv.on_choose)(id),
                    None => (iv.on_stale)(item.title().to_string()),
                }
            });
        }
    }
);

fn fill_menu(
    mtm: MainThreadMarker,
    menu: &NSMenu,
    entries: &[MenuEntrySpec],
    target: &MenuDelegate,
    op: u32,
) {
    let make = |title: &str, act: Option<u32>, enabled: bool| {
        let (t, sel) = (NSString::from_str(title), act.map(|_| sel!(chosen:)));
        // SAFETY: `chosen:` is implemented on `MenuDelegate`, which outlives the menu.
        let item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &t,
                sel,
                ns_string!(""),
            )
        };
        if let Some(id) = act {
            // SAFETY: `target` implements `chosen:` and outlives the status menu.
            unsafe { item.setTarget(Some(target)) };
            item.setTag(MenuTagTracker::tag(op, id));
        }
        item.setEnabled(enabled);
        item
    };
    for entry in entries {
        match entry {
            MenuEntrySpec::Separator => menu.addItem(&NSMenuItem::separatorItem(mtm)),
            MenuEntrySpec::Label(t) => menu.addItem(&make(t, None, false)),
            MenuEntrySpec::Item(it) => {
                let item = make(&it.title, Some(it.id), it.enabled);
                if let Some(tip) = &it.tool_tip {
                    item.setToolTip(Some(&NSString::from_str(tip)));
                }
                item.setState(if it.checked {
                    NSControlStateValueOn
                } else {
                    NSControlStateValueOff
                });
                if let Some(shortcut) = &it.shortcut {
                    if let Some(ch) = key_equiv(&shortcut.key) {
                        item.setKeyEquivalent(&NSString::from_str(&ch.to_string()));
                    }
                    let m = shortcut.modifiers;
                    let bits = (usize::from(m.shift) << 17)
                        | (usize::from(m.ctrl) << 18)
                        | (usize::from(m.alt) << 19)
                        | (usize::from(m.cmd) << 20);
                    item.setKeyEquivalentModifierMask(NSEventModifierFlags::from_bits_retain(bits));
                }
                menu.addItem(&item);
            }
            MenuEntrySpec::Submenu { title, entries } => {
                let parent = make(title, None, true);
                let sub = NSMenu::new(mtm);
                sub.setAutoenablesItems(false);
                fill_menu(mtm, &sub, entries, target, op);
                parent.setSubmenu(Some(&sub));
                menu.addItem(&parent);
            }
        }
    }
}

/// RAII wrapper around a menu-bar `NSStatusItem` and its dynamic `NSMenu`.
pub struct StatusBarItem {
    mtm: MainThreadMarker,
    item: Retained<NSStatusItem>,
    _menu: Retained<NSMenu>,
    _delegate: Retained<MenuDelegate>,
    title: String,
    dimmed: bool,
}

impl StatusBarItem {
    /// Creates a status-bar item populated lazily when the user opens its menu.
    #[must_use]
    pub fn new(
        mtm: MainThreadMarker,
        on_open: impl Fn() -> Vec<MenuEntrySpec> + 'static,
        on_choose: impl Fn(u32) + 'static,
        on_stale: impl Fn(String) + 'static,
    ) -> Self {
        let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
        if let Some(btn) = item.button(mtm) {
            // SAFETY: `NSFontWeightBold` is an immutable `CGFloat` constant exported by AppKit.
            let bold = unsafe { NSFontWeightBold };
            btn.setFont(Some(&NSFont::monospacedDigitSystemFontOfSize_weight(
                13.0, bold,
            )));
        }
        let menu = NSMenu::new(mtm);
        item.setMenu(Some(&menu));
        let iv = MenuIvars {
            on_open: Box::new(on_open),
            on_choose: Box::new(on_choose),
            on_stale: Box::new(on_stale),
            openings: Cell::default(),
        };
        let del = MenuDelegate::alloc(mtm).set_ivars(iv);
        // SAFETY: `NSObject`'s `-init` returns an initialized object.
        let del: Retained<MenuDelegate> = unsafe { msg_send![super(del), init] };
        menu.setDelegate(Some(ProtocolObject::from_ref(&*del)));
        Self {
            mtm,
            item,
            _menu: menu,
            _delegate: del,
            title: String::new(),
            dimmed: false,
        }
    }

    /// Updates the status item's title and disabled appearance only when changed.
    pub fn set_appearance(&mut self, next_title: &str, appears_disabled: bool) {
        if let Some(btn) = self.item.button(self.mtm) {
            if !text::equal(&self.title, next_title) {
                btn.setTitle(&NSString::from_str(next_title));
            }
            if self.dimmed != appears_disabled {
                btn.setAppearsDisabled(appears_disabled);
            }
        }
        self.title.clear();
        self.title.push_str(next_title);
        self.dimmed = appears_disabled;
    }
}

impl Drop for StatusBarItem {
    fn drop(&mut self) {
        if let Some(m) = self.item.menu(self.mtm) {
            m.setDelegate(None);
        }
        NSStatusBar::systemStatusBar().removeStatusItem(&self.item);
    }
}
