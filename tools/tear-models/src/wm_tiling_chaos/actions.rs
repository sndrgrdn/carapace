use serde::{Deserialize, Serialize};
use tear_host::Choice;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Dir {
    Left,
    Right,
    Up,
    Down,
}

impl Dir {
    pub(super) const fn word(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Up => "up",
            Self::Down => "down",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChaosAction {
    OpenWindow { app: usize },
    CloseWindow { idx: usize },
    LayoutVertical,
    LayoutHorizontal,
    LayoutAccordion,
    LayoutTiles,
    MoveDir { dir: Dir },
    JoinDir { dir: Dir },
    FocusDir { dir: Dir },
    Resize { grow: bool },
    ToggleFullscreen,
    ToggleFloating { idx: usize },
    BalanceSizes,
    FlattenTree,
    SwitchWorkspace { ws: u32 },
    MoveWindowToWs { idx: usize, ws: u32, follow: bool },
    MidAnimMove { dir: Dir },
    MidAnimAxTimeout { app: usize },
    SetAxTimeout { app: usize, timed_out: bool },
    ToggleMinSize { idx: usize },
    ToggleRefusesResize { idx: usize },
    AnimatedSwipe { right: bool, abort_mid: bool },
    AppSelfMutatesFrame { idx: usize },
    ToggleSecondDisplay { connected: bool },
    MidAnimSwitchWithTimeout { ws: u32 },
    MidSwipeInterrupt { kind: u8 },
    MidAnimReloadConfig { alt: bool },
    NativeFullscreen { idx: usize, enter: bool },
    ActivateApp { app: usize },
    RestartDock,
    HideApp { app: usize, hidden: bool },
    MinimizeWindow { idx: usize, minimized: bool },
    DropNextNotification,
    MissionControl { open: bool },
    SleepWake,
    Retile,
}

pub(super) fn build_choices(
    n_wins: usize,
    app_timed_out: [bool; 2],
    app_hidden: [bool; 2],
    second_display: bool,
    overview_open: bool,
) -> Vec<Choice<ChaosAction>> {
    use ChaosAction as A;
    let mut c = Vec::new();
    let mut add = |action: ChaosAction, weight: u32| c.push(Choice::exact(action).weight(weight));
    if n_wins < 5 {
        add(A::OpenWindow { app: 0 }, 2);
        add(A::OpenWindow { app: 1 }, 2);
    }
    if n_wins > 1 {
        add(A::CloseWindow { idx: n_wins - 1 }, 1);
    }
    add(A::LayoutVertical, 3);
    add(A::LayoutHorizontal, 3);
    add(A::LayoutAccordion, 2);
    add(A::LayoutTiles, 2);
    for dir in [Dir::Left, Dir::Right, Dir::Up, Dir::Down] {
        add(A::MoveDir { dir }, 3);
        add(A::JoinDir { dir }, 2);
        add(A::FocusDir { dir }, 2);
    }
    add(A::Resize { grow: true }, 2);
    add(A::Resize { grow: false }, 2);
    add(A::ToggleFullscreen, 2);
    if n_wins > 0 {
        let last = n_wins - 1;
        add(A::ToggleFloating { idx: 0 }, 2);
        add(A::ToggleFloating { idx: last }, 1);
        add(A::ToggleMinSize { idx: 0 }, 1);
        add(A::ToggleRefusesResize { idx: 0 }, 1);
        add(
            A::MoveWindowToWs {
                idx: 0,
                ws: 2,
                follow: false,
            },
            1,
        );
        add(
            A::MoveWindowToWs {
                idx: last,
                ws: 2,
                follow: true,
            },
            1,
        );
        add(
            A::NativeFullscreen {
                idx: 0,
                enter: true,
            },
            1,
        );
        add(
            A::NativeFullscreen {
                idx: 0,
                enter: false,
            },
            1,
        );
        add(A::AppSelfMutatesFrame { idx: 0 }, 3);
        add(A::AppSelfMutatesFrame { idx: last }, 2);
        add(
            A::MinimizeWindow {
                idx: 0,
                minimized: true,
            },
            1,
        );
        add(
            A::MinimizeWindow {
                idx: 0,
                minimized: false,
            },
            1,
        );
    }
    add(A::BalanceSizes, 1);
    add(A::FlattenTree, 2);
    for ws in 1..=3 {
        add(A::SwitchWorkspace { ws }, 2);
    }
    add(A::MidAnimMove { dir: Dir::Right }, 3);
    add(A::MidAnimMove { dir: Dir::Left }, 2);
    add(A::MidAnimAxTimeout { app: 1 }, 4);
    add(A::MidAnimAxTimeout { app: 0 }, 2);
    for idx in 0..2 {
        add(
            A::SetAxTimeout {
                app: idx,
                timed_out: !app_timed_out[idx],
            },
            1,
        );
        add(
            A::HideApp {
                app: idx,
                hidden: !app_hidden[idx],
            },
            1,
        );
        add(A::ActivateApp { app: idx }, 1);
    }
    add(
        A::AnimatedSwipe {
            right: false,
            abort_mid: false,
        },
        3,
    );
    add(
        A::AnimatedSwipe {
            right: true,
            abort_mid: false,
        },
        2,
    );
    add(
        A::AnimatedSwipe {
            right: false,
            abort_mid: true,
        },
        1,
    );
    for kind in 0..=2 {
        add(A::MidSwipeInterrupt { kind }, 2);
    }
    add(A::MidAnimReloadConfig { alt: true }, 2);
    add(A::MidAnimReloadConfig { alt: false }, 2);
    add(A::RestartDock, 1);
    add(
        A::ToggleSecondDisplay {
            connected: !second_display,
        },
        1,
    );
    add(A::MidAnimSwitchWithTimeout { ws: 2 }, 3);
    add(A::DropNextNotification, 1);
    add(
        A::MissionControl {
            open: !overview_open,
        },
        1,
    );
    add(A::SleepWake, 1);
    add(A::Retile, 1);
    c
}
