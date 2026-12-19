use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send, sel};
use objc2_app_kit::{
    NSBackingStoreType, NSButton, NSControl, NSFont, NSLayoutAttribute, NSStackView, NSTextField,
    NSUserInterfaceLayoutOrientation, NSView, NSWindow, NSWindowDelegate, NSWindowStyleMask,
};
use objc2_foundation::{
    NSArray, NSEdgeInsets, NSNotification, NSObject, NSRect, NSSize, NSString, ns_string,
};

use crate::appkit::application::activate_ignoring_other_apps;
use crate::appkit::guarded;

/// Button specification for an onboarding dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OnboardingButton {
    pub label: &'static str,
    pub tag: isize,
}

/// Text and buttons displayed by [`OnboardingWindow`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OnboardingContent {
    pub title: &'static str,
    pub body: &'static str,
    pub buttons: &'static [OnboardingButton],
}

struct HandlerIvars {
    on_button: Rc<dyn Fn(isize)>,
    on_close: Rc<dyn Fn()>,
}

define_class!(
    // SAFETY: `NSObject` has no subclassing requirements and this class has no `Drop`.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[name = "GaryWmUiOnboardingHandler"]
    #[ivars = HandlerIvars]
    struct OnboardingHandler;
    // SAFETY: `NSObjectProtocol` has no safety requirements.
    unsafe impl NSObjectProtocol for OnboardingHandler {}
    // SAFETY: `windowWillClose:` matches `NSWindowDelegate`.
    unsafe impl NSWindowDelegate for OnboardingHandler {
        // SAFETY: takes the notification and returns nothing.
        #[unsafe(method(windowWillClose:))]
        fn window_will_close(&self, _: &NSNotification) {
            let _keep = self.retain();
            let _ = guarded(|| (self.ivars().on_close)());
        }
    }
    impl OnboardingHandler {
        // SAFETY: action method taking the pressed `NSControl`.
        #[unsafe(method(pressed:))]
        fn pressed(&self, sender: &NSControl) {
            let _keep = self.retain();
            let _ = guarded(|| (self.ivars().on_button)(sender.tag()));
        }
    }
);

/// Manages the single onboarding `NSWindow` and delivers button/close callbacks.
pub struct OnboardingWindow {
    mtm: MainThreadMarker,
    on_button: Rc<dyn Fn(isize)>,
    on_close: Rc<dyn Fn()>,
    window: Option<(Retained<NSWindow>, Retained<OnboardingHandler>)>,
}

impl OnboardingWindow {
    /// Creates an initially closed onboarding window controller.
    #[must_use]
    pub fn new(
        mtm: MainThreadMarker,
        on_button: impl Fn(isize) + 'static,
        on_close: impl Fn() + 'static,
    ) -> Self {
        Self {
            mtm,
            on_button: Rc::new(on_button),
            on_close: Rc::new(on_close),
            window: None,
        }
    }

    /// Shows or updates the onboarding window with `content` and brings it to front.
    pub fn show(&mut self, content: OnboardingContent) {
        let mtm = self.mtm;
        let (win, handler) = self.window.get_or_insert_with(|| {
            let h = OnboardingHandler::alloc(mtm).set_ivars(HandlerIvars {
                on_button: Rc::clone(&self.on_button),
                on_close: Rc::clone(&self.on_close),
            });
            // SAFETY: `NSObject`'s `-init` returns an initialized object.
            let handler: Retained<OnboardingHandler> = unsafe { msg_send![super(h), init] };
            let mask = NSWindowStyleMask::Titled | NSWindowStyleMask::Closable;
            let a = NSWindow::alloc(mtm);
            // SAFETY: `NSWindow`'s designated initializer with valid style and backing flags.
            let w = unsafe {
                NSWindow::initWithContentRect_styleMask_backing_defer(
                    a,
                    NSRect::ZERO,
                    mask,
                    NSBackingStoreType::Buffered,
                    false,
                )
            };
            w.setTitle(ns_string!("Gary WM"));
            // SAFETY: Rust owns the window via `Retained`.
            unsafe { w.setReleasedWhenClosed(false) };
            w.setDelegate(Some(ProtocolObject::from_ref(&*handler)));
            (w, handler)
        });
        let heading = NSTextField::labelWithString(&NSString::from_str(content.title), mtm);
        heading.setFont(Some(&NSFont::boldSystemFontOfSize(15.0)));
        let body = NSTextField::wrappingLabelWithString(&NSString::from_str(content.body), mtm);
        body.setPreferredMaxLayoutWidth(380.0);
        body.widthAnchor()
            .constraintEqualToConstant(380.0)
            .setActive(true);
        let t: &OnboardingHandler = handler;
        let buttons: Vec<_> = content
            .buttons
            .iter()
            .map(|btn| {
                let s = NSString::from_str(btn.label);
                // SAFETY: `pressed:` is implemented on `OnboardingHandler`, which outlives the window.
                let b = unsafe {
                    NSButton::buttonWithTitle_target_action(&s, Some(t), Some(sel!(pressed:)), mtm)
                };
                b.setTag(btn.tag);
                b
            })
            .collect();
        if let Some(first) = buttons.first() {
            first.setKeyEquivalent(ns_string!("\r"));
        }
        let rv: Vec<&NSView> = buttons.iter().map(|b| &**b as &NSView).collect();
        let row = NSStackView::stackViewWithViews(&NSArray::from_slice(&rv), mtm);
        let views: [&NSView; 3] = [&heading, &body, &row];
        let stack = NSStackView::stackViewWithViews(&NSArray::from_slice(&views), mtm);
        stack.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
        stack.setAlignment(NSLayoutAttribute::Leading);
        stack.setSpacing(12.0);
        stack.setEdgeInsets(NSEdgeInsets {
            top: 20.0,
            left: 20.0,
            bottom: 20.0,
            right: 20.0,
        });
        win.setContentView(Some(&stack));
        win.setContentSize(NSSize::new(420.0, stack.fittingSize().height));
        win.center();
        activate_ignoring_other_apps(mtm);
        win.makeKeyAndOrderFront(None);
    }

