use std::collections::BTreeMap;
use std::ffi::{CStr, c_void};
use std::sync::OnceLock;
use std::time::Duration;

use gary_wm_types::Pid;
use objc2_application_services::{
    AXIsProcessTrusted, AXIsProcessTrustedWithOptions, kAXTrustedCheckOptionPrompt,
};
use objc2_core_foundation::{CFBoolean, CFBundle, CFDictionary, CFString, CFType};
use objc2_foundation::NSProcessInfo;

use crate::InvariantViolation;
use crate::ax::{Attribute, AxElement, MessagingTimeout};

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn _AXUIElementGetWindow(element: *const c_void, window: *mut u32) -> i32;
}

/// Returns the CoreGraphics window number for an `AXUIElement`, if present.
#[must_use]
pub fn window_number(el: &AxElement) -> Option<u32> {
    let mut w = 0u32;
    // SAFETY: `el` outlives this call and `w` is a writable local.
    let err = unsafe { _AXUIElementGetWindow(el.raw_ref().as_ptr(), &raw mut w) };
    (err == 0).then_some(w)
}

/// Returns the running macOS `(major, minor, patch)` version from `NSProcessInfo`.
#[must_use]
pub fn os_version() -> (i64, i64, i64) {
    let v = NSProcessInfo::processInfo().operatingSystemVersion();
    let i = |x: isize| i64::try_from(x).unwrap_or(i64::MAX);
    (i(v.majorVersion), i(v.minorVersion), i(v.patchVersion))
}

/// Returns whether `(major, minor, patch)` is macOS 27.3.0 or later.
#[must_use]
pub const fn is_27_3_or_later((major, minor, patch): (i64, i64, i64)) -> bool {
    major > 27 || (major == 27 && (minor > 3 || (minor == 3 && patch >= 0)))
}

/// Returns whether this macOS version requires the System & App Protection Override grant.
#[must_use]
pub fn needs_protection_override() -> bool {
    is_27_3_or_later(os_version())
}

struct AllAppsTrustKeys {
    target_option: *const CFString,
    target_all_apps: *const CFString,
}
// SAFETY: pointers refer to immutable static CFString constants in ApplicationServices/HIServices,
// which stay linked for the lifetime of the process.
unsafe impl Send for AllAppsTrustKeys {}
// SAFETY: as above.
unsafe impl Sync for AllAppsTrustKeys {}

fn lookup_cf_string_symbol(c_name: &CStr, str_name: &'static str) -> Option<*const CFString> {
    // SAFETY: `c_name` is a static NUL-terminated symbol name; `RTLD_DEFAULT` searches loaded images.
    let mut ptr = unsafe { libc::dlsym(libc::RTLD_DEFAULT, c_name.as_ptr()) };
    if ptr.is_null() {
        let cf_name = CFString::from_static_str(str_name);
        for bundle_id in ["com.apple.HIServices", "com.apple.ApplicationServices"] {
            if let Some(bundle) =
                CFBundle::bundle_with_identifier(Some(&CFString::from_static_str(bundle_id)))
            {
                ptr = bundle.data_pointer_for_name(Some(&cf_name));
                if !ptr.is_null() {
                    break;
                }
            }
        }
    }
    if ptr.is_null() {
        return None;
    }
    // SAFETY: `dlsym` / `CFBundleGetDataPointerForName` returned the address of an exported
    // `const CFStringRef` global in `ApplicationServices`/`HIServices`, which remain linked for
    // the entire process lifetime so the pointed-to `CFString` is valid for `'static`.
    // `read_unaligned` avoids any alignment assumptions on the returned raw symbol pointer.
    let cf_ref = unsafe { ptr.cast::<*const CFString>().read_unaligned() };
    (!cf_ref.is_null()).then_some(cf_ref)
}

