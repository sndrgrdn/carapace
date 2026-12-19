use crate::frames::RaisePlan;
use crate::model::{AppInfo, DisplayInfo, DockSettings, InputCounters, ListedWindow, WindowInfo};
use crate::time::{Instant, WallTime};
use crate::timer::Token;
use gary_wm_config::{BorderOrder, Color};
use gary_wm_frames::{FrameJob, Permit};
use gary_wm_types::{Pid, Point, Rect, Size, SpaceId, WindowId};
use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;
use std::time::Duration;
macro_rules! err_impl {
    ($t:ty, |$s:ident, $f:ident| $body:expr) => {
        impl fmt::Display for $t {
            fn fmt(&self, $f: &mut fmt::Formatter<'_>) -> fmt::Result {
                let $s = self;
                $body
            }
        }
        impl Error for $t {}
    };
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObserveError {
    Unavailable,
    Gone,
}
err_impl!(ObserveError, |s, f| f.write_str(match s {
    Self::Unavailable => "WindowServer is unavailable",
    Self::Gone => "the object no longer exists",
}));

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AxError {
    Timeout,
    AppGone,
    NoElement,
    InvalidElement,
    NotSettable,
    NotTrusted,
    Superseded,
    Failed(i32),
}
err_impl!(AxError, |s, f| match s {
    Self::Timeout => f.write_str("the app did not answer in time"),
    Self::AppGone => f.write_str("the app quit"),
    Self::NoElement => f.write_str("no accessibility element for the window"),
    Self::InvalidElement => f.write_str("the accessibility element is invalid"),
    Self::NotSettable => f.write_str("the attribute is not settable"),
    Self::NotTrusted => f.write_str("accessibility is not trusted"),
    Self::Superseded => f.write_str("superseded by a newer request"),
    Self::Failed(c) => write!(f, "accessibility error {c}"),
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileError {
    NotFound,
    Io(String),
}
err_impl!(FileError, |s, f| match s {
    Self::NotFound => f.write_str("no such file"),
    Self::Io(m) => write!(f, "I/O error: {m}"),
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpawnError {
    Failed(String),
}
err_impl!(SpawnError, |s, f| match s {
    Self::Failed(m) => write!(f, "could not start the process: {m}"),
});

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AxAnswer<T> {
    Known(T),
    Unknown,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListScope {
    OnScreen,
    All,
}
pub trait Clock {
    fn now(&self) -> Instant;
    fn wall(&self) -> WallTime;
}
pub trait WindowServer {
    fn window_ids(&self) -> Result<Vec<WindowId>, ObserveError>;
    fn window(&self, id: WindowId) -> Result<Option<WindowInfo>, ObserveError>;
    fn windows_batch(&self, ids: &[WindowId]) -> Result<BTreeMap<WindowId, WindowInfo>, ObserveError> {
        let mut out = BTreeMap::new();
        for &id in ids {
            if let Some(info) = self.window(id)? {
                out.insert(id, info);
            }
        }
        Ok(out)
    }
    fn window_frame(&self, id: WindowId) -> Result<Option<Rect>, ObserveError> {
        Ok(self.window(id)?.map(|info| info.frame))
    }
    fn window_alpha(&self, _id: WindowId) -> Option<f64> {
        None
    }
    fn window_list(&self, scope: ListScope) -> Result<Vec<ListedWindow>, ObserveError>;
    fn space_window_ids(&self, space: SpaceId, include_minimized: bool) -> Result<Vec<WindowId>, ObserveError>;
    fn focused_window(&self) -> Option<WindowId>;
    fn desktop_role_windows(&self, _display_uuid: &str) -> Vec<WindowId> {
        Vec::new()
    }
    fn is_window_sticky(&self, _w: WindowId) -> bool {
        false
    }
}
pub trait Displays {
    fn displays(&self) -> Result<Vec<DisplayInfo>, ObserveError>;
    fn point_hits_dock(&self, at: Point) -> bool;
    fn screen_sizes(&self) -> Vec<Size>;
    fn screen_refresh_interval(&self) -> Option<Duration>;
    fn displays_asleep(&self) -> bool;
}
pub trait Pointer {
    fn cursor(&self) -> Point;
    fn left_button_down(&self) -> bool;
    fn input_counters(&self) -> InputCounters;
}
pub trait Apps {
    fn frontmost(&self) -> Option<Pid>;
    fn key_focus_pid(&self) -> Option<Pid>;
    fn app(&self, pid: Pid) -> Option<AppInfo>;
    fn dock_pid(&self) -> Option<Pid>;
    fn running_apps(&self, bundle_id: &str) -> Vec<Pid>;
    fn own_pid(&self) -> Pid;
    fn is_process_alive(&self, pid: Pid) -> bool {
        self.app(pid).is_some_and(|a| !a.terminated)
    }
}
pub trait Settings {
    fn dock(&self) -> DockSettings;
    fn reduce_motion(&self) -> bool;
    fn boot_session_uuid(&self) -> Option<String>;
    fn is_screen_locked(&self) -> bool {
        false
    }
    fn screen_capture_authorized(&self) -> bool {
        false
    }
}
pub trait AxQuery {
    fn trusted(&self) -> bool;
    fn keyboard_window(&self, pid: Pid) -> AxAnswer<Option<WindowId>>;
    fn main_window(&self, pid: Pid) -> AxAnswer<Option<WindowId>>;
    fn is_desktop_focused(&self, pid: Pid) -> bool;
    fn ax_canary(&self) -> bool;
    fn is_minimize_disabled(&self, _pid: Pid, _w: WindowId) -> bool {
        false
    }
    fn is_rescuable_modal(&self, _pid: Pid, _w: WindowId) -> bool {
        true
    }
}
pub trait Observe: Clock + WindowServer + Displays + Pointer + Apps + Settings + AxQuery {}
impl<T: Clock + WindowServer + Displays + Pointer + Apps + Settings + AxQuery> Observe for T {}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RequestId(pub Token);

#[derive(Debug, Clone, PartialEq)]
pub enum Request {
    Ax(AxRequest),
    Focus(FocusRequest),
    Frames(FrameRequest),
    Border(BorderRequest),
    Spawn(SpawnRequest),
    File(FileRequest),
    Scan(ScanRequest),
    LoadConfig(RequestId),
}
impl Request {
    pub const fn answer_id(&self) -> Option<RequestId> {
        match self {
            Self::Ax(AxRequest { id, .. })
            | Self::Focus(FocusRequest::Window { id, .. })
            | Self::Frames(FrameRequest::Apply(FramePass { id, .. }))
            | Self::Border(BorderRequest::Create { id, .. })
            | Self::Spawn(SpawnRequest { id, .. })
            | Self::File(FileRequest { id, .. })
            | Self::Scan(ScanRequest::OtherTilers(id))
            | Self::LoadConfig(id) => Some(*id),
            Self::Focus(FocusRequest::Activate(_) | FocusRequest::Raise(_))
            | Self::Frames(
                FrameRequest::Step { .. }
                | FrameRequest::Forget(_)
                | FrameRequest::ForgetWindow(_)
                | FrameRequest::ForgetMinimums
                | FrameRequest::Cancel,
            )
            | Self::Border(
                BorderRequest::Draw { .. }
                | BorderRequest::Restyle { .. }
                | BorderRequest::Place { .. }
                | BorderRequest::Follow { .. }
                | BorderRequest::Hide(_)
                | BorderRequest::Destroy(_),
            ) => None,
        }
    }
}
#[derive(Debug, Clone, PartialEq)]
pub struct AxRequest {
    pub id: RequestId,
    pub pid: Pid,
    pub window: WindowId,
    pub op: AxOp,
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AxOp {
    Classify,
    ReadTitle,
    SetPosition(Point),
}
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AxSnapshot {
    pub subrole: Option<String>,
    pub resizable: bool,
    pub fullscreen_button: Option<bool>,
    pub close_button: Option<bool>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AxReply {
    Snapshot(AxSnapshot),
    Title(Option<String>),
    Done,
}
#[derive(Debug, Clone, PartialEq)]
pub enum FocusRequest {
    Window { id: RequestId, pid: Pid, window: WindowId, same_app: bool },
    Activate(Pid),
    Raise(RaisePlan),
}
#[derive(Debug, Clone, PartialEq)]
pub enum FrameRequest {
    Apply(FramePass),
    Step { permit: Permit, jobs: Vec<FrameJob> },
    Forget(Pid),
    ForgetWindow(WindowId),
    ForgetMinimums,
    Cancel,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress {
    Silent,
    PerProcess,
}
#[derive(Debug, Clone, PartialEq)]
pub struct FramePass {
    pub id: RequestId,
    pub permit: Permit,
    pub jobs: Vec<FrameJob>,
    pub progress: Progress,
    pub focus_first: Option<Pid>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BorderHandle(pub u64);

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BorderRequest {
    Create {
        id: RequestId,
        window: WindowId,
        scale: f64,
    },
    Draw {
        border: BorderHandle,
        target: WindowId,
        frame: Rect,
        corner_radius: i32,
        color: Color,
        width: f64,
        order: BorderOrder,
    },
    Restyle {
        border: BorderHandle,
        frame: Rect,
        corner_radius: i32,
        color: Color,
        width: f64,
    },
    Place {
        border: BorderHandle,
        target: WindowId,
        frame: Rect,
        width: f64,
        order: BorderOrder,
    },
    Follow {
        border: BorderHandle,
        frame: Rect,
        width: f64,
    },
    Hide(BorderHandle),
    Destroy(BorderHandle),
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnRequest {
    pub id: RequestId,
    pub command: String,
    pub env: BTreeMap<String, String>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRequest {
    pub id: RequestId,
    pub path: String,
    pub op: FileOp,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileOp {
    Read,
    Write(Vec<u8>),
    Remove,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileReply {
    Contents(Vec<u8>),
    Done,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScanRequest {
    OtherTilers(RequestId),
}
