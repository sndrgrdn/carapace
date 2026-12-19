use crate::time::WallTime;
use gary_wm_types::{Pid, Rect, SpaceId, WindowId};
use std::fmt;
use std::ops::Deref;
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DisplayUuid(Arc<str>);

impl DisplayUuid {
    pub fn new(raw: impl Into<String>) -> Self {
        Self(Arc::from(raw.into()))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
impl AsRef<str> for DisplayUuid {
    fn as_ref(&self) -> &str {
        &self.0
    }
}
impl Deref for DisplayUuid {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0
    }
}
impl fmt::Display for DisplayUuid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
#[derive(Debug, Clone, PartialEq)]
pub struct WindowInfo {
    pub id: WindowId,
    pub pid: Pid,
    pub level: i32,
    pub frame: Rect,
    pub space: Option<SpaceId>,
    pub ordered_in: bool,
    pub document: bool,
    pub visible: bool,
    pub minimized: bool,
    pub sticky: bool,
    pub parent: Option<WindowId>,
    pub corner_radius: f64,
}
impl WindowInfo {
    pub fn is_normal(&self) -> bool {
        self.level == 0 && self.ordered_in && self.visible && self.document
    }
}
#[derive(Debug, Clone, PartialEq)]
pub struct ListedWindow {
    pub id: WindowId,
    pub pid: Pid,
    pub level: i32,
    pub frame: Rect,
    pub alpha: f64,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SpaceKind {
    User,
    Fullscreen,
    System,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpaceInfo {
    pub id: SpaceId,
    pub kind: SpaceKind,
}
#[derive(Debug, Clone, PartialEq)]
pub struct DisplayInfo {
    pub uuid: DisplayUuid,
    pub id: u32,
    pub frame: Rect,
    pub visible_area: Rect,
    pub main: bool,
    pub spaces: Vec<SpaceInfo>,
    pub current: Option<SpaceId>,
    pub name: String,
    pub backing_scale: f64,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppInfo {
    pub pid: Pid,
    pub bundle_id: Option<String>,
    pub name: Option<String>,
    pub hidden: bool,
    pub terminated: bool,
    pub launched: Option<WallTime>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct InputCounters {
    pub counts: [u32; 8],
    pub dragged: bool,
}
impl InputCounters {
    pub const KEY_DOWN: usize = 0;
    pub const LEFT_DOWN: usize = 1;
    pub const LEFT_UP: usize = 2;
    pub const RIGHT_DOWN: usize = 3;
    pub const RIGHT_UP: usize = 4;
    pub const OTHER_DOWN: usize = 5;
    pub const OTHER_UP: usize = 6;
    pub const LEFT_DRAGGED: usize = 7;
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DockSettings {
    pub autohide: bool,
    pub auto_swoosh: bool,
    pub separate_spaces: bool,
}
impl Default for DockSettings {
    fn default() -> Self {
        Self { autohide: false, auto_swoosh: true, separate_spaces: true }
    }
}
