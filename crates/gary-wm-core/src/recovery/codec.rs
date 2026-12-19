use crate::time::WallTime;
use gary_wm_config::WorkspaceNumber;
use gary_wm_types::{Rect, WindowId};
use serde_json::{Map, Number, Value};
use std::collections::BTreeMap;

pub(crate) fn parse_json(bytes: &[u8]) -> Option<Value> {
    let s = std::str::from_utf8(bytes).ok()?;
    let s = s.strip_prefix('\u{feff}').unwrap_or(s);
    if has_float_underflow(s) {
        return None;
    }
    serde_json::from_str(s).ok()
}

fn has_float_underflow(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = 0;
    while let Some(&c) = b.get(i) {
        match c {
            b'"' => {
                i += 1;
                while let Some(&ch) = b.get(i) {
                    if ch == b'\\' {
                        i = i.saturating_add(2);
                    } else if ch == b'"' {
                        i += 1;
                        break;
                    } else {
                        i += 1;
                    }
                }
            }
            b'-' | b'0'..=b'9' => {
                let start = i;
                let mut has_frac_or_exp = false;
                i += 1;
                while let Some(&ch) = b.get(i) {
                    if matches!(ch, b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-') {
                        if matches!(ch, b'.' | b'e' | b'E') {
                            has_frac_or_exp = true;
                        }
                        i += 1;
                    } else {
                        break;
                    }
                }
                if has_frac_or_exp
                    && let Some(tok) = s.get(start..i)
                    && let Ok(v) = tok.parse::<f64>()
                    && v == 0.0
                    && tok.bytes().take_while(|x| !matches!(x, b'e' | b'E')).any(|x| matches!(x, b'1'..=b'9'))
                {
                    return true;
                }
            }
            _ => i += 1,
        }
    }
    false
}

pub(crate) fn json_number(v: f64) -> Option<Number> {
    if !v.is_finite() {
        return None;
    }
    let v = if v == 0.0 { 0.0 } else { v };
    #[expect(clippy::cast_possible_truncation, reason = "whole and within exact f64 integer range")]
    if v.fract() == 0.0 && v.abs() < 9_007_199_254_740_992.0 {
        return Some(Number::from(v as i64));
    }
    Number::from_f64(v)
}

pub(crate) fn json_as_f64(v: &Value) -> Option<f64> {
    v.as_f64().filter(|x| x.is_finite())
}

pub(crate) fn json_as_integer(v: &Value) -> Option<i128> {
    let n = v.as_number()?;
    if let Some(i) = n.as_i64() {
        return Some(i128::from(i));
    }
    if let Some(u) = n.as_u64() {
        return Some(i128::from(u));
    }
    let f = n.as_f64()?;
    #[expect(clippy::cast_possible_truncation, reason = "whole and below 2^64")]
    (f.is_finite() && f.fract() == 0.0 && f.abs() < 1.8446744073709552e19).then_some(f as i128)
}

pub(crate) fn push_json_str(out: &mut String, text: &str) {
    if let Ok(encoded) = serde_json::to_string(text) {
        out.push_str(&encoded);
    }
}

const REF_1970: f64 = 978_307_200.0;

#[derive(Debug, Clone, Copy, PartialEq, PartialOrd)]
pub struct JournalDate(f64);