    /// Closes the onboarding window without firing `on_close`.
    pub fn close(&mut self) {
        if let Some((w, _)) = self.window.take() {
            w.setDelegate(None);
            w.close();
        }
    }
}

impl Drop for OnboardingWindow {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(feature = "testing")]
pub(crate) fn verify_reentrant_drop(mtm: MainThreadMarker) -> Result<(), &'static str> {
    use std::cell::Cell;

    use objc2::rc::autoreleasepool;

    use crate::appkit::testing::SelfDropProbe;

    {
        let (probe, trigger) = SelfDropProbe::new();
        let h = OnboardingHandler::alloc(mtm).set_ivars(HandlerIvars {
            on_button: Rc::new(|_| {}),
            on_close: Rc::new(move || trigger.drop_owner()),
        });
        // SAFETY: `NSObject`'s `-init` returns an initialized object.
        let handler: Retained<OnboardingHandler> = unsafe { msg_send![super(h), init] };
        let handler_ptr: *const OnboardingHandler = Retained::as_ptr(&handler);
        probe.arm(handler);

        // SAFETY: `object` is `None`, so no borrowed object lifetime constraint applies.
        let note = unsafe {
            NSNotification::notificationWithName_object(
                ns_string!("GaryWmTestWindowWillClose"),
                None,
            )
        };
        // SAFETY: `handler_ptr` is live in `probe` and implements `windowWillClose:`.
        autoreleasepool(|_| unsafe {
            let () = msg_send![handler_ptr, windowWillClose: &*note];
        });
        probe.verify(
            "OnboardingHandler deallocated while on_close was still running",
            "OnboardingHandler leaked after windowWillClose:",
        )?;
    }

    {
        let (probe, trigger) = SelfDropProbe::new();
        let seen_tag = Rc::new(Cell::new(None));
        let tag_cb = Rc::clone(&seen_tag);
        let h = OnboardingHandler::alloc(mtm).set_ivars(HandlerIvars {
            on_button: Rc::new(move |tag| {
                trigger.drop_owner();
                tag_cb.set(Some(tag));
            }),
            on_close: Rc::new(|| {}),
        });
        // SAFETY: `NSObject`'s `-init` returns an initialized object.
        let handler: Retained<OnboardingHandler> = unsafe { msg_send![super(h), init] };
        let handler_ptr: *const OnboardingHandler = Retained::as_ptr(&handler);
        probe.arm(handler);

        let control = NSControl::initWithFrame(NSControl::alloc(mtm), NSRect::ZERO);
        control.setTag(7);
        // SAFETY: `handler_ptr` is live in `probe` and implements `pressed:`.
        autoreleasepool(|_| unsafe {
            let () = msg_send![handler_ptr, pressed: &*control];
        });

        if seen_tag.get() != Some(7) {
            return Err("OnboardingHandler::pressed did not receive expected tag");
        }
        probe.verify(
            "OnboardingHandler deallocated while on_button was still running",
            "OnboardingHandler leaked after pressed:",
        )?;
    }

    Ok(())
}