fn resolve_all_apps_trust_keys() -> Option<&'static AllAppsTrustKeys> {
    static KEYS: OnceLock<Option<AllAppsTrustKeys>> = OnceLock::new();
    KEYS.get_or_init(|| {
        Some(AllAppsTrustKeys {
            target_option: lookup_cf_string_symbol(
                c"kAXTrustedCheckOptionTargetBundleIdentifier",
                "kAXTrustedCheckOptionTargetBundleIdentifier",
            )?,
            target_all_apps: lookup_cf_string_symbol(
                c"kAXTrustedCheckTargetAllApplications",
                "kAXTrustedCheckTargetAllApplications",
            )?,
        })
    })
    .as_ref()
}

/// Returns the resolved all-apps Accessibility trust key strings, if exported on this macOS.
#[must_use]
pub fn all_apps_trust_key_names() -> Option<(String, String)> {
    let keys = resolve_all_apps_trust_keys()?;
    // SAFETY: `ApplicationServices`/`HIServices` are linked for the process lifetime, so both
    // resolved `CFString` globals remain live and immutable for `'static`.
    unsafe {
        Some((
            (&*keys.target_option).to_string(),
            (&*keys.target_all_apps).to_string(),
        ))
    }
}

/// Checks standard Accessibility trust via `AXIsProcessTrusted()` without the macOS 27.3+
/// all-applications protection-override option.
#[must_use]
pub fn is_trusted_standard() -> bool {
    // SAFETY: read-only query taking no arguments.
    unsafe { AXIsProcessTrusted() }
}

/// Checks Accessibility trust, requesting all-applications trust on macOS 27.3+ (or whenever the
/// ApplicationServices/HIServices symbols resolve) and falling back to `AXIsProcessTrusted()`.
#[must_use]
pub(crate) fn is_process_trusted() -> bool {
    if let Some(keys) = resolve_all_apps_trust_keys() {
        // SAFETY: `kAXTrustedCheckOptionPrompt` and the resolved ApplicationServices/HIServices
        // globals remain valid for the process lifetime; `dict` holds `CFString -> CFType` entries.
        unsafe {
            let prompt_key: &CFString = kAXTrustedCheckOptionPrompt;
            let target_key: &CFString = &*keys.target_option;
            let target_val: &CFString = &*keys.target_all_apps;
            let prompt_val: &CFType = CFBoolean::new(false);
            let dict = CFDictionary::<CFString, CFType>::from_slices(
                &[prompt_key, target_key],
                &[prompt_val, target_val],
            );
            return AXIsProcessTrustedWithOptions(Some(dict.as_opaque()));
        }
    }
    is_trusted_standard()
}

/// Returns whether `pid`'s currently focused Accessibility element or window has
/// `AXSubrole == "AXDesktop"` (for example, when the Finder desktop is clicked).
#[must_use]
pub fn is_desktop_focused(pid: Pid) -> bool {
    let app = AxElement::application(pid);
    let _ok = app.set_messaging_timeout(MessagingTimeout::QUICK);
    for attr in [Attribute::FocusedUiElement, Attribute::FocusedWindow] {
        let Some(el) = app.element(attr).ok().flatten() else {
            continue;
        };
        let _ok = el.set_messaging_timeout(MessagingTimeout::QUICK);
        if el.string(Attribute::Subrole).ok().flatten().as_deref() == Some("AXDesktop") {
            return true;
        }
    }
    false
}

/// Cooldown after the last frame-write burst before restoring `AXEnhancedUserInterface`.
pub const ENHANCED_UI_RESTORE_DELAY: Duration = Duration::from_millis(250);

const ENHANCED_UI_RESTORE_DELAY_NANOS: u64 = 250_000_000;

/// TTL during which a confirmed-off `AXEnhancedUserInterface` reading skips redundant AX reads.
pub const ENHANCED_UI_CONFIRMED_OFF_TTL: Duration = Duration::from_millis(500);

const ENHANCED_UI_CONFIRMED_OFF_TTL_NANOS: u64 = 500_000_000;

