# Changelog

## Unreleased

## 0.1.0

### Added

- Virtual workspaces with off-screen corner parking, pooled corner covers, and a crash-safe recovery journal.
- 120 Hz ProMotion animations and GPU-composited 3-finger or 4-finger trackpad swipe transitions (`[swipe] animate = true`) with ScreenCaptureKit snapshots and hidden pre-commit.
- Dwindle tiled and accordion layouts with GPU `CALayer` drag drop placeholders, per-app frame-write queues, hang backoff, and learned minimum sizes.
- GPU-composited continuous rounded focus borders (`BorderPanel`), `[themes.<name>]` appearance presets, live `~/.config/gary/palette.toml` colors, and system accent tracking.
- Live per-display bar inset coordination via `~/.config/gary/insets.json`.
- Zero-polling `gary-wm subscribe workspaces` snapshot stream, hook event streams, `[triggers]` automation, and `gary-wm doctor` diagnostics.
- Single macOS OS/FFI/AppKit/SkyLight boundary (`gary-wm-macos`) and deterministic explicit state machines (`gary-wm-core`) verified by 18 Tear property and state-machine models.
