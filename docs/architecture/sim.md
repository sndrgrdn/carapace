# The simulated macOS

`crates/gary-wm-core/src/sim/` (`mod.rs`, `io.rs`, `driver.rs`) is a deterministic model of the
macOS APIs Gary WM calls. It implements every tier-1 port (`Observe`), accepts every tier-2
`Request`, runs timers, and delivers events through an explicit outbox. Tests drive it with `Op`
and `Fault` values through `sim::Driver`; Tear models in `tools/tear-models/` explore schedules.

It is compiled only behind the `sim` crate feature, keeping test code out of release builds.

## What it models

- **Clock.** `now: Instant` (monotonic) and `wall: WallTime`. Time advances through `Op::Advance(d)`
  or when `Driver::deliver` advances to the next due item. Synchronous ports return immediately;
  latency is modelled on asynchronous operations (AX answers, frame passes, window moves).
- **Displays.** Ordered by `DisplayUuid`; each has a frame, visible area, main flag, Spaces (`>= 1`),
  current Space, and `backing_scale`. Visible area reserves a menu bar on the main display, and on
  every display when "Displays have separate Spaces" is on (`dock.separate_spaces`). Disconnecting a
  display moves its Spaces to the main display and emits `ScreenParametersChanged`.
- **Spaces.** Read-only `User` and `Fullscreen` kinds (`System` is in the port). `Op::Fullscreen`
  moves a window into or out of a native fullscreen Space on its display, emitting `SpaceChange` and
  `ActiveSpaceChanged` so Gary WM suspends tiling, switching, and parking on that display while the
  fullscreen Space is active.
- **Apps.** pid, bundle id, name, launched date, hidden, frontmost, and per-app AX fault behaviour
  (`AxMode::{Responsive, TimesOut, Hangs, DiesOnNextCall}`). Gary WM itself is registered as
  `(OWN_PID, "com.sndrgrdn.gary-wm", "Gary WM")` and owns border panel windows.
- **Windows.** id, owner pid, level, frame, minimum size, `refuses_resize`, Space, visible,
  minimized, `alpha` (updated via `Op::SetWindowAlpha` or `set_window_alpha` for `CloseWatch`), and
  AX subrole overrides (`subrole_overrides`). Leaving a Space emits `WindowDestroy` on the old Space
  and `WindowCreate` on the new one.
- **SkyLight notifications.** Models all 15 `SkyKind` variants (`events.md`). Per-window kinds arrive
  only for windows in the last `Effect::WatchWindows` set.
- **Power, lock, and hardening probes.** `World` exposes `displays_asleep`, `displays_empty`,
  `screen_locked`, `reduce_motion`, `ax_canary`, `inaccessible_windows`, `sticky_windows`,
  `minimize_disabled`, `non_rescuable_modals`, `subrole_overrides`, `desktop_windows`,
  `fail_next_file_write`, `Op::GrantScreenCapture` (driving `Settings::screen_capture_authorized`),
  plus helpers for Show Desktop (`set_show_desktop`), secondary native User Spaces (`add_user_space`,
  `switch_native_space`), display resize and DPI changes (`resize_display`,
  `set_display_backing_scale`), and raw window frames (`set_window_frame_raw`).
- **Focus.** Frontmost app and key window; focusing across Spaces switches when auto-swoosh is
  enabled, or activates only the app otherwise.
- **Mission Control.** A `WindowManager`-owned window at level 19, display-sized, ordered in while
  open (`Op::MissionControl(true)`) and ordered out when closed.
- **Input.** Cursor position, left button state, and `InputCounters`.
- **The Dock.** Tracked by `dock_pid` (with `Fault::RestartDock`).
- **Borders and placeholders.** `borders` maps each `BorderHandle` to `(WindowId, Option<f64>)` (hidden
  when `None`, shown with width when `Some(width)`). `Hide` clears visibility, `Draw`, `Restyle`, and
  `Place` show or update it, `Follow` updates shown width, and `Destroy` removes it.
  `border_requests: Vec<BorderRequest>` records every emitted border request for tests and Tear
  models, and `placeholders: PlaceholderView` tracks the latest drag placeholder overlay state.
