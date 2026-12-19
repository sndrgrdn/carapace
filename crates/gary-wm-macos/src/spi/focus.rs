use super::ax_private::os_version;
use super::connection::Connection;
use super::ffi::{CgError, ProcessSerialNumber, SLSGetConnectionIDForPSN, SUCCESS};
use super::symbols;
use crate::InvariantViolation;
use gary_wm_types::{Pid, WindowId};
use std::sync::OnceLock;

/// Total byte size of the hardened `SLPSPostEventRecordTo` buffer (always 256 bytes, zero-filled).
pub const FOCUS_EVENT_RECORD_LEN: usize = 0x100;

/// Value written at offset `0x04` (`recordLength`) inside the focus event record.
pub const FOCUS_EVENT_PAYLOAD_LEN: u32 = 0xF8;

/// Synthetic mouse-down event type written at offset `0x08` (`0x01`).
pub const FOCUS_EVENT_MOUSE_DOWN: u8 = 0x01;

/// Synthetic mouse-up event type written at offset `0x08` (`0x02`).
pub const FOCUS_EVENT_MOUSE_UP: u8 = 0x02;

/// Synthetic `AppKitDefined` (`0x0D`) event type used for same-app window focus handoff.
pub const FOCUS_EVENT_APPKIT_DEFINED: u8 = 0x0D;

/// `AppKitDefined` subtype (`0x01`) activating the target window during same-app handoff.
pub const FOCUS_SUBTYPE_ACTIVATE: u16 = 0x01;

/// `AppKitDefined` subtype (`0x02`) deactivating the previous key window during same-app handoff.
pub const FOCUS_SUBTYPE_DEACTIVATE: u16 = 0x02;

/// Far off-screen coordinate written to both coordinate pairs (`0x10..0x30`) so neither the
/// macOS 27 resize edge (`(-1, -1)`) nor NaN payloads (`0xFF` fill) can ever be triggered.
pub const FOCUS_EVENT_SAFE_COORD: f64 = 300_000.0;

/// Consecutive private-SPI failures required to trip [`FocusCircuitBreaker`] open.
pub const FOCUS_CIRCUIT_BREAKER_THRESHOLD: u8 = 3;

const CPS_USER_GENERATED: u32 = 0x200;

/// Builds a hardened 256-byte event record for `SLPSPostEventRecordTo`.
///
/// Layout:
/// - `0x00..0x100`: zero-initialized (never `0xF8` sized, never `0xFF` filled)
/// - `0x04..0x08`: `0xF8_u32` LE (`recordLength`)
/// - `0x08`: `event_type` (`0x01` mouse-down or `0x02` mouse-up)
/// - `0x10..0x20`: `(300_000.0_f64, 300_000.0_f64)` LE
/// - `0x20..0x30`: `(300_000.0_f64, 300_000.0_f64)` LE
/// - `0x3A`: `0x10_u8`
/// - `0x3C..0x40`: `window.get()` (`u32` LE)
#[must_use]
pub fn build_focus_event_record(window: WindowId, event_type: u8) -> [u8; FOCUS_EVENT_RECORD_LEN] {
    let mut record = [0u8; FOCUS_EVENT_RECORD_LEN];
    let coord = FOCUS_EVENT_SAFE_COORD.to_le_bytes();
    write_bytes(&mut record, 0x04, FOCUS_EVENT_PAYLOAD_LEN.to_le_bytes());
    write_bytes(&mut record, 0x08, [event_type]);
    write_bytes(&mut record, 0x10, coord);
    write_bytes(&mut record, 0x18, coord);
    write_bytes(&mut record, 0x20, coord);
    write_bytes(&mut record, 0x28, coord);
    write_bytes(&mut record, 0x3A, [0x10]);
    write_bytes(&mut record, 0x3C, window.get().to_le_bytes());
    record
}

/// Builds a hardened 256-byte `0x0D` (`AppKitDefined`) handoff event record for
/// `SLPSPostEventRecordTo` with `subtype` (`u16` LE) written at offset `0x8A..0x8C`.
#[must_use]
pub fn build_handoff_event_record(window: WindowId, subtype: u16) -> [u8; FOCUS_EVENT_RECORD_LEN] {
    let mut record = build_focus_event_record(window, FOCUS_EVENT_APPKIT_DEFINED);
    write_bytes(&mut record, 0x8A, subtype.to_le_bytes());
    record
}

