#![allow(unsafe_code)]

use std::fmt;
use std::ptr::NonNull;
use std::sync::Mutex;

use block2::RcBlock;
use gary_wm_types::Rect;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2::{class, msg_send};
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGImage, CGPreflightScreenCaptureAccess, CGRequestScreenCaptureAccess};
use objc2_foundation::NSArray;

use crate::support::{self, lock};

/// Owned GPU-backed screenshot image returned by ScreenCaptureKit.
#[derive(Clone)]
pub struct CapturedImage(CFRetained<CGImage>);

// SAFETY: `CGImage` is immutable and thread-safe; `CFRetained` uses atomic reference counting.
unsafe impl Send for CapturedImage {}
// SAFETY: `CGImage` is immutable and thread-safe; `CFRetained` uses atomic reference counting.
unsafe impl Sync for CapturedImage {}

impl fmt::Debug for CapturedImage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CapturedImage")
            .field("width", &CGImage::width(Some(&self.0)))
            .field("height", &CGImage::height(Some(&self.0)))
            .finish()
    }
}

impl CapturedImage {
    #[must_use]
    pub(crate) fn as_cg_image(&self) -> &CGImage {
        &self.0
    }
}

/// Checks whether Screen Recording permission is currently granted without prompting the user.
#[must_use]
pub fn screen_capture_authorized() -> bool {
    CGPreflightScreenCaptureAccess()
}

/// Requests Screen Recording permission from macOS (adds the app to System Settings on first call).
pub fn request_screen_capture_access() -> bool {
    CGRequestScreenCaptureAccess()
}

type DoneBox = Mutex<Option<Box<dyn FnOnce(Option<CapturedImage>) + Send>>>;
type ScreenshotBlock = RcBlock<dyn Fn(*mut AnyObject, *mut AnyObject)>;

fn finish(slot: &DoneBox, img: Option<CapturedImage>) {
    if let Some(cb) = lock(slot).take() {
        drop(support::catch("capture", || cb(img)));
    }
}

fn valid_rect(rect: Rect) -> bool {
    !rect.is_null()
        && rect.origin.x.is_finite()
        && rect.origin.y.is_finite()
        && rect.size.width.is_finite()
        && rect.size.height.is_finite()
        && rect.size.width > 0.0
        && rect.size.height > 0.0
}

fn sanitize_scale(scale: f64) -> f64 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

fn make_screenshot_config(
    rect: Rect,
    scale: f64,
    source_rect: Option<CGRect>,
) -> Option<Retained<AnyObject>> {
    let cls = objc2::runtime::AnyClass::get(c"SCScreenshotConfiguration")?;
    // SAFETY: `SCScreenshotConfiguration` responds to `+new` on macOS 26+.
    let config: Option<Retained<AnyObject>> = unsafe { msg_send![cls, new] };
    let config = config?;
    #[expect(clippy::cast_possible_truncation, reason = "clamped to 1..=16384")]
    let px_w = (rect.width() * scale).round().clamp(1.0, 16_384.0) as isize;
    #[expect(clippy::cast_possible_truncation, reason = "clamped to 1..=16384")]
    let px_h = (rect.height() * scale).round().clamp(1.0, 16_384.0) as isize;
    // SAFETY: `SCScreenshotConfiguration` properties match `SCScreenshotManager.h` (macOS 26+).
    unsafe {
        let _: () = msg_send![&*config, setWidth: px_w];
        let _: () = msg_send![&*config, setHeight: px_h];
        let _: () = msg_send![&*config, setShowsCursor: false];
        // `SCScreenshotDisplayIntentLocal = 1`, `SCScreenshotDynamicRangeSDR = 0`.
        let _: () = msg_send![&*config, setDisplayIntent: 1_isize];
        let _: () = msg_send![&*config, setDynamicRange: 0_isize];
        if let Some(src) = source_rect {
            let _: () = msg_send![&*config, setSourceRect: src];
        }
    }
    Some(config)
}

fn extract_sdr_image(output: *mut AnyObject) -> Option<CapturedImage> {
    if output.is_null() {
        return None;
    }
    // SAFETY: `output` is a valid `SCScreenshotOutput *` delivered by ScreenCaptureKit.
    let raw: *const CGImage = unsafe { msg_send![output, sdrImage] };
    let nn = NonNull::new(raw.cast_mut())?;
    // SAFETY: `sdrImage` returns an unowned +0 `CGImageRef`; `retain` acquires an owned reference.
    Some(CapturedImage(unsafe { CFRetained::retain(nn) }))
}

fn make_screenshot_block(cb: Box<dyn FnOnce(Option<CapturedImage>) + Send>) -> ScreenshotBlock {
    let slot: DoneBox = Mutex::new(Some(cb));
    RcBlock::new(move |output: *mut AnyObject, _err: *mut AnyObject| {
        autoreleasepool(|_| finish(&slot, extract_sdr_image(output)));
    })
}