/// Per-PID status tracked by [`EnhancedUiState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnhancedUiPidStatus {
    /// Not suppressed and not known to be unsupported.
    Idle,
    /// Confirmed `AXEnhancedUserInterface == false`; skips redundant AX reads while `now < until`.
    ConfirmedOff { until: u64 },
    /// Temporarily suppressed for a burst; restore when monotonic clock reaches `restore_at` nanos.
    Suppressed { restore_at: u64 },
    /// Application returned `AttributeUnsupported` / `NotImplemented`; cached until `forget_pid`.
    Unsupported,
}

/// Action returned by [`EnhancedUiState::begin_burst`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnhancedUiAction {
    /// Do not touch `AXEnhancedUserInterface` (assistive tech active, PID cached `Unsupported`, or
    /// unexpired `ConfirmedOff`).
    Skip,
    /// Query `AXEnhancedUserInterface` and disable it if enabled, then report the outcome via
    /// `note_disabled`, `note_already_off`, or `note_unsupported`.
    CheckAndDisable,
    /// PID is already suppressed; hold deadline extended without another AX round-trip.
    ExtendHold,
}

/// Pure, deterministic state machine hoisting `AXEnhancedUserInterface` suppression across
/// frame-write bursts with a 250 ms cooldown before restoring and a 500 ms confirmed-off TTL.
///
/// Per-PID transitions:
/// - `begin_burst(pid, now, assistive_on = true)` -> unchanged, returns `Skip`
/// - `begin_burst(pid, now, assistive_on = false)`:
///   - `Unsupported` -> `Unsupported` (`Skip`)
///   - `ConfirmedOff { until }` with `now < until` -> unchanged (`Skip`)
///   - `ConfirmedOff { until }` with `now >= until` -> `Idle` (`CheckAndDisable`)
///   - `Suppressed { restore_at }` -> `Suppressed { restore_at: restore_at.max(now + 250ms) }` (`ExtendHold`)
///   - `Idle` -> `Idle` (`CheckAndDisable`)
/// - `note_disabled(pid, now)` -> `Suppressed { restore_at: now + 250ms }`
/// - `note_already_off(pid, now)` -> `ConfirmedOff { until: now + 500ms }`
/// - `note_unsupported(pid)` -> `Unsupported`
/// - `due_restores(now)` -> every `Suppressed { restore_at }` with `now >= restore_at` transitions
///   to `Idle` and is returned in ascending `Pid` order
/// - `forget_pid(pid)` -> removes all cached state (`Idle`)
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EnhancedUiState {
    entries: BTreeMap<Pid, EnhancedUiPidStatus>,
}

