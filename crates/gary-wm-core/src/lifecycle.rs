use crate::effect::{Effect, OnboardingView, arm_timer};
use crate::event::OnboardingAction;
use crate::ports::Observe;
use crate::time::Instant;
use crate::timer::{TimerKind, Token, Tokens};
use std::time::Duration;

pub const TRUST_POLL: Duration = Duration::from_secs(1);
pub const ACCESSIBILITY_SETTINGS: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Started {
    Never,
    Yes,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Lifecycle {
    #[default]
    Launching,
    AwaitingTrust {
        poll: Token,
    },
    Starting,
    Running,
    Quitting(Started),
    Gone,
}
impl Lifecycle {
    pub fn check_trust(&mut self, os: &dyn Observe, tokens: &mut Tokens, fx: &mut Vec<Effect>) {
        if os.trusted() {
            *self = Self::Starting;
        } else {
            *self = Self::AwaitingTrust { poll: arm_timer(tokens, fx, TimerKind::TrustPoll, TRUST_POLL) };
        }
    }
    pub fn terminate(&mut self) {
        match *self {
            Self::Launching | Self::AwaitingTrust { .. } => *self = Self::Quitting(Started::Never),
            Self::Starting | Self::Running => *self = Self::Quitting(Started::Yes),
            Self::Quitting(_) | Self::Gone => {}
        }
    }
    pub const fn started(&self) -> bool {
        matches!(self, Self::Starting | Self::Running | Self::Quitting(Started::Yes))
    }
    pub const fn takes_commands(&self) -> bool {
        matches!(self, Self::AwaitingTrust { .. } | Self::Starting | Self::Running | Self::Quitting(_))
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Since {
    Launch,
    At(Instant),
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Enablement {
    Enabled(Since),
    Disabled,
}
impl Default for Enablement {
    fn default() -> Self {
        Self::Enabled(Since::Launch)
    }
}
impl Enablement {
    pub const fn set(&mut self, now: Instant, on: bool) {
        *self = match (*self, on) {
            (Self::Enabled(s), true) => Self::Enabled(s),
            (Self::Disabled, true) => Self::Enabled(Since::At(now)),
            (_, false) => Self::Disabled,
        };
    }
    pub const fn set_before_start(&mut self, on: bool) {
        *self = if on { Self::Enabled(Since::Launch) } else { Self::Disabled };
    }
    pub const fn is_enabled(&self) -> bool {
        matches!(self, Self::Enabled(_))
    }
}
/// Accessibility onboarding window state machine.
///
/// States: `Closed` <-> `Accessibility`.
/// Transitions:
/// - `on_untrusted`: `Closed` -> `Accessibility`
/// - `on_trusted` / `close`: `Accessibility` -> `Closed`
/// - `on_action(OpenAccessibilitySettings)`: opens System Settings Privacy & Security > Accessibility
/// - `on_action(WindowClosed)`: `Accessibility` -> `Closed`
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Onboarding {
    #[default]
    Closed,
    Accessibility,
}
impl Onboarding {
    pub fn close(&mut self, fx: &mut Vec<Effect>) {
        if !matches!(self, Self::Closed) {
            *self = Self::Closed;
            fx.push(Effect::Onboarding(OnboardingView::Closed));
        }
    }
    pub fn on_untrusted(&mut self, fx: &mut Vec<Effect>) {
        if *self == Self::Closed {
            *self = Self::Accessibility;
            fx.push(Effect::Onboarding(OnboardingView::Accessibility));
        }
    }
    pub fn on_trusted(&mut self, fx: &mut Vec<Effect>) {
        self.close(fx);
    }
    pub fn on_action(&mut self, action: OnboardingAction, fx: &mut Vec<Effect>) {
        match (*self, action) {
            (Self::Accessibility, OnboardingAction::OpenAccessibilitySettings) => {
                fx.push(Effect::Open(ACCESSIBILITY_SETTINGS.into()));
            }
            (Self::Accessibility, OnboardingAction::WindowClosed) => *self = Self::Closed,
            (Self::Closed, OnboardingAction::OpenAccessibilitySettings | OnboardingAction::WindowClosed) => {}
        }
    }
}
