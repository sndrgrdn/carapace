#![allow(unsafe_code)]

#[cfg(target_os = "macos")]
fn main() -> Result<(), String> {
    mac::run()
}

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
mod mac {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gary_wm_macos::appkit::appearance::{Appearance, AppearanceObserver};
    use objc2::MainThreadMarker;
    use objc2_app_kit::{
        NSAppearance, NSApplication, NSSystemColorsDidChangeNotification, NSWorkspace,
        NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification,
    };
    use objc2_foundation::{NSDate, NSNotificationCenter, NSRunLoop, ns_string};

    #[expect(clippy::disallowed_methods, reason = "live check opt-in")]
    fn live() -> bool {
        std::env::var_os("GARY_WM_LIVE").is_some_and(|v| v == "1")
    }

    fn settle() {
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.3));
    }

    fn check(ok: bool, what: &str) -> Result<(), String> {
        if ok {
            println!("ok: {what}");
            Ok(())
        } else {
            Err(format!("failed: {what}"))
        }
    }

    fn set_dark(app: &NSApplication, dark: bool) {
        let name = if dark {
            ns_string!("NSAppearanceNameDarkAqua")
        } else {
            ns_string!("NSAppearanceNameAqua")
        };
        app.setAppearance(NSAppearance::appearanceNamed(name).as_deref());
        settle();
    }

    pub fn run() -> Result<(), String> {
        if !live() {
            println!("skipped: set GARY_WM_LIVE=1");
            return Ok(());
        }
        let mtm = MainThreadMarker::new().ok_or("not on the main thread")?;
        let app = NSApplication::sharedApplication(mtm);
        let samples: Rc<RefCell<Vec<Appearance>>> = Rc::default();
        let sink = Rc::clone(&samples);
        let (observer, launch) = AppearanceObserver::start(mtm, move |s| sink.borrow_mut().push(s));
        check(
            launch.accent_rgba.iter().all(|c| (0.0..=1.0).contains(c)),
            "accent components in 0..=1",
        )?;
        check(observer.started(), "observing after start")?;
        let count = || samples.borrow().len();
        let last = || samples.borrow().last().copied();
        set_dark(&app, !launch.dark);
        check(
            last().is_some_and(|s| s.dark != launch.dark),
            "appearance flipped",
        )?;
        set_dark(&app, launch.dark);
        check(
            last().is_some_and(|s| s.dark == launch.dark),
            "appearance restored",
        )?;
        let before = count();
        // SAFETY: reading immutable AppKit notification constant and posting with no object.
        unsafe {
            NSNotificationCenter::defaultCenter()
                .postNotificationName_object(NSSystemColorsDidChangeNotification, None);
        }
        settle();
        check(count() > before, "system colors notification delivered")?;
        let before = count();
        // SAFETY: reading immutable AppKit notification constant and posting with no object.
        unsafe {
            NSWorkspace::sharedWorkspace()
                .notificationCenter()
                .postNotificationName_object(
                    NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification,
                    None,
                );
        }
        settle();
        check(
            count() > before,
            "accessibility display notification delivered",
        )?;
        observer.stop();
        let before = count();
        set_dark(&app, !launch.dark);
        app.setAppearance(None);
        settle();
        check(count() == before, "nothing delivered after stop")?;
        Ok(())
    }
}
