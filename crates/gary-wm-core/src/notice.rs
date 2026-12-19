use crate::hooks::HookRun;
use crate::recovery::push_json_str;
pub use gary_wm_commands::EventName;
use std::borrow::Cow;
use std::collections::BTreeMap;
pub const VARIABLE_PREFIX: &str = "GARY_WM_";
pub const INITIAL_FIELD: &str = "_initial";
pub const NOTICE_LINE_LIMIT: usize = 64 << 10;

/// Single workspace entry inside a `workspaces` subscribe notice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceItem {
    pub id: String,
    pub focused: bool,
    pub visible: bool,
    pub occupied: bool,
    pub monitor: String,
}

/// Complete bar-ready workspace and binding-mode snapshot for `EventName::Workspaces`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WorkspacesSnapshot {
    pub mode: String,
    pub workspaces: Vec<WorkspaceItem>,
}

/// Typed JSON value carried in a [`Notice`] field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoticeValue {
    Text(String),
    Workspaces(Vec<WorkspaceItem>),
}

impl NoticeValue {
    /// Returns the string value if this field holds plain text.
    #[must_use]
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Text(s) => Some(s.as_str()),
            Self::Workspaces(_) => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub event: EventName,
    pub fields: BTreeMap<Cow<'static, str>, NoticeValue>,
}
impl Notice {
    pub fn of(run: &HookRun) -> Self {
        Self::from_variables(run.event, &run.env)
    }
    pub fn from_variables(event: EventName, variables: &BTreeMap<String, String>) -> Self {
        Self {
            event,
            fields: variables
                .iter()
                .filter_map(|(variable, value)| {
                    field_name(variable).map(|field| (Cow::Owned(field), NoticeValue::Text(value.clone())))
                })
                .collect(),
        }
    }
    /// Builds a notice directly from static field names without allocating field-name strings.
    #[must_use]
    pub fn from_static_fields(event: EventName, pairs: impl IntoIterator<Item = (&'static str, String)>) -> Self {
        Self { event, fields: pairs.into_iter().map(|(k, v)| (Cow::Borrowed(k), NoticeValue::Text(v))).collect() }
    }
    /// Builds a structured `workspaces` subscribe notice from `snapshot`.
    #[must_use]
    pub fn workspaces(snapshot: &WorkspacesSnapshot) -> Self {
        let mut fields = BTreeMap::new();
        fields.insert(Cow::Borrowed("mode"), NoticeValue::Text(snapshot.mode.clone()));
        fields.insert(Cow::Borrowed("workspaces"), NoticeValue::Workspaces(snapshot.workspaces.clone()));
        Self { event: EventName::Workspaces, fields }
    }
    pub fn initial(mut self) -> Self {
        self.fields.insert(Cow::Borrowed(INITIAL_FIELD), NoticeValue::Text("true".to_owned()));
        self
    }
    /// Returns the text value of a string field, if present.
    #[must_use]
    pub fn text_field(&self, name: &str) -> Option<&str> {
        self.fields.get(name).and_then(NoticeValue::as_str)
    }
    pub fn line(&self) -> String {
        let mut out = String::from("{\"_event\":");
        push_json_str(&mut out, self.event.name());
        for (field, value) in &self.fields {
            out.push(',');
            push_json_str(&mut out, field);
            out.push(':');
            match value {
                NoticeValue::Text(s) => push_json_str(&mut out, s),
                NoticeValue::Workspaces(items) => push_workspace_items(&mut out, items),
            }
        }
        out.push('}');
        out
    }
}

fn push_workspace_items(out: &mut String, items: &[WorkspaceItem]) {
    out.push('[');
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str("{\"focused\":");
        out.push_str(if item.focused { "true" } else { "false" });
        out.push_str(",\"id\":");
        push_json_str(out, &item.id);
        out.push_str(",\"monitor\":");
        push_json_str(out, &item.monitor);
        out.push_str(",\"occupied\":");
        out.push_str(if item.occupied { "true" } else { "false" });
        out.push_str(",\"visible\":");
        out.push_str(if item.visible { "true" } else { "false" });
        out.push('}');
    }
    out.push(']');
}

pub fn field_name(variable: &str) -> Option<String> {
    let rest = variable.strip_prefix(VARIABLE_PREFIX)?;
    let mut out = String::with_capacity(rest.len());
    for ch in rest.chars() {
        out.push(if ch == '_' { '-' } else { ch.to_ascii_lowercase() });
    }
    Some(out)
}
