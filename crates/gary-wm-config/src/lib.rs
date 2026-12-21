#![forbid(unsafe_code)]

mod config;
pub mod gary;
pub mod gary_bus;
mod key_combo;
mod plan;
mod reader;
pub mod theme;
pub mod triggers;
mod types;
pub mod watcher;

pub use config::{
    Accordion, AccordionOrientation, Animations, BorderOrder, BorderStyle, Borders, Config, Drag,
    Focus, Hooks, InvariantViolation, LayoutKind, MAX_WORKSPACES, REMOVED_KEYS, Swipe, WindowRule,
    default_config_path, write_default_if_missing,
};
pub use gary::{GaryEnv, GaryInsets, GaryMode, GaryPalette, ScreenInsets};
pub use gary_bus::{
    BusLinkEffect, BusLinkEvent, BusParseError, GaryBusDisplay, GaryBusMessage, GaryBusReconnect,
    GaryBusState, INITIAL_BUS_BACKOFF, MAX_BUS_BACKOFF, bus_backoff_for_attempt, encode_hello,
    encode_subscribe_wm, parse_bus_message,
};
pub use key_combo::{Key, KeyCombo, Modifiers};
pub use plan::{
    DisplayOverride, Gaps, GapsPatch, Inner, Monitor, MonitorPattern, PlanDisplay, Sides,
    WorkspacePlan,
};
pub use types::{
    AnimationDuration, BorderWidth, Color, ConfigError, ConfigFix, ConfigWarning, DEFAULT_TOML,
    MAX_BORDER_WIDTH, NonEmpty, NonNegativeWidth, WIDTH_ERROR, WIDTH_LIMIT_ERROR, WindowWidth,
    WorkspaceNumber, config_lines,
};