/// Builds the 4-record same-app window handoff sequence:
/// `0x0D` deactivate, `0x0D` activate, `0x01` mouse-down, `0x02` mouse-up.
#[must_use]
pub fn same_app_focus_event_records(window: WindowId) -> [[u8; FOCUS_EVENT_RECORD_LEN]; 4] {
    [
        build_handoff_event_record(window, FOCUS_SUBTYPE_DEACTIVATE),
        build_handoff_event_record(window, FOCUS_SUBTYPE_ACTIVATE),
        build_focus_event_record(window, FOCUS_EVENT_MOUSE_DOWN),
        build_focus_event_record(window, FOCUS_EVENT_MOUSE_UP),
    ]
}

fn write_bytes<const N: usize>(
    buf: &mut [u8; FOCUS_EVENT_RECORD_LEN],
    offset: usize,
    bytes: [u8; N],
) {
    if let Some(dst) = buf.get_mut(offset..offset.saturating_add(N)) {
        dst.copy_from_slice(&bytes);
    }
}

/// Returns whether the hardened `SLPS` focus path is supported on macOS `(major, minor, patch)`.
///
/// Supported for macOS major versions `14..=27`.
#[must_use]
pub const fn is_slps_focus_supported((major, _minor, _patch): (i64, i64, i64)) -> bool {
    major >= 14 && major <= 27
}

/// Strategy selected by [`FocusCircuitBreaker`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FocusStrategy {
    /// Attempt the private `SLPS` focus sequence.
    PrivateSpi,
    /// Bypass the private `SLPS` path and fall back to public AppKit/AX focus.
    PublicFallback,
}

/// Input events for [`FocusCircuitBreaker`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FocusBreakerEvent {
    Succeeded,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum BreakerState {
    Closed { consecutive_failures: u8 },
    Open,
}

/// Explicit circuit-breaker state machine protecting the private `SLPS` focus path.
///
/// States:
/// - `Closed { consecutive_failures }`: private SPI allowed (`consecutive_failures < 3`).
/// - `Open`: threshold reached; stays open for the session and routes callers to `PublicFallback`.
///
/// Transitions:
/// - `(Closed { .. }, Succeeded)` -> `Closed { consecutive_failures: 0 }` (`PrivateSpi`)
/// - `(Closed { n }, Failed)` with `n + 1 < 3` -> `Closed { consecutive_failures: n + 1 }` (`PrivateSpi`)
/// - `(Closed { n }, Failed)` with `n + 1 >= 3` -> `Open` (`PublicFallback`)
/// - `(Open, _)` -> `Open` (`PublicFallback`)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FocusCircuitBreaker {
    state: BreakerState,
}

impl Default for FocusCircuitBreaker {
    fn default() -> Self {
        Self::new()
    }
}

impl FocusCircuitBreaker {
    /// Creates a closed circuit breaker with zero recorded failures.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            state: BreakerState::Closed {
                consecutive_failures: 0,
            },
        }
    }

    /// Returns the focus strategy allowed in the current state.
    #[must_use]
    pub const fn strategy(&self) -> FocusStrategy {
        match self.state {
            BreakerState::Closed { .. } => FocusStrategy::PrivateSpi,
            BreakerState::Open => FocusStrategy::PublicFallback,
        }
    }

    /// Returns whether the breaker has tripped open.
    #[must_use]
    pub const fn is_open(&self) -> bool {
        matches!(self.state, BreakerState::Open)
    }

    /// Returns the current consecutive failure streak (or [`FOCUS_CIRCUIT_BREAKER_THRESHOLD`]
    /// once open).
    #[must_use]
    pub const fn consecutive_failures(&self) -> u8 {
        match self.state {
            BreakerState::Closed {
                consecutive_failures,
            } => consecutive_failures,
            BreakerState::Open => FOCUS_CIRCUIT_BREAKER_THRESHOLD,
        }
    }

    /// Advances the circuit breaker by one outcome event and returns the resulting strategy.
    pub fn step(&mut self, event: FocusBreakerEvent) -> FocusStrategy {
        self.state = match (self.state, event) {
            (BreakerState::Closed { .. }, FocusBreakerEvent::Succeeded) => BreakerState::Closed {
                consecutive_failures: 0,
            },
            (
                BreakerState::Closed {
                    consecutive_failures,
                },
                FocusBreakerEvent::Failed,
            ) => {
                let next = consecutive_failures.saturating_add(1);
                if next >= FOCUS_CIRCUIT_BREAKER_THRESHOLD {
                    BreakerState::Open
                } else {
                    BreakerState::Closed {
                        consecutive_failures: next,
                    }
                }
            }
            (BreakerState::Open, FocusBreakerEvent::Succeeded | FocusBreakerEvent::Failed) => {
                BreakerState::Open
            }
        };
        debug_assert_eq!(self.check_invariants(), Ok(()));
        self.strategy()
    }

    /// Records a private SPI success.
    pub fn record_success(&mut self) -> FocusStrategy {
        self.step(FocusBreakerEvent::Succeeded)
    }

    /// Records a private SPI failure.
    pub fn record_failure(&mut self) -> FocusStrategy {
        self.step(FocusBreakerEvent::Failed)
    }

    /// Verifies that a closed breaker's failure counter is strictly below the trip threshold.
    pub const fn check_invariants(&self) -> Result<(), InvariantViolation> {
        match self.state {
            BreakerState::Closed {
                consecutive_failures,
            } if consecutive_failures >= FOCUS_CIRCUIT_BREAKER_THRESHOLD => Err(
                InvariantViolation("closed focus circuit breaker reached failure threshold"),
            ),
            BreakerState::Closed { .. } | BreakerState::Open => Ok(()),
        }
    }
}

