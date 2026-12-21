use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;
use std::time::Duration;

use serde_json::Value;

use crate::config::InvariantViolation;
use crate::gary::{GaryInsets, GaryMode, GaryPalette, ScreenInsets, clamp_inset_edge, is_light};
use crate::types::Color;

/// Initial backoff delay before the first reconnect attempt to `garyd.sock`.
pub const INITIAL_BUS_BACKOFF: Duration = Duration::from_millis(100);
/// Maximum reconnect backoff delay when `garyd.sock` stays unavailable.
pub const MAX_BUS_BACKOFF: Duration = Duration::from_secs(5);

/// Parse error returned by [`parse_bus_message`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BusParseError {
    InvalidJson(String),
    MissingType,
    MissingField(&'static str),
    InvalidField(&'static str),
}

impl fmt::Display for BusParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidJson(msg) => write!(f, "invalid garyd bus JSON: {msg}"),
            Self::MissingType => f.write_str("garyd bus message missing string \"type\""),
            Self::MissingField(field) => write!(f, "garyd bus message missing field \"{field}\""),
            Self::InvalidField(field) => {
                write!(f, "garyd bus message has invalid field \"{field}\"")
            }
        }
    }
}

impl Error for BusParseError {}

/// Display metadata received on `garyd`'s `displays` topic for topology-change deduplication.
#[derive(Debug, Clone, PartialEq)]
pub struct GaryBusDisplay {
    pub id: String,
    pub index: usize,
    pub band: f64,
    pub refresh_rate: u32,
    pub notch: Option<(f64, f64)>,
}

/// Decoded `garyd` -> `gary-wm` NDJSON bus message.
#[derive(Debug, Clone, PartialEq)]
pub enum GaryBusMessage {
    Welcome { client: u64 },
    Theme { palette: GaryPalette, preview: bool },
    Insets { insets: GaryInsets },
    Displays { displays: Vec<GaryBusDisplay> },
    Pong,
    Error { message: String },
    Ignored,
}

/// Encodes the initial NDJSON `hello` handshake frame for `name`.
#[must_use]
pub fn encode_hello(name: &str) -> String {
    let payload = serde_json::json!({
        "type": "hello",
        "name": name,
    });
    format!("{payload}\n")
}

/// Encodes the NDJSON subscription frame for `theme`, `insets`, and `displays`.
#[must_use]
pub fn encode_subscribe_wm() -> String {
    let payload = serde_json::json!({
        "type": "setSubscriptions",
        "topics": [
            { "kind": "theme" },
            { "kind": "insets" },
            { "kind": "displays" }
        ]
    });
    format!("{payload}\n")
}

fn clamp_unit(v: f64) -> Option<f64> {
    v.is_finite().then(|| v.clamp(0.0, 1.0))
}

fn parse_rgba_object(value: &Value) -> Option<Color> {
    let obj = value.as_object()?;
    let r = clamp_unit(obj.get("r")?.as_f64()?)?;
    let g = clamp_unit(obj.get("g")?.as_f64()?)?;
    let b = clamp_unit(obj.get("b")?.as_f64()?)?;
    let a = obj
        .get("a")
        .and_then(Value::as_f64)
        .and_then(clamp_unit)
        .unwrap_or(1.0);
    Some(Color {
        red: r,
        green: g,
        blue: b,
        alpha: a,
    })
}

fn parse_theme_palette(theme: &Value) -> Result<GaryPalette, BusParseError> {
    let obj = theme
        .as_object()
        .ok_or(BusParseError::InvalidField("theme"))?;
    let colors_obj = obj
        .get("colors")
        .and_then(Value::as_object)
        .ok_or(BusParseError::MissingField("theme.colors"))?;
    let mut colors = BTreeMap::new();
    for (key, value) in colors_obj {
        if let Some(color) = parse_rgba_object(value) {
            colors.insert(key.clone(), color);
        }
    }
    let mode = colors.get("background").map_or(GaryMode::Dark, |bg| {
        if is_light(*bg) {
            GaryMode::Light
        } else {
            GaryMode::Dark
        }
    });
    Ok(GaryPalette { mode, colors })
}

fn parse_inset_edge(value: Option<&Value>) -> i64 {
    value.and_then(Value::as_f64).map_or(0, clamp_inset_edge)
}