impl EnhancedUiState {
    /// Creates an empty state machine with all PIDs initially [`EnhancedUiPidStatus::Idle`].
    #[must_use]
    pub const fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
        }
    }

    /// Returns the current status for `pid`.
    #[must_use]
    pub fn status(&self, pid: Pid) -> EnhancedUiPidStatus {
        self.entries
            .get(&pid)
            .copied()
            .unwrap_or(EnhancedUiPidStatus::Idle)
    }

    /// Decides how a frame-write burst for `pid` at `now_nanos` should handle
    /// `AXEnhancedUserInterface`.
    #[must_use]
    pub fn begin_burst(
        &mut self,
        pid: Pid,
        now_nanos: u64,
        assistive_on: bool,
    ) -> EnhancedUiAction {
        if assistive_on {
            return EnhancedUiAction::Skip;
        }
        let action = match self.status(pid) {
            EnhancedUiPidStatus::Unsupported => EnhancedUiAction::Skip,
            EnhancedUiPidStatus::ConfirmedOff { until } if now_nanos < until => {
                EnhancedUiAction::Skip
            }
            EnhancedUiPidStatus::ConfirmedOff { .. } => {
                self.entries.remove(&pid);
                EnhancedUiAction::CheckAndDisable
            }
            EnhancedUiPidStatus::Suppressed { restore_at } => {
                let extended =
                    restore_at.max(now_nanos.saturating_add(ENHANCED_UI_RESTORE_DELAY_NANOS));
                self.entries.insert(
                    pid,
                    EnhancedUiPidStatus::Suppressed {
                        restore_at: extended,
                    },
                );
                EnhancedUiAction::ExtendHold
            }
            EnhancedUiPidStatus::Idle => EnhancedUiAction::CheckAndDisable,
        };
        debug_assert_eq!(self.check_invariants(), Ok(()));
        action
    }

    /// Records that the caller disabled `AXEnhancedUserInterface` for `pid` at `now_nanos`.
    pub fn note_disabled(&mut self, pid: Pid, now_nanos: u64) {
        let restore_at = now_nanos.saturating_add(ENHANCED_UI_RESTORE_DELAY_NANOS);
        self.entries
            .insert(pid, EnhancedUiPidStatus::Suppressed { restore_at });
        debug_assert_eq!(self.check_invariants(), Ok(()));
    }

    /// Records that `AXEnhancedUserInterface` was already `false` for `pid` at `now_nanos`,
    /// caching that reading for [`ENHANCED_UI_CONFIRMED_OFF_TTL`] (500 ms).
    pub fn note_already_off(&mut self, pid: Pid, now_nanos: u64) {
        let until = now_nanos.saturating_add(ENHANCED_UI_CONFIRMED_OFF_TTL_NANOS);
        self.entries
            .insert(pid, EnhancedUiPidStatus::ConfirmedOff { until });
        debug_assert_eq!(self.check_invariants(), Ok(()));
    }

    /// Permanently caches that `pid` does not support `AXEnhancedUserInterface` until `forget_pid`.
    pub fn note_unsupported(&mut self, pid: Pid) {
        self.entries.insert(pid, EnhancedUiPidStatus::Unsupported);
        debug_assert_eq!(self.check_invariants(), Ok(()));
    }

    /// Transitions all `Suppressed` PIDs whose `restore_at <= now_nanos` back to `Idle` and
    /// returns them in deterministic ascending `Pid` order.
    #[must_use]
    pub fn due_restores(&mut self, now_nanos: u64) -> Vec<Pid> {
        let due: Vec<Pid> = self
            .entries
            .iter()
            .filter_map(|(&pid, &status)| match status {
                EnhancedUiPidStatus::Suppressed { restore_at } if now_nanos >= restore_at => {
                    Some(pid)
                }
                EnhancedUiPidStatus::Suppressed { .. }
                | EnhancedUiPidStatus::Idle
                | EnhancedUiPidStatus::ConfirmedOff { .. }
                | EnhancedUiPidStatus::Unsupported => None,
            })
            .collect();
        for &pid in &due {
            self.entries.remove(&pid);
        }
        debug_assert_eq!(self.check_invariants(), Ok(()));
        due
    }

    /// Returns the earliest pending `restore_at` timestamp (nanos) across all suppressed PIDs.
    #[must_use]
    pub fn next_restore_nanos(&self) -> Option<u64> {
        self.entries
            .values()
            .filter_map(|&status| match status {
                EnhancedUiPidStatus::Suppressed { restore_at } => Some(restore_at),
                EnhancedUiPidStatus::Idle
                | EnhancedUiPidStatus::ConfirmedOff { .. }
                | EnhancedUiPidStatus::Unsupported => None,
            })
            .min()
    }

    /// Clears all state cached for `pid` (for example, when the application terminates).
    pub fn forget_pid(&mut self, pid: Pid) {
        self.entries.remove(&pid);
        debug_assert_eq!(self.check_invariants(), Ok(()));
    }

    /// Verifies that no redundant `Idle` sentinel is stored in the internal map.
    pub fn check_invariants(&self) -> Result<(), InvariantViolation> {
        if self
            .entries
            .values()
            .any(|&status| status == EnhancedUiPidStatus::Idle)
        {
            return Err(InvariantViolation(
                "enhanced UI map must not store explicit Idle entries",
            ));
        }
        Ok(())
    }
}