/// Failure returned by [`focus_window_private`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusSpiError {
    /// Running macOS version is outside the validated `14..=27` range.
    UnsupportedOs,
    /// Circuit breaker is open; caller should use the public focus fallback.
    CircuitOpen,
    /// Required dynamic symbol could not be resolved.
    SymbolUnavailable(&'static str),
    /// `GetProcessForPID` failed (for example, target process exited).
    ProcessLookupFailed(i32),
    /// `_SLPSSetFrontProcessWithOptions` returned a non-zero error code.
    SetFrontFailed(CgError),
    /// `SLPSPostEventRecordTo` returned a non-zero error code.
    PostEventFailed(CgError),
}

err_impl! {
    FocusSpiError => |s, f| match s {
        Self::UnsupportedOs => f.write_str("focus SPI: unsupported macOS version"),
        Self::CircuitOpen => f.write_str("focus SPI: circuit breaker is open"),
        Self::SymbolUnavailable(sym) => write!(f, "focus SPI: symbol {sym} unavailable"),
        Self::ProcessLookupFailed(err) => write!(f, "focus SPI: GetProcessForPID failed ({err})"),
        Self::SetFrontFailed(err) => {
            write!(f, "focus SPI: _SLPSSetFrontProcessWithOptions failed ({err})")
        }
        Self::PostEventFailed(err) => write!(f, "focus SPI: SLPSPostEventRecordTo failed ({err})"),
    };
}

type GetProcessForPidFn = unsafe extern "C" fn(libc::pid_t, *mut ProcessSerialNumber) -> i32;
type SetFrontWithOptionsFn = unsafe extern "C" fn(*mut ProcessSerialNumber, u32, u32) -> CgError;
type PostEventRecordToFn = unsafe extern "C" fn(*mut ProcessSerialNumber, *mut u8) -> CgError;
// On arm64/arm64e, `SLPSGetKeyFocusProcess` writes a status byte through `x1` in addition to `psn`.
type GetKeyFocusProcessFn = unsafe extern "C" fn(*mut ProcessSerialNumber, *mut u8) -> i32;

macro_rules! resolve {
    ($($f:ident: $t:ty = $init:expr;)+) => {
        $(fn $f() -> Option<$t> {
            static CELL: OnceLock<Option<usize>> = OnceLock::new();
            let addr = (*CELL.get_or_init($init))?;
            // SAFETY: resolved SPI entry point matching the declared function signature.
            Some(unsafe { std::mem::transmute::<usize, $t>(addr) })
        })+
    };
}
resolve! {
    resolve_get_process_for_pid: GetProcessForPidFn = || symbols::export_default(c"GetProcessForPID");
    resolve_set_front_with_options: SetFrontWithOptionsFn = || symbols::export_skylight_or_default(c"_SLPSSetFrontProcessWithOptions");
    resolve_post_event_record_to: PostEventRecordToFn = || symbols::export_skylight_or_default(c"SLPSPostEventRecordTo");
    resolve_get_key_focus_process: GetKeyFocusProcessFn = || {
        symbols::export_skylight_or_default(c"_SLPSGetKeyFocusProcess")
            .or_else(|| symbols::export_skylight_or_default(c"SLPSGetKeyFocusProcess"))
    };
}

#[repr(C, align(8))]
struct AlignedRecord([u8; FOCUS_EVENT_RECORD_LEN]);

