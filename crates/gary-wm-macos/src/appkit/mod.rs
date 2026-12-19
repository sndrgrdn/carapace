pub mod appearance;
pub mod application;
pub mod border_panel;
pub mod bundle;
pub mod display_link;
pub mod displays;
pub mod power;
pub mod swipe_overlay;
pub mod ui;
pub mod workspace;

use std::panic::{AssertUnwindSafe, catch_unwind};

pub(crate) fn guarded<T>(body: impl FnOnce() -> T) -> Option<T> {
    catch_unwind(AssertUnwindSafe(body)).ok()
}

/// Main-thread verification entrypoints for Objective-C delegates and targets.
#[cfg(feature = "testing")]
pub mod testing {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use objc2::MainThreadMarker;

    struct DropFlag(Rc<Cell<bool>>);

    impl Drop for DropFlag {
        fn drop(&mut self) {
            self.0.set(true);
        }
    }

    pub(crate) struct SelfDropProbe<T> {
        owner: Rc<RefCell<Option<T>>>,
        dropped: Rc<Cell<bool>>,
        alive_in_cb: Rc<Cell<bool>>,
    }

    pub(crate) struct SelfDropTrigger<T> {
        owner: Rc<RefCell<Option<T>>>,
        dropped: Rc<Cell<bool>>,
        alive_in_cb: Rc<Cell<bool>>,
        _flag: DropFlag,
    }

    impl<T> SelfDropProbe<T> {
        pub(crate) fn new() -> (Self, SelfDropTrigger<T>) {
            let owner = Rc::new(RefCell::new(None));
            let dropped = Rc::new(Cell::new(false));
            let alive_in_cb = Rc::new(Cell::new(false));
            let trigger = SelfDropTrigger {
                owner: Rc::clone(&owner),
                dropped: Rc::clone(&dropped),
                alive_in_cb: Rc::clone(&alive_in_cb),
                _flag: DropFlag(Rc::clone(&dropped)),
            };
            (
                Self {
                    owner,
                    dropped,
                    alive_in_cb,
                },
                trigger,
            )
        }

        pub(crate) fn arm(&self, value: T) {
            *self.owner.borrow_mut() = Some(value);
        }

        pub(crate) fn verify(
            &self,
            uaf_err: &'static str,
            leak_err: &'static str,
        ) -> Result<(), &'static str> {
            if !self.alive_in_cb.get() {
                return Err(uaf_err);
            }
            if !self.dropped.get() {
                return Err(leak_err);
            }
            Ok(())
        }
    }

    impl<T> SelfDropTrigger<T> {
        pub(crate) fn drop_owner(&self) {
            drop(self.owner.borrow_mut().take());
            self.alive_in_cb.set(!self.dropped.get());
        }

        pub(crate) fn drop_owner_with(&self, cleanup: impl FnOnce(&T)) {
            if let Some(owned) = self.owner.borrow_mut().take() {
                cleanup(&owned);
                drop(owned);
            }
            self.alive_in_cb.set(!self.dropped.get());
        }
    }

    /// Verifies `MenuDelegate` survives re-entrant teardown in `menuNeedsUpdate:` and `chosen:`.
    pub fn verify_menu_delegate_reentrant_drop(mtm: MainThreadMarker) -> Result<(), &'static str> {
        super::ui::menu::verify_reentrant_drop(mtm)
    }

    /// Verifies `TickTarget::tick` survives re-entrant self-drop.
    pub fn verify_display_link_target_reentrant_drop(
        mtm: MainThreadMarker,
    ) -> Result<(), &'static str> {
        super::display_link::verify_reentrant_drop(mtm)
    }

    /// Verifies `AppearanceKvo` survives re-entrant self-drop in `observeValueForKeyPath:` and `garyWmAppearanceChanged`.
    pub fn verify_appearance_kvo_reentrant_drop(mtm: MainThreadMarker) -> Result<(), &'static str> {
        super::appearance::verify_reentrant_drop(mtm)
    }

    /// Verifies `OnboardingHandler` survives re-entrant self-drop in `windowWillClose:` and `pressed:`.
    pub fn verify_onboarding_handler_reentrant_drop(
        mtm: MainThreadMarker,
    ) -> Result<(), &'static str> {
        super::ui::onboarding::verify_reentrant_drop(mtm)
    }
}
