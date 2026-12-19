#![forbid(unsafe_code)]

mod geometry;
pub mod swift;
pub use geometry::{Point, Rect, Size};

use std::fmt;
use std::num::{NonZeroI32, NonZeroU32, NonZeroU64};

macro_rules! id {
    ($name:ident, $nz:ty, $raw:ty) => {
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name($nz);
        impl $name {
            #[must_use]
            pub const fn new(raw: $raw) -> Option<Self> {
                match <$nz>::new(raw) {
                    Some(v) if v.get() > 0 => Some(Self(v)),
                    _ => None,
                }
            }
            #[must_use]
            pub const fn get(self) -> $raw {
                self.0.get()
            }
            #[must_use]
            pub const fn raw(id: Option<Self>) -> $raw {
                match id {
                    Some(id) => id.get(),
                    None => 0,
                }
            }
        }
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.fmt(f)
            }
        }
        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, concat!(stringify!($name), "({})"), self.0)
            }
        }
    };
}
id!(WindowId, NonZeroU32, u32);
id!(SpaceId, NonZeroU64, u64);
id!(Pid, NonZeroI32, i32);

impl WindowId {
    pub const MIN: Self = Self(NonZeroU32::MIN);
    pub const MAX: Self = Self(NonZeroU32::MAX);
}

impl SpaceId {
    pub const MIN: Self = Self(NonZeroU64::MIN);
    pub const MAX: Self = Self(NonZeroU64::MAX);
}

impl Pid {
    pub const MAX: Self = Self(NonZeroI32::MAX);
    pub const ONE: Self = match Self::new(1) {
        Some(p) => p,
        None => Self::MAX,
    };
}

macro_rules! vocab {
    ($(pub enum $name:ident { $($v:ident),+ })+) => {$(
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum $name { $($v,)+ }
    )+};
}
vocab! {
    pub enum Orientation { Horizontal, Vertical }
    pub enum ContainerOrientation { Horizontal, Vertical, Auto }
    pub enum LayoutMode { Tiles, Accordion }
    pub enum Direction { Left, Right, Up, Down }
    pub enum Rotation { Clockwise, CounterClockwise }
}

impl Orientation {
    #[must_use]
    pub const fn opposite(self) -> Self {
        match self {
            Self::Horizontal => Self::Vertical,
            Self::Vertical => Self::Horizontal,
        }
    }
}
impl From<Orientation> for ContainerOrientation {
    fn from(axis: Orientation) -> Self {
        match axis {
            Orientation::Horizontal => Self::Horizontal,
            Orientation::Vertical => Self::Vertical,
        }
    }
}
impl Direction {
    pub const ALL: [Self; 4] = [Self::Left, Self::Right, Self::Up, Self::Down];
    #[must_use]
    pub const fn orientation(self) -> Orientation {
        match self {
            Self::Left | Self::Right => Orientation::Horizontal,
            Self::Up | Self::Down => Orientation::Vertical,
        }
    }
    #[must_use]
    pub const fn is_forward(self) -> bool {
        matches!(self, Self::Right | Self::Down)
    }
    #[must_use]
    pub const fn opposite(self) -> Self {
        match self {
            Self::Left => Self::Right,
            Self::Right => Self::Left,
            Self::Up => Self::Down,
            Self::Down => Self::Up,
        }
    }
}