fn post_focus_records(
    pid: Pid,
    window: WindowId,
    breaker: &mut FocusCircuitBreaker,
    records: &[[u8; FOCUS_EVENT_RECORD_LEN]],
) -> Result<(), FocusSpiError> {
    if !is_slps_focus_supported(os_version()) {
        return Err(FocusSpiError::UnsupportedOs);
    }
    if breaker.strategy() == FocusStrategy::PublicFallback {
        return Err(FocusSpiError::CircuitOpen);
    }
    let Some(get_psn) = resolve_get_process_for_pid() else {
        breaker.record_failure();
        return Err(FocusSpiError::SymbolUnavailable("GetProcessForPID"));
    };
    let Some(set_front) = resolve_set_front_with_options() else {
        breaker.record_failure();
        return Err(FocusSpiError::SymbolUnavailable(
            "_SLPSSetFrontProcessWithOptions",
        ));
    };
    let Some(post_event) = resolve_post_event_record_to() else {
        breaker.record_failure();
        return Err(FocusSpiError::SymbolUnavailable("SLPSPostEventRecordTo"));
    };

    let mut psn = ProcessSerialNumber::default();
    // SAFETY: local writable `ProcessSerialNumber` out-pointer.
    let psn_err = unsafe { get_psn(pid.get(), &raw mut psn) };
    if psn_err != 0 {
        return Err(FocusSpiError::ProcessLookupFailed(psn_err));
    }

    // SAFETY: live PSN pointer, valid window ID, and `kCPSUserGenerated` (`0x200`).
    let front_err = unsafe { set_front(&raw mut psn, window.get(), CPS_USER_GENERATED) };
    if front_err != SUCCESS {
        breaker.record_failure();
        return Err(FocusSpiError::SetFrontFailed(front_err));
    }

    for &bytes in records {
        let mut record = AlignedRecord(bytes);
        // SAFETY: live PSN pointer and 8-byte-aligned 256-byte focus event record.
        let post_err = unsafe { post_event(&raw mut psn, record.0.as_mut_ptr()) };
        if post_err != SUCCESS {
            breaker.record_failure();
            return Err(FocusSpiError::PostEventFailed(post_err));
        }
    }

    breaker.record_success();
    Ok(())
}

/// Focuses `window` of `pid` using `_SLPSSetFrontProcessWithOptions` followed by paired
/// hardened `0x01` (mouse-down) and `0x02` (mouse-up) event records via `SLPSPostEventRecordTo`
/// at off-content `(300_000.0, 300_000.0)` coordinates.
///
/// Updates `breaker` on SPI symbol/call failures and bypasses private SPI once `breaker` is open.
pub fn focus_window_private(
    pid: Pid,
    window: WindowId,
    breaker: &mut FocusCircuitBreaker,
) -> Result<(), FocusSpiError> {
    let records = [
        build_focus_event_record(window, FOCUS_EVENT_MOUSE_DOWN),
        build_focus_event_record(window, FOCUS_EVENT_MOUSE_UP),
    ];
    post_focus_records(pid, window, breaker, &records)
}

/// Focuses another `window` within the already-frontmost application `pid` by sending the paired
/// `0x0D` (`AppKitDefined`) deactivate/activate handoff records followed by the `0x01`/`0x02`
/// key-window records via `SLPSPostEventRecordTo`.
///
/// Guarded by the same macOS 14–27 version gate and [`FocusCircuitBreaker`] as
/// [`focus_window_private`].
pub fn focus_same_app_window_private(
    pid: Pid,
    window: WindowId,
    breaker: &mut FocusCircuitBreaker,
) -> Result<(), FocusSpiError> {
    let records = same_app_focus_event_records(window);
    post_focus_records(pid, window, breaker, &records)
}

/// Returns the PID currently holding keyboard focus according to SkyLight's
/// `SLPSGetKeyFocusProcess` (including non-activating panels such as Spotlight or Raycast),
/// or `None` if the symbol is unavailable or no process holds key focus.
#[must_use]
pub fn key_focus_pid() -> Option<Pid> {
    let get_key_focus = resolve_get_key_focus_process()?;
    let mut psn = ProcessSerialNumber::default();
    let mut flags = [0u64; 2];
    // SAFETY: both `psn` and `flags` point to 8-byte-aligned writable stack buffers matching arm64e ABI.
    let status = unsafe { get_key_focus(&raw mut psn, flags.as_mut_ptr().cast::<u8>()) };
    if status != 0 || (psn.high == 0 && psn.low == 0) {
        return None;
    }
    let cid = Connection::main().id();
    let mut conn = 0;
    // SAFETY: local writable out-pointers and live main connection ID.
    let ok = unsafe { SLSGetConnectionIDForPSN(cid, &raw mut psn, &raw mut conn) } == SUCCESS;
    (ok && conn != 0)
        .then(|| Connection::connection_pid(conn))
        .flatten()
}
