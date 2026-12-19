# Border development

The app applies a fixed 5% optical correction to rounded corner midpoints, tapering
to zero at the straight edges. The inner outline and square-corner behavior stay
unchanged. This is not a user configuration option.

The border ring path and edge geometry (`fitted_radius`, `layout_edges`, and `build_ring`) live in
[`crates/gary-wm-macos/src/spi/borders.rs`](../crates/gary-wm-macos/src/spi/borders.rs). Property tests in
[`crates/gary-wm-macos/tests/spi.rs`](../crates/gary-wm-macos/tests/spi.rs) (`notifications_and_borders`)
verify `fitted_radius` and `layout_edges`; `scripts/check` runs them with the rest of the suite (see
[development](development.md)).

Geometry tests do not verify WindowServer compositing. For that, compare actual app windows in a VM,
recording the app commits, guest OS, display scale, configuration, screenshots, and live window state.
Include border stacking orders, focus changes, and movement and resizing during animations.
