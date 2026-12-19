use std::collections::BTreeMap;

use crate::gary::{GaryEnv, parse_gary_bar_expr};
use crate::reader::{IntOrString, Table};
use crate::{Config, ConfigError, ConfigFix, NonEmpty, WorkspaceNumber};

macro_rules! plain {
    ($($name:ident { $($f:ident : $t:ty),+ $(,)? })+) => {$(
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub struct $name { $(pub $f: $t,)+ }
    )+};
}
plain! {
    Inner { horizontal: i64, vertical: i64 }
    Sides { top: i64, bottom: i64, left: i64, right: i64 }
    Gaps { inner: Inner, outer: Sides }
}
impl Inner {
    pub const fn both(v: i64) -> Self {
        Self {
            horizontal: v,
            vertical: v,
        }
    }
}
impl Sides {
    pub const fn all(v: i64) -> Self {
        Self {
            top: v,
            bottom: v,
            left: v,
            right: v,
        }
    }
}
impl Default for Gaps {
    fn default() -> Self {
        Self {
            inner: Inner::both(8),
            outer: Sides::all(8),
        }
    }
}
impl Gaps {
    pub fn applying(&self, p: &GapsPatch) -> Self {
        let (i, o) = (self.inner, self.outer);
        let (h, v) = (
            p.horizontal.unwrap_or(i.horizontal),
            p.vertical.unwrap_or(i.vertical),
        );
        let (t, b) = (p.top.unwrap_or(o.top), p.bottom.unwrap_or(o.bottom));
        let (l, r) = (p.left.unwrap_or(o.left), p.right.unwrap_or(o.right));
        Self {
            inner: Inner {
                horizontal: h,
                vertical: v,
            },
            outer: Sides {
                top: t,
                bottom: b,
                left: l,
                right: r,
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct GapsPatch {
    pub horizontal: Option<i64>,
    pub vertical: Option<i64>,
    pub top: Option<i64>,
    pub bottom: Option<i64>,
    pub left: Option<i64>,
    pub right: Option<i64>,
}
impl GapsPatch {
    pub(crate) fn read(t: &mut Table<'_>, env: &GaryEnv) -> Result<Self, ConfigError> {
        let mut p = Self::default();
        if let Some(mut s) = t.sub_if_table("inner")? {
            (p.horizontal, p.vertical) = (pts(&mut s, "horizontal")?, pts(&mut s, "vertical")?);
            s.done()?;
        } else if let Some(v) = pts(t, "inner")? {
            (p.horizontal, p.vertical) = (Some(v), Some(v));
        }
        if let Some(mut s) = t.sub_if_table("outer")? {
            (p.top, p.bottom) = (top_pts(&mut s, "top", env)?, pts(&mut s, "bottom")?);
            (p.left, p.right) = (pts(&mut s, "left")?, pts(&mut s, "right")?);
            s.done()?;
        } else if let Some(v) = pts(t, "outer")? {
            (p.top, p.bottom, p.left, p.right) = (Some(v), Some(v), Some(v), Some(v));
        }
        t.done()?;
        Ok(p)
    }
}

fn pts(t: &mut Table<'_>, key: &str) -> Result<Option<i64>, ConfigError> {
    let Some(v) = t.int(key)? else {
        return Ok(None);
    };
    if v < 0 {
        let m = format!("should be 0 or more; still read as {v}");
        t.warn(key, m, Some(ConfigFix::new(v.to_string(), "0")));
    }
    Ok(Some(v))
}

fn top_pts(t: &mut Table<'_>, key: &str, env: &GaryEnv) -> Result<Option<i64>, ConfigError> {
    let exp = "an integer, 'gary-bar', 'gary-bar+<n>' or 'gary-bar-<n>'";
    let (v, is_int) = match t.int_or_string(key, exp)? {
        None => return Ok(None),
        Some(IntOrString::Int(v)) => (v, true),
        Some(IntOrString::String(s)) => {
            let offset = parse_gary_bar_expr(&s)
                .ok_or_else(|| t.err(key, format!("'{s}' is not valid: expected {exp}")))?;
            (env.bar_height.saturating_add(offset), false)
        }
    };
    if v < 0 {
        let m = format!("should be 0 or more; still read as {v}");
        t.warn(key, m, is_int.then(|| ConfigFix::new(v.to_string(), "0")));
    }
    Ok(Some(v))
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Monitor {
    pub name: String,
    pub is_main: bool,
    pub count: usize,
}
impl Monitor {
    pub fn new(name: impl Into<String>, is_main: bool, count: usize) -> Self {
        let name = name.into();
        Self {
            name,
            is_main,
            count,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MonitorPattern {
    Main,
    Secondary,
    Name(String),
}
impl MonitorPattern {
    pub fn new(text: &str) -> Self {
        match text {
            "main" => Self::Main,
            "secondary" => Self::Secondary,
            _ => Self::Name(text.to_owned()),
        }
    }
    pub fn matches(&self, m: &Monitor) -> bool {
        match self {
            Self::Main => m.is_main,
            Self::Secondary => m.count == 2 && !m.is_main,
            Self::Name(s) => crate::types::contains_ignoring_case(&m.name, s),
        }
    }
    pub fn specificity(&self) -> i64 {
        match self {
            Self::Name(s) => {
                i64::try_from(gary_wm_types::swift::text::character_count(s)).unwrap_or(i64::MAX)
            }
            Self::Main | Self::Secondary => -1,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DisplayOverride {
    pub pattern: MonitorPattern,
    pub gaps: GapsPatch,
}
impl DisplayOverride {
    pub(crate) fn read(
        pattern: &str,
        t: &mut Table<'_>,
        env: &GaryEnv,
    ) -> Result<Self, ConfigError> {
        if pattern.is_empty() {
            return Err(ConfigError::at(&t.path, "a display pattern can't be empty"));
        }
        let gaps = t
            .sub("gaps", false)?
            .map(|mut g| GapsPatch::read(&mut g, env))
            .transpose()?
            .unwrap_or_default();
        if t.int("workspaces")?.is_some() {
            let m = "workspaces are numbered across displays now; put one on a display with [workspace-to-display]";
            return Err(t.err("workspaces", m));
        }
        t.done()?;
        Ok(Self {
            pattern: MonitorPattern::new(pattern),
            gaps,
        })
    }
}

impl Config {
    pub fn overrides(&self, monitor: &Monitor) -> Vec<&DisplayOverride> {
        let mut m: Vec<_> = self
            .displays
            .iter()
            .filter(|d| d.pattern.matches(monitor))
            .collect();
        m.sort_by_key(|d| d.pattern.specificity());
        m
    }
    pub fn gaps_for(&self, monitor: &Monitor) -> Gaps {
        self.overrides(monitor)
            .into_iter()
            .fold(self.gaps, |g, d| g.applying(&d.gaps))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanDisplay {
    pub uuid: String,
    pub monitor: Monitor,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspacePlan {
    pub count: u64,
    pub assignments: BTreeMap<WorkspaceNumber, NonEmpty<MonitorPattern>>,
}
impl WorkspacePlan {
    #[must_use]
    pub fn new(
        count: u64,
        assignments: BTreeMap<WorkspaceNumber, NonEmpty<MonitorPattern>>,
    ) -> Self {
        Self { count, assignments }
    }
    #[must_use]
    pub fn from_config(config: &Config) -> Self {
        Self::new(config.workspaces.get(), config.workspace_displays.clone())
    }
    fn nums(&self) -> impl Iterator<Item = WorkspaceNumber> + '_ {
        (1..=self.count).filter_map(WorkspaceNumber::new)
    }
    #[must_use]
    pub fn homes(&self, displays: &[PlanDisplay]) -> BTreeMap<WorkspaceNumber, String> {
        let Some(main) = displays
            .iter()
            .find(|d| d.monitor.is_main)
            .or(displays.first())
        else {
            return BTreeMap::new();
        };
        let home = |n| {
            let find = |p: &MonitorPattern| displays.iter().find(|d| p.matches(&d.monitor));
            let hit = self
                .assignments
                .get(&n)
                .and_then(|ps| ps.iter().find_map(find));
            (n, hit.unwrap_or(main).uuid.clone())
        };
        self.nums().map(home).collect()
    }
}
