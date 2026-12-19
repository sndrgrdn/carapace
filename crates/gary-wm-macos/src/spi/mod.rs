pub mod ax_private;
pub mod borders;
mod connection;
pub mod covers;
pub mod events;
mod ffi;
pub mod focus;
pub mod symbols;

pub use {
    ax_private::{
        ENHANCED_UI_CONFIRMED_OFF_TTL, ENHANCED_UI_RESTORE_DELAY, EnhancedUiAction,
        EnhancedUiPidStatus, EnhancedUiState, all_apps_trust_key_names, is_27_3_or_later,
        is_desktop_focused, is_trusted_standard, needs_protection_override, os_version,
        window_number,
    },
    borders::{Border, BorderColor, BorderError, BorderOrder},
    connection::{
        Connection, DESKTOP_WINDOW_ROLE, Display, DisplayId, FLOATING_TAG, MAX_NOTIFY_WINDOWS,
        STICKY_WINDOW_TAG, Space, SpaceType, WindowInfo, WindowRow, cap_notify_windows,
        filter_space_window_ids, is_minimized, is_sticky_window, is_visible, pick_focused_window,
    },
    covers::{
        COVER_WINDOW_LEVEL, Cover, CoverColor, CoverError, CoverKey, CoverSet, CoverSpec,
        cover_window_tags,
    },
    events::{CallbackFailure, Event, EventKind, EventSink, EventSubscription, SubscribeError},
    focus::{
        FOCUS_CIRCUIT_BREAKER_THRESHOLD, FOCUS_EVENT_APPKIT_DEFINED, FOCUS_EVENT_MOUSE_DOWN,
        FOCUS_EVENT_MOUSE_UP, FOCUS_EVENT_PAYLOAD_LEN, FOCUS_EVENT_RECORD_LEN,
        FOCUS_EVENT_SAFE_COORD, FOCUS_SUBTYPE_ACTIVATE, FOCUS_SUBTYPE_DEACTIVATE,
        FocusBreakerEvent, FocusCircuitBreaker, FocusSpiError, FocusStrategy,
        build_focus_event_record, build_handoff_event_record, focus_same_app_window_private,
        focus_window_private, is_slps_focus_supported, key_focus_pid, same_app_focus_event_records,
    },
    symbols::{SpiProbeReport, SpiSymbolStatus, probe_spi_symbols},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unavailable {
    pub symbol: &'static str,
}

err_impl! {
    Unavailable => |s, f| write!(f, "{} is not available on this version of macOS", s.symbol);
}