fn parse_bus_insets(value: &Value) -> Result<GaryInsets, BusParseError> {
    let obj = value
        .as_object()
        .ok_or(BusParseError::InvalidField("insets"))?;
    let mut displays = BTreeMap::new();
    for (display_id, entry) in obj {
        if display_id.is_empty() {
            continue;
        }
        let Some(edges) = entry.as_object() else {
            continue;
        };
        let insets = ScreenInsets {
            top: parse_inset_edge(edges.get("top")),
            bottom: parse_inset_edge(edges.get("bottom")),
            left: parse_inset_edge(edges.get("left")),
            right: parse_inset_edge(edges.get("right")),
        };
        if !insets.is_empty() {
            displays.insert(display_id.clone(), insets);
        }
    }
    Ok(GaryInsets {
        pid: None,
        displays,
    })
}

fn parse_bus_displays(value: &Value) -> Result<Vec<GaryBusDisplay>, BusParseError> {
    let arr = value
        .as_array()
        .ok_or(BusParseError::InvalidField("displays"))?;
    let mut displays = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(id) = obj.get("id").and_then(Value::as_str) else {
            continue;
        };
        let index = obj
            .get("index")
            .and_then(Value::as_u64)
            .and_then(|v| usize::try_from(v).ok())
            .unwrap_or(0);
        let band = obj
            .get("band")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v >= 0.0)
            .unwrap_or(0.0);
        let refresh_rate = obj
            .get("refresh_rate")
            .or_else(|| obj.get("refreshRate"))
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(0);
        let notch = obj.get("notch").and_then(Value::as_object).and_then(|n| {
            let left = n.get("left")?.as_f64()?;
            let right = n.get("right")?.as_f64()?;
            (left.is_finite() && right.is_finite() && left >= 0.0 && right > left)
                .then_some((left, right))
        });
        displays.push(GaryBusDisplay {
            id: id.to_owned(),
            index,
            band,
            refresh_rate,
            notch,
        });
    }
    Ok(displays)
}

/// Parses one NDJSON line received from `garyd.sock`.
pub fn parse_bus_message(line: &str) -> Result<GaryBusMessage, BusParseError> {
    let value: Value =
        serde_json::from_str(line).map_err(|err| BusParseError::InvalidJson(err.to_string()))?;
    let msg_type = value
        .get("type")
        .and_then(Value::as_str)
        .ok_or(BusParseError::MissingType)?;
    match msg_type {
        "welcome" => {
            let client = value
                .get("client")
                .and_then(Value::as_u64)
                .ok_or(BusParseError::MissingField("client"))?;
            Ok(GaryBusMessage::Welcome { client })
        }
        "theme" => {
            let theme = value
                .get("theme")
                .ok_or(BusParseError::MissingField("theme"))?;
            let palette = parse_theme_palette(theme)?;
            let preview = value
                .get("preview")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            Ok(GaryBusMessage::Theme { palette, preview })
        }
        "insets" => {
            let raw = value
                .get("insets")
                .ok_or(BusParseError::MissingField("insets"))?;
            Ok(GaryBusMessage::Insets {
                insets: parse_bus_insets(raw)?,
            })
        }
        "displays" => {
            let raw = value
                .get("displays")
                .ok_or(BusParseError::MissingField("displays"))?;
            Ok(GaryBusMessage::Displays {
                displays: parse_bus_displays(raw)?,
            })
        }
        "pong" => Ok(GaryBusMessage::Pong),
        "error" => {
            let message = value
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("unknown garyd error")
                .to_owned();
            Ok(GaryBusMessage::Error { message })
        }
        _ => Ok(GaryBusMessage::Ignored),
    }
}

/// Computes the exponential reconnect backoff for zero-based `attempt`, capped at
/// [`MAX_BUS_BACKOFF`].
#[must_use]
pub fn bus_backoff_for_attempt(attempt: u32) -> Duration {
    let shift = attempt.min(16);
    let factor = 1u32 << shift;
    INITIAL_BUS_BACKOFF
        .saturating_mul(factor)
        .min(MAX_BUS_BACKOFF)
}

/// Explicit connection lifecycle state for [`GaryBusReconnect`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GaryBusState {
    Connecting { attempt: u32 },
    Connected { client: u64 },
    Reconnecting { attempt: u32, backoff: Duration },
    Stopped,
}

/// Events accepted by [`GaryBusReconnect::step`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BusLinkEvent {
    Connected { client: u64 },
    ConnectFailed,
    Disconnected,
    BackoffElapsed,
    Stop,
}

