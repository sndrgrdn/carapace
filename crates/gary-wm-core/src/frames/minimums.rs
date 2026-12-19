use crate::recovery::{json_as_f64, json_number, parse_json};
use gary_wm_types::Size;
use serde_json::{Map, Value};
use std::collections::BTreeMap;

pub(super) fn encode_minimums(apps: &BTreeMap<String, Size>) -> Option<Vec<u8>> {
    let mut map = Map::with_capacity(apps.len());
    for (app, s) in apps {
        let w = Value::Number(json_number(s.width)?);
        let h = Value::Number(json_number(s.height)?);
        map.insert(app.clone(), Value::Array(vec![w, h]));
    }
    serde_json::to_vec(&Value::Object(map)).ok()
}

pub(super) fn decode_minimums(bytes: &[u8]) -> BTreeMap<String, Size> {
    let Some(Value::Object(members)) = parse_json(bytes) else { return BTreeMap::new() };
    let mut apps = BTreeMap::new();
    for (app, v) in members {
        let Some(nums) = v.as_array().and_then(|a| a.iter().map(json_as_f64).collect::<Option<Vec<_>>>()) else {
            continue;
        };
        if let [w, h] = nums.as_slice()
            && (0.0..=gary_wm_layout::MAX_POINTS).contains(w)
            && (0.0..=gary_wm_layout::MAX_POINTS).contains(h)
        {
            apps.insert(app, Size::new(*w, *h));
        }
    }
    apps
}
