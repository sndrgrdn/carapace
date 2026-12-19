# Changelog

## Unreleased

### Added

- Virtual workspaces with off-screen corner parking, corner covers, and pre-park recovery journal.
- 120fps GPU-composited 3-finger trackpad swipe workspace transitions (`[swipe] animate = true`) with ScreenCaptureKit snapshots and hidden pre-commit.
- Tiled and accordion layouts with spring-animated frame writes, per-app queues, hang-backoff protection, and learned minimum sizes.
- Focus borders with optical rounded-corner thickening, `[themes.<name>]` presets, and system accent colors.
- `gary-wm subscribe` event streaming, `[triggers]` automation, and `gary-wm doctor` diagnostics.
- Single macOS OS/FFI/AppKit/SkyLight boundary (`gary-wm-macos`) and pure explicit state machines (`gary-wm-core`) verified with Tear property models.
