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