impl JournalDate {
    pub const DISTANT_PAST: Self = Self(-63_114_076_800.0);
    pub fn from_wall(wall: WallTime) -> Self {
        let m = wall.as_micros();
        #[expect(clippy::cast_precision_loss, reason = "matches reference date conversion")]
        Self((m.div_euclid(1_000_000) as f64 - REF_1970) + 1.0e-6 * m.rem_euclid(1_000_000) as f64)
    }
    pub fn from_since_1970(seconds: f64) -> Self {
        Self(seconds - REF_1970)
    }
    pub fn since_1970(self) -> f64 {
        self.0 + REF_1970
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub id: u32,
    pub pid: i32,
    pub bundle_id: Option<String>,
    pub first_seen: JournalDate,
    pub frame: Rect,
    pub workspace: Option<WorkspaceNumber>,
}

impl Entry {
    pub const fn window(&self) -> Option<WindowId> {
        WindowId::new(self.id)
    }
    pub(super) fn identity(&self) -> (u32, i32, JournalDate) {
        (self.id, self.pid, self.first_seen)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct JournalFile {
    pub pid: i32,
    pub launched: JournalDate,
    pub boot_session_uuid: Option<String>,
    pub active_workspaces: BTreeMap<String, WorkspaceNumber>,
    pub windows: Vec<Entry>,
}

/// Returns whether a saved journal's `boot_session_uuid` is compatible with the
/// current boot session. Missing UUIDs (legacy journals or unavailable sysctl)
/// are accepted; mismatched non-empty UUIDs are rejected as stale across reboot.
#[must_use]
pub fn boot_session_matches(saved: Option<&str>, current: Option<&str>) -> bool {
    match (saved, current) {
        (Some(s), Some(c)) => s == c,
        _ => true,
    }
}

/// Computes the quarantine path (`journal.corrupt.json` in the same directory)
/// for a corrupt recovery journal file.
#[must_use]
pub fn corrupt_journal_path(journal_path: &str) -> String {
    match journal_path.rsplit_once('/') {
        Some(("", _)) => "/journal.corrupt.json".into(),
        Some((dir, _)) => format!("{dir}/journal.corrupt.json"),
        None => "journal.corrupt.json".into(),
    }
}

fn decode_entry(j: &Value) -> Option<Entry> {
    let obj = j.as_object()?;
    let pair = |v: &Value| v.as_array().and_then(|a| Some((json_as_f64(a.first()?)?, json_as_f64(a.get(1)?)?)));
    let bundle_id = match obj.get("bundleID") {
        None | Some(Value::Null) => None,
        Some(Value::String(b)) => Some(b.clone()),
        Some(_) => return None,
    };
    let f = obj.get("frame")?.as_array()?;
    let ((x, y), (w, h)) = (pair(f.first()?)?, pair(f.get(1)?)?);
    let workspace = match obj.get("workspace") {
        None | Some(Value::Null) => None,
        Some(v) => Some(u64::try_from(json_as_integer(v)?).ok().and_then(WorkspaceNumber::new)?),
    };
    Some(Entry {
        id: u32::try_from(json_as_integer(obj.get("id")?)?).ok()?,
        pid: i32::try_from(json_as_integer(obj.get("pid")?)?).ok()?,
        bundle_id,
        first_seen: JournalDate::from_since_1970(json_as_f64(obj.get("firstSeen")?)?),
        frame: Rect::new(x, y, w, h),
        workspace,
    })
}

pub fn encode_journal(j: &JournalFile) -> Option<Vec<u8>> {
    let mut root = Map::new();
    if !j.active_workspaces.is_empty() {
        let active: Map<String, Value> =
            j.active_workspaces.iter().map(|(disp, ws)| (disp.clone(), Value::from(ws.get()))).collect();
        root.insert("activeWorkspaces".into(), Value::Object(active));
    }
    if let Some(boot) = &j.boot_session_uuid {
        root.insert("bootSessionUUID".into(), Value::String(boot.clone()));
    }
    root.insert("launched".into(), Value::Number(json_number(j.launched.since_1970())?));
    root.insert("pid".into(), Value::from(j.pid));
    let mut windows = Vec::with_capacity(j.windows.len());
    for e in &j.windows {
        let mut entry = Map::new();
        if let Some(b) = &e.bundle_id {
            entry.insert("bundleID".into(), Value::String(b.clone()));
        }
        entry.insert("firstSeen".into(), Value::Number(json_number(e.first_seen.since_1970())?));
        let origin = Value::Array(vec![
            Value::Number(json_number(e.frame.origin.x)?),
            Value::Number(json_number(e.frame.origin.y)?),
        ]);
        let size = Value::Array(vec![
            Value::Number(json_number(e.frame.size.width)?),
            Value::Number(json_number(e.frame.size.height)?),
        ]);
        entry.insert("frame".into(), Value::Array(vec![origin, size]));
        entry.insert("id".into(), Value::from(e.id));
        entry.insert("pid".into(), Value::from(e.pid));
        if let Some(ws) = e.workspace {
            entry.insert("workspace".into(), Value::from(ws.get()));
        }
        windows.push(Value::Object(entry));
    }
    root.insert("windows".into(), Value::Array(windows));
    serde_json::to_vec(&Value::Object(root)).ok()
}

pub fn decode_journal(bytes: &[u8]) -> Option<JournalFile> {
    let json = parse_json(bytes)?;
    let obj = json.as_object()?;
    let pid = i32::try_from(json_as_integer(obj.get("pid")?)?).ok()?;
    let launched = JournalDate::from_since_1970(json_as_f64(obj.get("launched")?)?);
    let boot_session_uuid = match obj.get("bootSessionUUID") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => return None,
    };
    let active_workspaces = match obj.get("activeWorkspaces") {
        None | Some(Value::Null) => BTreeMap::new(),
        Some(Value::Object(members)) => {
            let mut map = BTreeMap::new();
            for (disp, v) in members {
                let ws = u64::try_from(json_as_integer(v)?).ok().and_then(WorkspaceNumber::new)?;
                map.insert(disp.clone(), ws);
            }
            map
        }
        Some(_) => return None,
    };
    let windows = obj.get("windows")?.as_array()?.iter().map(decode_entry).collect::<Option<Vec<_>>>()?;
    Some(JournalFile { pid, launched, boot_session_uuid, active_workspaces, windows })
}

fn find_key_value_slice<'a>(bytes: &'a [u8], key: &str) -> Option<&'a [u8]> {
    let needle = format!("\"{key}\"");
    let needle_bytes = needle.as_bytes();
    let pos = bytes.windows(needle_bytes.len()).position(|w| w == needle_bytes)?;
    let mut i = pos + needle_bytes.len();
    while matches!(bytes.get(i), Some(b' ' | b'\t' | b'\n' | b'\r')) {
        i += 1;
    }
    if bytes.get(i) != Some(&b':') {
        return None;
    }
    i += 1;
    while matches!(bytes.get(i), Some(b' ' | b'\t' | b'\n' | b'\r')) {
        i += 1;
    }
    bytes.get(i..)
}

