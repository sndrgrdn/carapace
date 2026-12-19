use gary_wm_config::Modifiers;
use gary_wm_core::effect::{
    Level, MenuEntry, MenuModel, OnboardingView, PlaceholderView, StatusView,
};
use gary_wm_core::event::{Event, MenuItemId, OnboardingAction};
use gary_wm_macos::MainThread;
use gary_wm_macos::appkit::application;
use gary_wm_macos::appkit::ui::{
    KeyModifiers, MenuEntrySpec, MenuItemSpec, MenuShortcut, MenuTagTracker, OnboardingButton,
    OnboardingContent, OnboardingWindow, PlaceholderPanels, PlaceholderSpec, StatusBarItem,
};
use gary_wm_macos::ax;

pub use gary_wm_macos::appkit::ui::appkit_frame;

use crate::platform::Seam;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MenuOpenings(MenuTagTracker);

impl MenuOpenings {
    pub fn open(&mut self) -> u32 {
        self.0.open()
    }
    pub fn tag(opening: u32, id: MenuItemId) -> isize {
        MenuTagTracker::tag(opening, id.0)
    }
    pub fn chosen(&self, tag: isize) -> Option<MenuItemId> {
        self.0.chosen(tag).map(MenuItemId)
    }
}

#[must_use]
pub const fn accessibility_onboarding_body(needs_protection_override: bool) -> &'static str {
    if needs_protection_override {
        "Gary WM moves and tiles windows through the Accessibility API. Turn Gary WM on under System Settings > Privacy & Security > Accessibility, and allow all-apps control under System Settings > Privacy & Security > System & App Protection Override. This window moves on by itself once it is allowed."
    } else {
        "Gary WM moves and tiles windows through the Accessibility API. Turn Gary WM on under Privacy & Security, Accessibility. This window moves on by itself once it is allowed."
    }
}

const ACCESSIBILITY_BUTTONS: &[OnboardingButton] = &[OnboardingButton {
    label: "Open Accessibility Settings",
    tag: 3,
}];

fn convert_entries(entries: &[MenuEntry]) -> Vec<MenuEntrySpec> {
    entries
        .iter()
        .map(|entry| match entry {
            MenuEntry::Separator => MenuEntrySpec::Separator,
            MenuEntry::Label(t) => MenuEntrySpec::Label(t.clone()),
            MenuEntry::Item(it) => MenuEntrySpec::Item(MenuItemSpec {
                id: it.id.0,
                title: it.title.clone(),
                enabled: it.enabled,
                checked: it.checked,
                tool_tip: it.tool_tip.clone(),
                shortcut: it.key.map(|c| MenuShortcut {
                    key: c.key.name().to_owned(),
                    modifiers: KeyModifiers {
                        shift: c.modifiers.contains(Modifiers::SHIFT),
                        ctrl: c.modifiers.contains(Modifiers::CTRL),
                        alt: c.modifiers.contains(Modifiers::ALT),
                        cmd: c.modifiers.contains(Modifiers::CMD),
                    },
                }),
            }),
            MenuEntry::Submenu { title, entries } => MenuEntrySpec::Submenu {
                title: title.clone(),
                entries: convert_entries(entries),
            },
        })
        .collect()
}

pub struct AppUi {
    mtm: MainThread,
    seam: Seam,
    on_menu: fn() -> Option<MenuModel>,
    status: Option<StatusBarItem>,
    window: OnboardingWindow,
    placeholders: PlaceholderPanels,
    gone: bool,
}

impl AppUi {
    pub fn new(mtm: MainThread, seam: Seam, on_menu: fn() -> Option<MenuModel>) -> Self {
        let s_btn = seam.clone();
        let s_close = seam.clone();
        let window = OnboardingWindow::new(
            mtm,
            move |tag| {
                let act = match tag {
                    3 => OnboardingAction::OpenAccessibilitySettings,
                    _ => return,
                };
                s_btn.deliver(Event::Onboarding(act));
            },
            move || s_close.deliver(Event::Onboarding(OnboardingAction::WindowClosed)),
        );
        Self {
            mtm,
            seam,
            on_menu,
            status: None,
            window,
            placeholders: PlaceholderPanels::new(mtm),
            gone: false,
        }
    }

    pub fn placeholders(&mut self, view: PlaceholderView) {
        if self.gone {
            return;
        }
        let spec = match view {
            PlaceholderView::Hidden => PlaceholderSpec::Hidden,
            PlaceholderView::Shown {
                home,
                target,
                below,
                radius,
            } => PlaceholderSpec::Shown {
                home,
                target,
                below,
                radius,
            },
        };
        self.placeholders.apply(spec);
    }

    pub fn status(&mut self, view: StatusView) {
        if self.gone {
            return;
        }
        let StatusView::Shown {
            title,
            appears_disabled,
        } = view
        else {
            self.status = None;
            return;
        };
        let mtm = self.mtm;
        let on_menu = self.on_menu;
        let seam = &self.seam;
        let item = self.status.get_or_insert_with(|| {
            let s_choose = seam.clone();
            let s_stale = seam.clone();
            StatusBarItem::new(
                mtm,
                move || convert_entries(&on_menu().unwrap_or_default().entries),
                move |id| s_choose.deliver(Event::MenuChosen(MenuItemId(id))),
                move |stale_title| {
                    s_stale.log(
                        Level::Warning,
                        format!("ui: stale menu item {stale_title:?}"),
                    );
                },
            )
        });
        item.set_appearance(&title, appears_disabled);
    }

    pub fn onboarding(&mut self, view: OnboardingView) {
        if self.gone {
            return;
        }
        let content = match view {
            OnboardingView::Closed => {
                self.window.close();
                return;
            }
            OnboardingView::Accessibility => OnboardingContent {
                title: "Gary WM needs Accessibility",
                body: accessibility_onboarding_body(ax::needs_protection_override()),
                buttons: ACCESSIBILITY_BUTTONS,
            },
        };
        self.window.show(content);
    }

    pub fn login_item(&mut self, wanted: bool) {
        if self.gone {
            return;
        }
        if let Err(msg) = application::set_login_item(wanted) {
            self.seam.log(Level::Warning, format!("login item: {msg}"));
        }
    }

    pub fn open(&mut self, target: &str) {
        if !self.gone {
            application::open_url_or_path(target);
        }
    }

    pub fn beep(&mut self) {
        if !self.gone {
            application::beep();
        }
    }

    pub fn shutdown(&mut self) {
        if self.gone {
            return;
        }
        self.status = None;
        self.window.close();
        self.placeholders.close_all();
        self.gone = true;
    }
}
