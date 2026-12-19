#![forbid(unsafe_code)]

mod commands;
mod geometry;
mod invariants;
mod op;
mod tree;
mod workspace;

pub use gary_wm_types::{ContainerOrientation, Direction, LayoutMode, Orientation, Rotation};
pub use geometry::{Gaps, Layout, USABLE_EXTENT, fit, tiling_area};
pub use invariants::{DISPLAY_SCALE, InvariantViolation, RATIO_SUM_TOLERANCE};
pub use op::{Op, Outcome};
pub use tree::{Active, Container, Node, OrientationChoice, Path, TreeError};
pub use workspace::{
    Focus, MAX_POINTS, MIN_SHARE, MINIMUM_RATIO, Setting, SettingError, Workspace, WorkspaceSpec,
};
