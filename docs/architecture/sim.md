# The simulated macOS

`crates/gary-wm-core/src/sim/` is a deterministic model of the macOS APIs Gary WM calls. It
implements every tier-1 port (`Observe`), accepts every tier-2 `Request`, runs timers, and delivers
events through an explicit, schedulable outbox. Tests drive it with `Op`s and `Fault`s; Tear models
in `tools/tear-models/` explore schedules.

It is compiled only behind the `sim` crate feature, keeping test scaffolding out
of release builds.

## What it models

- **Clock.** `now: Instant` (monotonic) and `wall: WallTime`. Time advances through `Op::Advance(d)`
  or when the driver delivers a due item. `Op::Sleep(d)` advances only `wall`: monotonic uptime
  excludes sleep, so timers do not fall due during sleep. Synchronous ports return immediately;
  latency is modelled on asynchronous operations (AX answers, frame passes, window moves).
- **Displays.** Ordered by `DisplayUuid`; each has a frame, visible area, main flag, Spaces (`>= 1`),
  and current Space. Visible area reserves a menu bar on the main display, and on every display when
  "Displays have separate Spaces" is on (`dock.separate_spaces`). Disconnecting moves a display's
  Spaces to the main display and parks the display (`ParkedDisplay`); `Op::ReconnectDisplay` restores
  it under the same UUID.
- **Spaces.** Read-only `User` and `Fullscreen` kinds (`System` is in the port). `Op::Fullscreen`
  moves a window into or out of a native fullscreen Space on its display, emitting `SpaceChange` and
  `ActiveSpaceChanged` so Gary WM suspends tiling, switching, and parking on that display while the
  fullscreen Space is active. Native Space creation, destruction, and Dock-swipe switching are not
  used by Gary WM.
- **Apps.** pid, bundle id, name, launched date, hidden, alive, frontmost, and per-app AX fault
  behaviour (latency, hang, dies on next call, refuses resize, grid, empty `AXWindows`). Gary WM
  itself is registered as `(OWN_PID, "com.sndrgrdn.gary-wm", "Gary WM")` and owns the border edge
  windows.
- **Windows.** id, owner pid, level, frame, minimum size, Space, ordered in, document, visible,
  minimized, fullscreen (its own Space), tab group (co-framed windows where only the front tab is
  ordered in), corner radius, and AX subrole/resizable attributes. A minimized window reads as on no
  Space. Leaving a Space emits `WindowDestroy` on the old Space and `WindowCreate` on the new one.
- **SkyLight notifications.** Models all 15 `SkyKind` variants (`events.md`). Per-window kinds arrive
  only for windows in the last `Effect::WatchWindows` set; others are logged as `Unwatched`.
- **Power, lock & hardening probes.** `World` exposes `displays_asleep: bool` (default `false`),
  `displays_empty: bool` (default `false`, making `Displays::displays()` return an empty list),
  `screen_locked: bool` (default `false`, driving startup `Settings::is_screen_locked`),
  `reduce_motion: bool` (default `false`, driving `Settings::reduce_motion`),
  `ax_canary: bool` (default `true`, gated on `trusted`), `inaccessible_windows: BTreeSet<WindowId>`
  (hiding listed windows from `window_ids()` and `window()`), `sticky_windows: BTreeSet<WindowId>`,
  `minimize_disabled: BTreeSet<WindowId>`, `non_rescuable_modals: BTreeSet<WindowId>`,
  `desktop_windows: BTreeMap<DisplayUuid, Vec<WindowId>>`, `fail_next_file_write: bool`, plus helpers
  for Show Desktop (`set_show_desktop`), secondary native User Spaces (`add_user_space`,
  `switch_native_space`), display resize/DPI changes (`resize_display`, `set_display_backing_scale`),
  and raw window frames (`set_window_frame_raw`).
- **Accessibility reach.** Elements resolve afresh only on shown Spaces of apps listing their windows;
  once resolved, the element stays cached per `(pid, window)` until close, exit, or
  `Forget`/`ForgetWindow`. Requests to a hung app serialize and answer `Timeout` after 1 s each.
- **Focus.** Frontmost app and key window; focusing across Spaces switches when auto-swoosh is
  enabled, or activates only the app otherwise.
- **Mission Control.** A `WindowManager`-owned window at level 19, display-sized, ordered in while
  open and ordered out when closed.
- **Input.** Cursor position, left button state, and the eight `InputCounters`.
- **The Dock.** Tracked by `dock_pid`.
- **Borders & placeholders.** `borders` maps each `BorderHandle` to `(WindowId, Option<f64>)` (hidden
  when `None`, shown with width when `Some(width)`). `Hide` clears visibility, `Draw`/`Restyle`/`Place` show or update it,
  `Follow` updates shown width, and `Destroy` removes it. `border_requests: Vec<BorderRequest>` records
  every emitted border request for Tear models, and `placeholders: PlaceholderView` tracks the latest
  drag placeholder overlay state.
- **Files.** In-memory `BTreeMap<String, Vec<u8>>` holding config, `palette.toml`, `theme.json`,
  journal, and minimums files.
