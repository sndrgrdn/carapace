use crate::event::{CommandId, MenuItemId};
use crate::hotkeys::KeymapCommand;
use crate::model::DisplayUuid;
use crate::parking::ParkingCorner;
use crate::ports::Request;
use crate::timer::TimerCommand;
use gary_wm_frames::{FrameWrites, LatestPasses};
use gary_wm_types::{Rect, WindowId};
use std::collections::BTreeSet;

/// Desired placement for a corner sliver cover window on a display.
#[derive(Debug, Clone, PartialEq)]
pub struct CoverPlacement {
    pub display: DisplayUuid,
    pub corner: ParkingCorner,
    pub frame: Rect,
    pub scale: f64,
    pub dark: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Debug,
    Info,
    Warning,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Stamp {
    #[default]
    Plain,
    TimeOfDay,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogLine {
    pub level: Level,
    pub message: String,
    pub stamp: Stamp,
}
impl LogLine {
    pub const fn plain(level: Level, message: String) -> Self {
        Self { level, message, stamp: Stamp::Plain }
    }
    pub const fn stamped(level: Level, message: String) -> Self {
        Self { level, message, stamp: Stamp::TimeOfDay }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Pass,
    Swallow,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StatusView {
    Hidden,
    Shown { title: String, appears_disabled: bool },
}
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum PlaceholderView {
    #[default]
    Hidden,
    Shown {
        home: Rect,
        target: Option<Rect>,
        below: WindowId,
        radius: f64,
    },
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkCommand {
    Start,
    Stop,
    Drop,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    Ok(String),
    Error(String),
    Closed,
    Stream(Stream),
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stream {
    pub events: gary_wm_commands::Subscribed,
    pub initial: Vec<crate::notice::Notice>,
}
impl Reply {
    pub const fn is_ok(&self) -> bool {
        match self {
            Self::Ok(_) | Self::Stream(_) => true,
            Self::Error(_) | Self::Closed => false,
        }
    }
    pub fn text(&self) -> &str {
        match self {
            Self::Ok(text) | Self::Error(text) => text,
            Self::Closed | Self::Stream(_) => "",
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnboardingView {
    Closed,
    Accessibility,
}
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MenuModel {
    pub entries: Vec<MenuEntry>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuEntry {
    Separator,
    Label(String),
    Item(MenuItem),
    Submenu { title: String, entries: Vec<MenuEntry> },
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuItem {
    pub id: MenuItemId,
    pub title: String,
    pub enabled: bool,
    pub checked: bool,
    pub tool_tip: Option<String>,
    pub key: Option<gary_wm_config::KeyCombo>,
}
#[derive(Debug, Clone, PartialEq)]
pub enum SwipeOverlayCommand {
    Show {
        display: crate::model::DisplayUuid,
        viewport: Rect,
        scale: f64,
        origin: gary_wm_config::WorkspaceNumber,
        prev: Option<gary_wm_config::WorkspaceNumber>,
        next: Option<gary_wm_config::WorkspaceNumber>,
        offset: f64,
    },
    Update {
        offset: f64,
    },
    Hide,
}
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    Request(Request),
    Timer(TimerCommand),
    Log(LogLine),
    StartHotkeyTap,
    Hotkeys(KeymapCommand),
    SwipeTap(bool),
    SwipeOverlay(SwipeOverlayCommand),
    CaptureWorkspace {
        id: crate::swipe_transition::CaptureId,
        display: crate::model::DisplayUuid,
        viewport: Rect,
        scale: f64,
        workspace: gary_wm_config::WorkspaceNumber,
    },
    CaptureWallpaper {
        display: crate::model::DisplayUuid,
        display_id: u32,
        display_frame: Rect,
        viewport: Rect,
        scale: f64,
    },
    RequestScreenCaptureAccess,
    WatchWindows(BTreeSet<WindowId>),
    Status(StatusView),
    Menu(MenuModel),
    Placeholders(PlaceholderView),
    Covers(Vec<CoverPlacement>),
    DisplayLink(LinkCommand),
    Reply {
        id: CommandId,
        reply: Reply,
    },
    FrameGate(FrameWrites),
    FramePasses(LatestPasses),
    Onboarding(OnboardingView),
    Open(String),
    LoginItem(bool),
    Beep,
    Exit,
    Notice(crate::notice::Notice),
}
pub(crate) fn arm_timer(
    tokens: &mut crate::timer::Tokens,
    fx: &mut Vec<Effect>,
    kind: crate::timer::TimerKind,
    after: std::time::Duration,
) -> crate::timer::Token {
    let token = tokens.issue();
    fx.push(Effect::Timer(TimerCommand::Arm { id: crate::timer::TimerId { kind, token }, after }));
    token
}
pub(crate) fn cancel_timer(fx: &mut Vec<Effect>, kind: crate::timer::TimerKind, token: crate::timer::Token) {
    fx.push(Effect::Timer(TimerCommand::Cancel(crate::timer::TimerId { kind, token })));
}
