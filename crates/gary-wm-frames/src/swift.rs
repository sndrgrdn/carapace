use gary_wm_types::Rect;

#[must_use]
pub(crate) fn max(x: f64, y: f64) -> f64 {
    if y >= x { y } else { x }
}
#[must_use]
pub fn describe(value: f64) -> String {
    gary_wm_types::swift::describe(value)
}
#[must_use]
pub fn describe_rect(rect: Rect) -> String {
    gary_wm_types::swift::describe_rect(rect)
}