- **Shell platform simulation** (`sim/io.rs`). `launch_info()` loads config (`/Users/sim/.config/gary/wm.toml`
  and socket `/tmp/sim/gary-wm.sock`), `Op::WriteConfig` triggers watcher reloads, and
  `Effect::FrameGate` permits are enforced before simulated writes.
- **Frame passes** follow `gary-wm-frames` results: target = requested frame grown to minimum size;
  `Skipped` when already settled, stale permit, or gone; `Written` when within 2 points; `Retried`
  otherwise; slow/hung apps finish asynchronously and emit `FrameProgress` / `FramePass`. Both tiled
  layout passes and off-screen parking/restore passes flow through `FramePass`.

## The display link (`sim::Driver`)

`Effect::DisplayLink(Start)` starts a 60 Hz frame cadence in `Driver::deliver`: while active and no
earlier outbox item is due, `deliver` advances the clock to `last + DISPLAY_FRAME` (16.67 ms) and
steps `Wm` with `Event::DisplayFrame`. `Stop` / `Drop` halts frame ticks.

## Delivery

Every asynchronous result or delayed macOS transition becomes a `Pending { seq, due, lane, event }` in
the outbox:

- **Lanes** are FIFO: `WindowServer`, `Workspace`, `App(pid)`, `Space`, `Frames`, `Input`; while
  `Timers`, `World`, and `Misc` are ordered by `(due, seq)`.
- A lane head is **ready** when `due <= now`.
- **Timers after ready inputs**: a `Timers` head yields to earlier-queued ready heads on other
  lanes, so zero-delay timers run after already-queued inputs.
- **Scheduler**: `Fifo`, `Seeded(SplitMix64)`, or `Scripted { choices, used }`.

## Faults

Fault injection covers unresponsive/slow/dying apps (`AppAx`), resize refusals (`RefusesResize`),
minimum window sizes (`MinimumSize`), display read failures (`DisplaysUnreadable` /
`DisplaysReadable`), dropped notifications (`DropNextNotification`), disabled WindowServer event
streams (`NoWindowServerEvents`), and window ID reuse (`ReuseNextWindowId`). Native Space switch
and move faults were removed with native Space orchestration.

## Trace

`Vec<TraceEntry { at: Instant, kind: TraceKind }>` records ops, requests, deliveries, world arrivals,
unwatched events, and dropped notifications. Identical initial state, ops, and schedule always
produce identical traces.

## Invariants

- **`World::check_invariants`:** every display has a Space and valid current Space; every Space has
  an owning display; every window references a valid Space (when set) and live app; window ids are
  unique; frontmost app is alive with a valid key window; Dock pid matches the Dock app; Mission
  Control window belongs to `WindowManager` and border edge windows belong to Gary WM; lane `seq`
  strictly increases; trace timestamps never decrease; minimized or hidden windows are not ordered in.
- **Full-system invariants at quiet (`Wm::check_invariants` + `sim` checks):** normal non-floating
  visible windows sit inside their display tiling area (respecting app refusals) without overlap
  except for tabs or accordion layout; hidden virtual workspace windows sit at valid parked frames
  per `parking::is_parked_at` with borders hidden; core focus agrees with OS focus; no live visible
  window is silently dropped; disable/quit unparks parked windows and restores original frames via
  the journal; workspace numbers stay contiguous and stable across switches; hooks fire cleanly once
  per change.

## Driving and test suites

`sim::Driver` wraps `Wm` + `World` (`Driver::new`, `launch`, `command`, `input`, `deliver`, `run`)
for tests across `crates/gary-wm-core/tests/all/` and Tear models in `tools/tear-models/`:
- `virtual_workspaces.rs` (unit tests for `VirtualWorkspaces`)
- `parking.rs` (unit tests for off-screen parking planning and `ParkTable`)
- `wm_scenarios.rs` (end-to-end `Driver` scenarios, show-before-hide parking, fight-back re-homing,
  native fullscreen suspension, fault injection, and recovery)
- `events_and_theme.rs` (theme resolution, `subscribe`, and `trigger` chain bounds)
- `phase4_power_wiring.rs` (sleep/lock suspension, cover clearing, 2-match + `ax_canary` wake
  settling, drifted parked-window reassertion, 30 s wake/wall-gap retirement grace, and `LogoutGuard`
  3-app journal freeze + user-command reset / window expiry)
- `hardening_wave_b.rs` (Finder desktop-role focus handoff, `same_app` focus flag, 1500 ms sibling
  handoff guard, sticky/PiP parking exclusion, `BottomEdge` Y-clamp, fixed-Dock avoidance, `Restoring`
  1 s retry/abandonment, `max(server, known)` park width, Show Desktop layer 18 + 350 ms overview
  settle, non-primary native Space suspension, `ModalRescue` AX verification, 0-display orphan
  preservation, floating re-clamp, DPI minimums invalidation, native tab rule ordering, restart
  workspace continuity, stranded window auto-rescue, write-error tracking, differentiated restore
  timeouts, startup screen-lock check, and `FramePass` metadata)
