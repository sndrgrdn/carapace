use crate::hooks::HookRun;
use crate::recovery::push_json_str;
pub use gary_wm_commands::EventName;
use std::collections::BTreeMap;
pub const VARIABLE_PREFIX: &str = "GARY_WM_";
pub const INITIAL_FIELD: &str = "_initial";
pub const NOTICE_LINE_LIMIT: usize = 64 << 10;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub event: EventName,
    pub fields: BTreeMap<String, String>,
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
                .filter_map(|(variable, value)| field_name(variable).map(|field| (field, value.clone())))
                .collect(),
        }
    }
    pub fn initial(mut self) -> Self {
        self.fields.insert(INITIAL_FIELD.to_owned(), "true".to_owned());
        self
    }
    pub fn line(&self) -> String {
        let mut out = String::from("{\"_event\":");
        push_json_str(&mut out, self.event.name());
        for (field, value) in &self.fields {
            out.push(',');
            push_json_str(&mut out, field);
            out.push(':');
            push_json_str(&mut out, value);
        }
        out.push('}');
        out
    }
}
pub fn field_name(variable: &str) -> Option<String> {
    let rest = variable.strip_prefix(VARIABLE_PREFIX)?;
    Some(rest.to_ascii_lowercase().replace('_', "-"))
}
