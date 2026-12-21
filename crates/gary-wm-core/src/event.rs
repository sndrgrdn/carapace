use crate::ports::{AxError, AxReply, BorderHandle, FileError, FileReply, RequestId, SpawnError};
use crate::theme::AppearanceSample;
use crate::time::{Instant, WallTime};
use crate::timer::{TimerId, Token};
use gary_wm_config::{Config, ConfigError};
use gary_wm_frames::FrameResult;
use gary_wm_types::{Pid, Point, Size, SpaceId, WindowId};
use std::time::Duration;

#[derive(Debug, Clone, PartialEq)]
pub struct Input {
    pub now: Instant,
    pub wall: WallTime,
    pub event: Event,
}
#[derive(Debug, Clone, PartialEq)]
pub struct LaunchInfo {
    pub config_path: String,
    pub socket_path: String,
    pub config: ConfigLoad,
    pub support_directory: String,
    pub journal_path: String,
    pub window_server_events: bool,
    pub appearance: AppearanceSample,
}
pub type ConfigLoad = Result<Config, ConfigError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminateCause {
    Quit,
    Signal(i32),
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandOrigin {
    Socket,
    Binding,
    Menu,
    Hook,
    Rule,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CommandId(pub Token);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MenuItemId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnboardingAction {
    OpenAccessibilitySettings,
    WindowClosed,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SkyKind {
    WindowUpdate,
    WindowClose,
    WindowMove,
    WindowResize,
    WindowReorder,
    WindowLevel,
    WindowUnhide,
    WindowHide,
    WindowTitle,
    WindowCreate,
    WindowDestroy,
    SpaceCreated,
    SpaceDestroyed,
    SpaceChange,
    FrontApp,
}
impl SkyKind {
    pub const fn watched(self) -> bool {
        !matches!(
            self,
            Self::WindowCreate
                | Self::WindowDestroy
                | Self::SpaceCreated
                | Self::SpaceDestroyed
                | Self::SpaceChange
                | Self::FrontApp
        )
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SkyEvent {
    pub kind: SkyKind,
    pub window: Option<WindowId>,
    pub pid: Option<Pid>,
    pub space: Option<SpaceId>,
}
#[derive(Debug, Clone, PartialEq)]
pub enum Completion {
    Ax { id: RequestId, result: Result<AxReply, AxError> },
    Focused { id: RequestId, result: Result<(), AxError> },
    FramePass { id: RequestId, results: Vec<FrameResult>, minimums: Vec<(WindowId, Option<Size>)> },
    FrameProgress { id: RequestId, results: Vec<FrameResult> },
    ConfigLoaded { id: RequestId, result: Box<ConfigLoad> },
    BorderCreated { id: RequestId, border: Option<CreatedBorder> },
    Spawned { id: RequestId, result: Result<Pid, SpawnError> },
    File { id: RequestId, result: Result<FileReply, FileError> },
    OtherTilers { id: RequestId, names: Vec<String> },
}
impl Completion {
    pub const fn id(&self) -> RequestId {
        match self {
            Self::Ax { id, .. }
            | Self::Focused { id, .. }
            | Self::FramePass { id, .. }
            | Self::FrameProgress { id, .. }
            | Self::ConfigLoaded { id, .. }
            | Self::BorderCreated { id, .. }
            | Self::Spawned { id, .. }
            | Self::File { id, .. }
            | Self::OtherTilers { id, .. } => *id,
        }
    }
    pub const fn is_partial(&self) -> bool {
        matches!(self, Self::FrameProgress { .. })
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CreatedBorder {
    pub handle: BorderHandle,
    pub window: WindowId,
}
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Launched(Box<LaunchInfo>),
    TerminateRequested(TerminateCause),
    WindowServer(SkyEvent),
    AppActivated(Pid),
    AppHidden(Pid),
    AppUnhidden(Pid),
    AppLaunched(Pid),
    AppTerminated(Pid),
    ActiveSpaceChanged,
    ScreenParametersChanged,
    Power(crate::power::PowerEvent),
    HotkeyMatched { commands: Vec<String> },
    CloseHint(crate::close_watch::CloseHintKind),
    AppSwitcherCommitted,
    LeftMouseUp { at: Point },
    TapStarted { running: bool },
    SwipeFrame { device: crate::swipe::SwipeDeviceId, touches: Vec<crate::swipe::SwipeTouch> },
    SwipeTapDisabled,
    WorkspaceCaptured { id: crate::swipe_transition::CaptureId, ok: bool },
    DisplayFrame { timestamp: Instant, duration: Duration },
    Command { id: CommandId, origin: CommandOrigin, line: String },
    MenuOpened,
    MenuChosen(MenuItemId),
    Onboarding(OnboardingAction),
    ConfigChanged(Box<ConfigLoad>),
    GaryTheme { palette: gary_wm_config::GaryPalette, preview: bool },
    GaryInsets(gary_wm_config::GaryInsets),
    GaryBusDisconnected,
    Appearance(AppearanceSample),
    SocketFailed(String),
    NotificationsDropped { dropped: u64 },
    Timer(TimerId),
    Completed(Completion),
}