/// Asynchronously captures the screen contents inside `rect` (CoreGraphics global display points,
/// cursor excluded) via `SCScreenshotManager`.
pub fn capture_rect(
    rect: Rect,
    scale: f64,
    on_done: impl FnOnce(Option<CapturedImage>) + Send + 'static,
) {
    if !valid_rect(rect) || !screen_capture_authorized() {
        on_done(None);
        return;
    }
    let scale = sanitize_scale(scale);
    let Some(config) = make_screenshot_config(rect, scale, None) else {
        on_done(None);
        return;
    };
    let cg_rect = CGRect::new(
        CGPoint::new(rect.min_x(), rect.min_y()),
        CGSize::new(rect.width(), rect.height()),
    );
    let block = make_screenshot_block(Box::new(on_done));
    // SAFETY: `captureScreenshotWithRect:configuration:completionHandler:` is a macOS 26+ class method on `SCScreenshotManager`.
    unsafe {
        let _: () = msg_send![
            class!(SCScreenshotManager),
            captureScreenshotWithRect: cg_rect,
            configuration: &*config,
            completionHandler: &*block
        ];
    }
}

/// Asynchronously captures the clean desktop wallpaper for `display_id` cropped to `viewport`
/// (CoreGraphics global display points) by excluding all windows at `windowLayer >= 0` while
/// preserving desktop wallpaper layers (`windowLayer < 0`).
pub fn capture_wallpaper(
    display_id: u32,
    display_frame: Rect,
    viewport: Rect,
    scale: f64,
    on_done: impl FnOnce(Option<CapturedImage>) + Send + 'static,
) {
    if display_id == 0
        || !valid_rect(display_frame)
        || !valid_rect(viewport)
        || !screen_capture_authorized()
    {
        on_done(None);
        return;
    }
    let scale = sanitize_scale(scale);
    let local_rect = CGRect::new(
        CGPoint::new(
            (viewport.min_x() - display_frame.min_x()).max(0.0),
            (viewport.min_y() - display_frame.min_y()).max(0.0),
        ),
        CGSize::new(viewport.width(), viewport.height()),
    );
    let slot: DoneBox = Mutex::new(Some(Box::new(on_done)));
    let content_block = RcBlock::new(move |content: *mut AnyObject, _err: *mut AnyObject| {
        autoreleasepool(|_| {
            if content.is_null() {
                finish(&slot, None);
                return;
            }
            // SAFETY: `content` is a valid `SCShareableContent *` from ScreenCaptureKit.
            let displays: Option<Retained<NSArray<AnyObject>>> =
                unsafe { msg_send![content, displays] };
            let Some(display) = displays.and_then(|ds| {
                ds.iter().find(|d| {
                    // SAFETY: each element of `SCShareableContent.displays` is an `SCDisplay`.
                    let id: u32 = unsafe { msg_send![&**d, displayID] };
                    id == display_id
                })
            }) else {
                finish(&slot, None);
                return;
            };
            // SAFETY: `windows` returns `NSArray<SCWindow *> *`.
            let windows: Option<Retained<NSArray<AnyObject>>> =
                unsafe { msg_send![content, windows] };
            let Some(windows) = windows else {
                finish(&slot, None);
                return;
            };
            // Exclude all normal, floating, Dock, menu bar, and overlay windows (`windowLayer >= 0`)
            // while keeping desktop wallpaper layers (`windowLayer < 0`).
            let excluded_windows: Vec<Retained<AnyObject>> = windows
                .iter()
                .filter(|w| {
                    // SAFETY: each element of `SCShareableContent.windows` is an `SCWindow`.
                    let layer: isize = unsafe { msg_send![&**w, windowLayer] };
                    layer >= 0
                })
                .collect();
            let excluded = NSArray::from_retained_slice(&excluded_windows);
            // SAFETY: `SCContentFilter` `+alloc` + `-initWithDisplay:excludingWindows:` returns a +1 owned instance or nil.
            let filter: Option<Retained<AnyObject>> = unsafe {
                let alloc: *mut AnyObject = msg_send![class!(SCContentFilter), alloc];
                let raw: *mut AnyObject = msg_send![
                    alloc,
                    initWithDisplay: &*display,
                    excludingWindows: &*excluded
                ];
                Retained::from_raw(raw)
            };
            let Some(filter) = filter else {
                finish(&slot, None);
                return;
            };
            // SAFETY: `includeMenuBar` is a `BOOL` property on `SCContentFilter`.
            unsafe {
                let _: () = msg_send![&*filter, setIncludeMenuBar: false];
            }
            let Some(config) = make_screenshot_config(viewport, scale, Some(local_rect)) else {
                finish(&slot, None);
                return;
            };
            let Some(cb) = lock(&slot).take() else {
                return;
            };
            let shot_block = make_screenshot_block(cb);
            // SAFETY: `captureScreenshotWithFilter:configuration:completionHandler:` is a macOS 26+ class method on `SCScreenshotManager`.
            unsafe {
                let _: () = msg_send![
                    class!(SCScreenshotManager),
                    captureScreenshotWithFilter: &*filter,
                    configuration: &*config,
                    completionHandler: &*shot_block
                ];
            }
        });
    });
    // SAFETY: `getShareableContentExcludingDesktopWindows:onScreenWindowsOnly:completionHandler:` matches `SCShareableContent.h`.
    unsafe {
        let _: () = msg_send![
            class!(SCShareableContent),
            getShareableContentExcludingDesktopWindows: false,
            onScreenWindowsOnly: true,
            completionHandler: &*content_block
        ];
    }
}