fn extract_header_value(bytes: &[u8], key: &str) -> Option<Value> {
    let rest = find_key_value_slice(bytes, key)?;
    let first = *rest.first()?;
    if first == b'"' {
        let mut i = 1;
        let mut escaped = false;
        while let Some(&b) = rest.get(i) {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                return parse_json(rest.get(..=i)?);
            }
            i += 1;
        }
        None
    } else {
        let end = rest
            .iter()
            .position(|b| matches!(b, b',' | b'}' | b']' | b' ' | b'\t' | b'\n' | b'\r'))
            .unwrap_or(rest.len());
        parse_json(rest.get(..end)?)
    }
}

fn salvage_header(
    pid: Option<&Value>,
    launched: Option<&Value>,
    boot: Option<&Value>,
) -> (i32, JournalDate, Option<String>) {
    let pid = pid.and_then(json_as_integer).and_then(|v| i32::try_from(v).ok()).unwrap_or(0);
    let launched = launched.and_then(json_as_f64).map_or(JournalDate::DISTANT_PAST, JournalDate::from_since_1970);
    let boot_session_uuid = match boot {
        Some(Value::String(s)) => Some(s.clone()),
        _ => None,
    };
    (pid, launched, boot_session_uuid)
}

/// Attempts entry-by-entry salvage from a corrupt recovery journal that failed
/// full [`decode_journal`] parsing. Preserves every valid window entry from the
/// `"windows"` array and header metadata when recoverable; returns `None` if no
/// valid entries can be recovered.
#[must_use]
pub fn salvage_journal(bytes: &[u8]) -> Option<JournalFile> {
    if let Some(json) = parse_json(bytes) {
        let (pid, launched, boot_session_uuid) =
            salvage_header(json.get("pid"), json.get("launched"), json.get("bootSessionUUID"));
        let mut active_workspaces = BTreeMap::new();
        if let Some(Value::Object(members)) = json.get("activeWorkspaces") {
            for (disp, v) in members {
                if let Some(ws) = json_as_integer(v).and_then(|n| u64::try_from(n).ok()).and_then(WorkspaceNumber::new)
                {
                    active_workspaces.insert(disp.clone(), ws);
                }
            }
        }
        let windows: Vec<Entry> = json.get("windows")?.as_array()?.iter().filter_map(decode_entry).collect();
        return (!windows.is_empty()).then_some(JournalFile {
            pid,
            launched,
            boot_session_uuid,
            active_workspaces,
            windows,
        });
    }

    let raw = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    let windows_rest = find_key_value_slice(raw, "windows")?;
    let array_start = windows_rest.iter().position(|&b| b == b'[')?;
    let header_len = raw.len().saturating_sub(windows_rest.len());
    let header = raw.get(..header_len).unwrap_or_default();
    let pid_v = extract_header_value(header, "pid");
    let launched_v = extract_header_value(header, "launched");
    let boot_v = extract_header_value(header, "bootSessionUUID");
    let (pid, launched, boot_session_uuid) = salvage_header(pid_v.as_ref(), launched_v.as_ref(), boot_v.as_ref());

    let body = windows_rest.get(array_start + 1..)?;
    let mut windows = Vec::new();
    let mut obj_start: Option<usize> = None;
    let mut in_str = false;
    let mut escaped = false;
    for (i, &b) in body.iter().enumerate() {
        if in_str {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_str = false;
            }
            continue;
        }
        match b {
            b'"' => in_str = true,
            b'{' => obj_start = Some(i),
            b'}' => {
                if let Some(start) = obj_start.take()
                    && let Some(slice) = body.get(start..=i)
                    && let Some(entry) = parse_json(slice).and_then(|v| decode_entry(&v))
                {
                    windows.push(entry);
                }
            }
            _ => {}
        }
    }
    (!windows.is_empty()).then_some(JournalFile {
        pid,
        launched,
        boot_session_uuid,
        active_workspaces: BTreeMap::new(),
        windows,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_json_preserves_bom_underflow_and_whole_float_integer_semantics() {
        let bom_json = b"\xEF\xBB\xBF{\"a\":42.0,\"b\":42.5}";
        let parsed = parse_json(bom_json).expect("BOM JSON parses");
        assert_eq!(json_as_integer(parsed.get("a").unwrap()), Some(42));
        assert_eq!(json_as_integer(parsed.get("b").unwrap()), None);

        assert_eq!(parse_json(b"{\"x\":1e-400}"), None);
        let fixed_underflow = format!("{{\"x\":0.{}1}}", "0".repeat(350));
        assert_eq!(parse_json(fixed_underflow.as_bytes()), None);
        assert!(parse_json(b"{\"x\":\"1e-400\"}").is_some());

        let j = JournalFile {
            pid: 7,
            launched: JournalDate::from_since_1970(1_700_000_000.0),
            boot_session_uuid: Some("BOOT-1".into()),
            active_workspaces: BTreeMap::new(),
            windows: vec![Entry {
                id: 1,
                pid: 2,
                bundle_id: Some("com.example.a".into()),
                first_seen: JournalDate::from_since_1970(1_700_000_000.0),
                frame: Rect::new(0.0, 0.0, 400.0, 300.0),
                workspace: WorkspaceNumber::new(1),
            }],
        };
        let bytes = encode_journal(&j).expect("compact journal encodes");
        assert!(!bytes.contains(&b'\n'), "journal writes must be compact JSON");
        assert_eq!(decode_journal(&bytes), Some(j));
    }
}
