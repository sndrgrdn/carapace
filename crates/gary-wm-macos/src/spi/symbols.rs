use super::Unavailable;
use super::ffi::{CfRef, CgError};
use std::ffi::{CStr, c_int, c_void};
use std::sync::OnceLock;

const SKYLIGHT: &CStr = c"/System/Library/PrivateFrameworks/SkyLight.framework/Versions/A/SkyLight";

fn skylight_handle() -> *mut c_void {
    static HANDLE: OnceLock<usize> = OnceLock::new();
    let h = *HANDLE.get_or_init(|| {
        // SAFETY: NUL-terminated path; RTLD_NOLOAD returns the already-loaded SkyLight handle.
        unsafe { libc::dlopen(SKYLIGHT.as_ptr(), libc::RTLD_LAZY | libc::RTLD_NOLOAD) as usize }
    });
    h as *mut c_void
}

pub(crate) fn export(name: &CStr) -> Option<usize> {
    let h = skylight_handle();
    if h.is_null() {
        return None;
    }
    // SAFETY: live handle and NUL-terminated symbol name.
    let addr = unsafe { libc::dlsym(h, name.as_ptr()) };
    (!addr.is_null()).then_some(addr as usize)
}

pub(crate) fn export_default(name: &CStr) -> Option<usize> {
    // SAFETY: `RTLD_DEFAULT` searches loaded images; `name` is NUL-terminated.
    let addr = unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) };
    (!addr.is_null()).then_some(addr as usize)
}

pub(crate) fn export_skylight_or_default(name: &CStr) -> Option<usize> {
    export(name).or_else(|| export_default(name))
}

macro_rules! resolve {
    ($($f:ident: $t:ty = ($s:literal, $init:expr);)+) => {
        $(pub fn $f() -> Result<$t, Unavailable> {
            static CELL: OnceLock<Option<usize>> = OnceLock::new();
            // SAFETY: resolved SkyLight entry point matching the declared function signature.
            CELL.get_or_init($init).map(|a| unsafe { std::mem::transmute::<usize, $t>(a) }).ok_or(Unavailable { symbol: $s })
        })+
    };
}
resolve! {
    corner_radii: unsafe extern "C" fn(CfRef) -> CfRef = ("SLSWindowIteratorGetCornerRadii", || export(c"SLSWindowIteratorGetCornerRadii"));
    window_sub_level: unsafe extern "C" fn(c_int, u32) -> i32 = ("SLSGetWindowSubLevel", || export(c"SLSGetWindowSubLevel"));
    transaction_set_sub_level: unsafe extern "C" fn(CfRef, u32, c_int) -> CgError = ("SLSTransactionSetWindowSubLevel", || export(c"SLSTransactionSetWindowSubLevel"));
    managed_displays_copy_role_windows: unsafe extern "C" fn(c_int, CfRef, c_int) -> CfRef = ("SLSManagedDisplaysCopyRoleWindows", || export_skylight_or_default(c"SLSManagedDisplaysCopyRoleWindows"));
}

/// Resolution result for a single dynamically probed SPI symbol.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpiSymbolStatus {
    pub name: &'static str,
    pub available: bool,
}

/// Read-only `dlsym` probe report of the macOS SkyLight / HIServices SPI symbols Gary WM uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpiProbeReport {
    pub set_front_process_with_options: bool,
    pub post_event_record_to: bool,
    pub get_key_focus_process: bool,
    pub get_process_for_pid: bool,
    pub copy_managed_display_spaces: bool,
    pub managed_displays_copy_role_windows: bool,
}

impl SpiProbeReport {
    /// Returns all 6 probed SPI symbols in deterministic order.
    #[must_use]
    pub const fn symbols(self) -> [SpiSymbolStatus; 6] {
        [
            SpiSymbolStatus {
                name: "_SLPSSetFrontProcessWithOptions",
                available: self.set_front_process_with_options,
            },
            SpiSymbolStatus {
                name: "SLPSPostEventRecordTo",
                available: self.post_event_record_to,
            },
            SpiSymbolStatus {
                name: "SLPSGetKeyFocusProcess",
                available: self.get_key_focus_process,
            },
            SpiSymbolStatus {
                name: "GetProcessForPID",
                available: self.get_process_for_pid,
            },
            SpiSymbolStatus {
                name: "SLSCopyManagedDisplaySpaces",
                available: self.copy_managed_display_spaces,
            },
            SpiSymbolStatus {
                name: "SLSManagedDisplaysCopyRoleWindows",
                available: self.managed_displays_copy_role_windows,
            },
        ]
    }

    /// Returns `true` when every probed SPI symbol resolved.
    #[must_use]
    pub const fn all_available(self) -> bool {
        self.set_front_process_with_options
            && self.post_event_record_to
            && self.get_key_focus_process
            && self.get_process_for_pid
            && self.copy_managed_display_spaces
            && self.managed_displays_copy_role_windows
    }

    /// Returns the names of every SPI symbol that failed to resolve, in deterministic order.
    #[must_use]
    pub fn missing(self) -> Vec<&'static str> {
        self.symbols()
            .into_iter()
            .filter_map(|s| (!s.available).then_some(s.name))
            .collect()
    }
}

/// Probes read-only `dlsym` availability of the SkyLight and HIServices SPI symbols used by Gary WM.
#[must_use]
pub fn probe_spi_symbols() -> SpiProbeReport {
    SpiProbeReport {
        set_front_process_with_options: export_skylight_or_default(
            c"_SLPSSetFrontProcessWithOptions",
        )
        .is_some(),
        post_event_record_to: export_skylight_or_default(c"SLPSPostEventRecordTo").is_some(),
        get_key_focus_process: export_skylight_or_default(c"_SLPSGetKeyFocusProcess")
            .or_else(|| export_skylight_or_default(c"SLPSGetKeyFocusProcess"))
            .is_some(),
        get_process_for_pid: export_default(c"GetProcessForPID").is_some(),
        copy_managed_display_spaces: export_skylight_or_default(c"SLSCopyManagedDisplaySpaces")
            .is_some(),
        managed_displays_copy_role_windows: export_skylight_or_default(
            c"SLSManagedDisplaysCopyRoleWindows",
        )
        .is_some(),
    }
}