/// Data-only effects emitted by [`GaryBusReconnect::step`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BusLinkEffect {
    AttemptConnect,
    WaitBackoff(Duration),
    NotifyDisconnected,
    Shutdown,
}

/// Explicit reconnect state machine for the `gary-wm` <-> `garyd.sock` client loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GaryBusReconnect {
    state: GaryBusState,
}

impl Default for GaryBusReconnect {
    fn default() -> Self {
        Self::new()
    }
}

impl GaryBusReconnect {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            state: GaryBusState::Connecting { attempt: 0 },
        }
    }

    #[must_use]
    pub const fn state(&self) -> GaryBusState {
        self.state
    }

    pub fn check_invariants(&self) -> Result<(), InvariantViolation> {
        match self.state {
            GaryBusState::Connecting { .. }
            | GaryBusState::Connected { .. }
            | GaryBusState::Stopped => Ok(()),
            GaryBusState::Reconnecting { backoff, .. } => {
                if backoff.is_zero() || backoff > MAX_BUS_BACKOFF {
                    Err(InvariantViolation(format!(
                        "GaryBusReconnect backoff {backoff:?} outside (0, {MAX_BUS_BACKOFF:?}]"
                    )))
                } else {
                    Ok(())
                }
            }
        }
    }

    #[must_use]
    pub fn step(&mut self, event: BusLinkEvent) -> Vec<BusLinkEffect> {
        let current = self.state;
        let (next, effects) = match (current, event) {
            (
                GaryBusState::Stopped,
                BusLinkEvent::Connected { .. }
                | BusLinkEvent::ConnectFailed
                | BusLinkEvent::Disconnected
                | BusLinkEvent::BackoffElapsed
                | BusLinkEvent::Stop,
            ) => (GaryBusState::Stopped, Vec::new()),
            (GaryBusState::Connected { .. }, BusLinkEvent::Stop) => (
                GaryBusState::Stopped,
                vec![BusLinkEffect::NotifyDisconnected, BusLinkEffect::Shutdown],
            ),
            (
                GaryBusState::Connecting { .. } | GaryBusState::Reconnecting { .. },
                BusLinkEvent::Stop,
            ) => (GaryBusState::Stopped, vec![BusLinkEffect::Shutdown]),
            (
                GaryBusState::Connecting { .. } | GaryBusState::Reconnecting { .. },
                BusLinkEvent::Connected { client },
            ) => (GaryBusState::Connected { client }, Vec::new()),
            (GaryBusState::Connected { client: _ }, BusLinkEvent::Connected { client: next }) => {
                (GaryBusState::Connected { client: next }, Vec::new())
            }
            (GaryBusState::Connecting { attempt }, BusLinkEvent::ConnectFailed) => {
                let backoff = bus_backoff_for_attempt(attempt);
                (
                    GaryBusState::Reconnecting {
                        attempt: attempt.saturating_add(1),
                        backoff,
                    },
                    vec![BusLinkEffect::WaitBackoff(backoff)],
                )
            }
            (GaryBusState::Connected { .. }, BusLinkEvent::Disconnected) => {
                let backoff = bus_backoff_for_attempt(0);
                (
                    GaryBusState::Reconnecting {
                        attempt: 1,
                        backoff,
                    },
                    vec![
                        BusLinkEffect::NotifyDisconnected,
                        BusLinkEffect::WaitBackoff(backoff),
                    ],
                )
            }
            (GaryBusState::Reconnecting { attempt, .. }, BusLinkEvent::BackoffElapsed) => (
                GaryBusState::Connecting { attempt },
                vec![BusLinkEffect::AttemptConnect],
            ),
            (
                GaryBusState::Connecting { .. } | GaryBusState::Reconnecting { .. },
                BusLinkEvent::Disconnected,
            )
            | (
                GaryBusState::Connected { .. } | GaryBusState::Reconnecting { .. },
                BusLinkEvent::ConnectFailed,
            )
            | (
                GaryBusState::Connecting { .. } | GaryBusState::Connected { .. },
                BusLinkEvent::BackoffElapsed,
            ) => (current, Vec::new()),
        };
        self.state = next;
        effects
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn encodes_hello_and_subscribe_frames() {
        let hello: Value = serde_json::from_str(encode_hello("gary-wm").trim()).expect("hello");
        assert_eq!(hello["type"], "hello");
        assert_eq!(hello["name"], "gary-wm");

        let sub: Value = serde_json::from_str(encode_subscribe_wm().trim()).expect("sub");
        assert_eq!(sub["type"], "setSubscriptions");
        assert_eq!(sub["topics"].as_array().map(Vec::len), Some(3));
    }

    #[test]
    fn parses_welcome_theme_insets_displays_and_ignored() {
        assert_eq!(
            parse_bus_message(r#"{"type":"welcome","client":7}"#),
            Ok(GaryBusMessage::Welcome { client: 7 })
        );

        let dark_line = r#"{"type":"theme","preview":true,"theme":{"colors":{"background":{"r":0.1,"g":0.1,"b":0.15,"a":1.0},"accent":{"r":0.5,"g":0.6,"b":0.95,"a":1.0}}}}"#;
        match parse_bus_message(dark_line).expect("dark theme") {
            GaryBusMessage::Theme { palette, preview } => {
                assert!(preview);
                assert_eq!(palette.mode, GaryMode::Dark);
                assert!(palette.colors.contains_key("accent"));
            }
            other => panic!("unexpected {other:?}"),
        }

        let light_line = r#"{"type":"theme","preview":false,"theme":{"colors":{"background":{"r":0.95,"g":0.95,"b":0.94,"a":1.0}}}}"#;
        match parse_bus_message(light_line).expect("light theme") {
            GaryBusMessage::Theme { palette, preview } => {
                assert!(!preview);
                assert_eq!(palette.mode, GaryMode::Light);
            }
            other => panic!("unexpected {other:?}"),
        }

        let insets_line = r#"{"type":"insets","insets":{"cg-1":{"top":32,"bottom":0,"left":0,"right":0},"cg-2":{"top":0,"bottom":0,"left":0,"right":0}}}"#;
        match parse_bus_message(insets_line).expect("insets") {
            GaryBusMessage::Insets { insets } => {
                assert_eq!(insets.displays.len(), 1);
                assert_eq!(insets.for_display(1, "").top, 32);
            }
            other => panic!("unexpected {other:?}"),
        }

        let disp_line = r#"{"type":"displays","displays":[{"id":"cg-1","index":0,"band":32.0,"refresh_rate":120,"notch":{"left":760.0,"right":968.0}}]}"#;
        match parse_bus_message(disp_line).expect("displays") {
            GaryBusMessage::Displays { displays } => {
                assert_eq!(displays.len(), 1);
                assert_eq!(displays[0].refresh_rate, 120);
                assert_eq!(displays[0].notch, Some((760.0, 968.0)));
            }
            other => panic!("unexpected {other:?}"),
        }

        assert_eq!(
            parse_bus_message(r#"{"type":"action","action":"gary-launcher:toggle"}"#),
            Ok(GaryBusMessage::Ignored)
        );
        assert!(parse_bus_message("{not json").is_err());
    }

    #[test]
    fn reconnect_machine_backs_off_resets_and_stops_cleanly() {
        let mut sm = GaryBusReconnect::new();
        assert!(sm.check_invariants().is_ok());

        let fx = sm.step(BusLinkEvent::ConnectFailed);
        assert_eq!(
            fx,
            vec![BusLinkEffect::WaitBackoff(Duration::from_millis(100))]
        );
        assert!(sm.check_invariants().is_ok());

        let fx = sm.step(BusLinkEvent::BackoffElapsed);
        assert_eq!(fx, vec![BusLinkEffect::AttemptConnect]);

        let fx = sm.step(BusLinkEvent::ConnectFailed);
        assert_eq!(
            fx,
            vec![BusLinkEffect::WaitBackoff(Duration::from_millis(200))]
        );

        let fx = sm.step(BusLinkEvent::Connected { client: 3 });
        assert!(fx.is_empty());
        assert_eq!(sm.state(), GaryBusState::Connected { client: 3 });

        let fx = sm.step(BusLinkEvent::Disconnected);
        assert_eq!(
            fx,
            vec![
                BusLinkEffect::NotifyDisconnected,
                BusLinkEffect::WaitBackoff(Duration::from_millis(100))
            ]
        );

        let fx = sm.step(BusLinkEvent::Connected { client: 4 });
        assert!(fx.is_empty());
        let fx = sm.step(BusLinkEvent::Stop);
        assert_eq!(
            fx,
            vec![BusLinkEffect::NotifyDisconnected, BusLinkEffect::Shutdown]
        );
        assert_eq!(sm.state(), GaryBusState::Stopped);
        assert!(sm.step(BusLinkEvent::BackoffElapsed).is_empty());
    }
}