- **Files.** In-memory `BTreeMap<String, Vec<u8>>` holding config, `palette.toml`, `theme.json`,
  journal, and minimums files.
- **Shell platform simulation** (`sim/io.rs`). `launch_info()` loads config (`/Users/sim/.config/gary/wm.toml`
  and socket `/tmp/sim/gary-wm.sock`), `Op::WriteConfig` triggers watcher reloads, and
  `Effect::FrameGate` permits are enforced before simulated writes.
- **Frame passes** follow `gary-wm-frames` results: target is the requested frame grown to minimum
  size; `Skipped` when already settled, stale permit, or gone; `Written` when within 2 points;
  `Retried` otherwise. Slow or hung apps finish asynchronously and emit `FrameProgress` and
  `FramePass`. Both tiled layout passes and off-screen parking and restore passes flow through
  `FramePass`.

## The display link (`sim::Driver`, `sim/driver.rs`)

`Effect::DisplayLink(Start)` starts `SimLink` at a 60 Hz frame cadence in `Driver::deliver`: while
active and no earlier outbox item is due, `deliver` advances the clock to `last + DISPLAY_FRAME`
(16.67 ms) and steps `Wm` with `Event::DisplayFrame`. `Stop` or `Drop` halts frame ticks.

## Delivery

Every asynchronous result or delayed macOS transition becomes an `OutboxEntry { seq, due, is_timer, item }`
in `World::outbox`. `World::deliver_next` picks the ready entry (`due <= now`) with the smallest
`(is_timer, due, seq)` key, so non-timer inputs run ahead of timers due at the same timestamp and
zero-delay timers run after already-queued inputs.

## Faults

`Fault` covers unresponsive, slow, or dying apps (`AppAx`), resize refusals (`RefusesResize`),
minimum window sizes (`MinimumSize`), dropped notifications (`DropNextNotification`), Dock restarts
(`RestartDock`), disabled WindowServer event streams (`NoWindowServerEvents`), and coalesced
appearance samples (`CoalesceNextAppearance`).

## Driving and test suites

`sim::Driver` (`sim/driver.rs`) wraps `Wm` and `World` (`Driver::new`, `launch`, `command`, `input`,
`deliver`, `run`) for tests across `crates/gary-wm-core/tests/all/` and Tear models in
`tools/tear-models/`:
- `virtual_workspaces.rs` and `virtual_ws_regressions.rs` (unit and regression tests for `VirtualWorkspaces`)
- `parking.rs` (unit tests for off-screen parking planning and `ParkTable`)
- `power.rs` (unit tests for `SleepWake` and `LogoutGuard`)
- `wm_scenarios.rs` (end-to-end `Driver` scenarios, show-before-hide parking, fight-back re-homing,
  native fullscreen suspension, fault injection, and recovery)
- `events_and_theme.rs` (theme resolution, `gary:<key>` live palette overrides, `subscribe`, and
  `trigger` chain bounds)
- `phase2_3_wiring.rs` (multi-machine wiring and command flows)
- `phase4_power_wiring.rs` (sleep and lock suspension, cover clearing, 2-match plus `ax_canary` wake
  settling, drifted parked-window reassertion, 30 s wake and wall-gap retirement grace, and
  `LogoutGuard` 3-app journal freeze with user-command reset and window expiry)
- `hardening_wave_b.rs` and `hardening_wave_b_regressions.rs` (desktop-role focus handoff,
  `same_app` focus flag, sibling handoff guard, sticky and PiP parking exclusion, `BottomEdge`
  Y-clamp, fixed-Dock avoidance, `Restoring` 1 s retry and abandonment, Show Desktop layer 18 and
  350 ms overview settle, non-primary native Space suspension, `ModalRescue` AX verification,
  0-display orphan preservation, floating re-clamp, DPI minimums invalidation, native tab rule
  ordering, restart workspace continuity, stranded window auto-rescue, write-error tracking,
  differentiated restore timeouts, and startup screen-lock check)
- `wave3a_regressions.rs` (regression coverage for Wave 3A state-machine, border, monotonic-clock,
  tab-hold, and invariant fixes)
