use crate::commands::TitleQuery;
use crate::effect::Reply;
use crate::event::{CommandId, Input};
use crate::ports::RequestId;
use std::collections::VecDeque;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum BusyOwner {
    Reload,
    Restore,
    CommandRun,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplyTo {
    Command(CommandId),
    Binding(String),
    Hook(String),
    Menu(String),
    Rule,
}
pub type Outgoing = (ReplyTo, Reply);

#[derive(Debug, Clone, PartialEq)]
pub enum Blocker {
    Reload { request: RequestId, reply_to: ReplyTo },
    Restore { reply_to: Option<ReplyTo> },
    CommandRun { reply_to: ReplyTo, titles: TitleQuery },
}
impl Blocker {
    pub const fn owner(&self) -> BusyOwner {
        match self {
            Self::Reload { .. } => BusyOwner::Reload,
            Self::Restore { .. } => BusyOwner::Restore,
            Self::CommandRun { .. } => BusyOwner::CommandRun,
        }
    }
    pub(crate) const fn reply_to(&self) -> Option<&ReplyTo> {
        match self {
            Self::Reload { reply_to, .. } | Self::CommandRun { reply_to, .. } => Some(reply_to),
            Self::Restore { reply_to } => reply_to.as_ref(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub enum Phase {
    #[default]
    Idle,
    Busy {
        blocker: Blocker,
        queued: VecDeque<Input>,
        replies: Vec<Outgoing>,
    },
}
impl Phase {
    pub const fn is_busy(&self) -> bool {
        matches!(self, Self::Busy { .. })
    }
    pub const fn owner(&self) -> Option<BusyOwner> {
        match self {
            Self::Idle => None,
            Self::Busy { blocker, .. } => Some(blocker.owner()),
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Owner {
    Reload,
    Coordinator,
    Frames,
    Recovery,
    Focus,
    Commands,
    Ui,
    Borders,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CoversKey {
    pub(crate) started: bool,
    pub(crate) quitting: bool,
    pub(crate) tiling_on: bool,
    pub(crate) paused: bool,
    pub(crate) park_rev: u64,
    pub(crate) displays_rev: u64,
    pub(crate) dark_mode: bool,
}
