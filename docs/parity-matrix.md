# Gary WM -> Blood 1-to-1 Parity Matrix

Source of truth: `/Users/sander/Developer/gary-wm` (read-only Rust oracle, 10 crates, ~68.6k LOC, 281 `#[test]` cases + TEAR models).
Target: `/Users/sander/Developer/gary-wm-blood` (idiomatic Blood 0.0.21 port).

Every feature below is checkable (`[ ]` -> `[x]`) during per-package audits by `@feature-checker`. No silent stubs, no dropped edge cases, no hallucinated features.

---

## Summary Feature Counts by Subsystem

| # | Crate / Subsystem | Checkable Items | Oracle `#[test]` Count |
|---|---|---:|---:|
| 1 | `gary-wm-types` | 24 | 1 |
| 2 | `gary-wm-layout` | 48 | 12 |
| 3 | `gary-wm-frames` | 42 | 17 |
| 4 | `gary-wm-config` | 64 | 9 |
| 5 | `gary-wm-commands` | 46 | 2 |
| 6 | `gary-wm-socket` | 28 | 11 |
| 7 | `gary-wm-core` (M0-M35) | 108 | 152 |
| 8 | `gary-wm-macos` | 54 | 29 |
| 9 | `gary-wm` (daemon/app, doctor, recover) | 42 | 39 |
| 10 | `gary-wm-cli` | 24 | 9 |
| **Total** | **10 Crates** | **480** | **281** |

---

## 1. `gary-wm-types` (24 items)

### 1.1 Strongly-Typed Positive Non-Zero IDs
- [x] `T-01` `WindowId`: wraps strictly positive `u32` (`new(raw: u32) -> Option<Self>`, `get() -> u32`, `raw(Option<Self>) -> u32` returning `0` for `None`, `MIN = 1`, `MAX = u32::MAX`).
- [x] `T-02` `SpaceId`: wraps strictly positive `u64` (`new(raw: u64) -> Option<Self>`, `get() -> u64`, `raw(Option<Self>) -> u64`, `MIN = 1`, `MAX = u64::MAX`).
- [x] `T-03` `Pid`: wraps strictly positive `i32` (`new(raw: i32) -> Option<Self>` rejecting `<= 0`, `get() -> i32`, `raw(Option<Self>) -> i32`, `ONE = 1`, `MAX = i32::MAX`).

### 1.2 Domain Vocabulary Enums
- [x] `T-04` `Orientation { Horizontal, Vertical }` with `opposite(self) -> Self`.
- [x] `T-05` `ContainerOrientation { Horizontal, Vertical, Auto }` with `From<Orientation>`.
- [x] `T-06` `LayoutMode { Tiles, Accordion }`.
- [x] `T-07` `Direction { Left, Right, Up, Down }` with `ALL = [Left, Right, Up, Down]`, `orientation()`, `is_forward()` (`Right | Down`), `opposite()`.
- [x] `T-08` `Rotation { Clockwise, CounterClockwise }`.

### 1.3 Geometry (`Point`, `Size`, `Rect`)
- [x] `T-09` `Point { x: f64, y: f64 }` with `ZERO`, `new(x, y)`.
- [x] `T-10` `Size { width: f64, height: f64 }` with `ZERO`, `new(w, h)`, `grown_to(other)` using Swift-compatible `max`.
- [x] `T-11` `Rect { origin: Point, size: Size }` with `ZERO`, `NULL = (inf, inf, 0, 0)`, `new(x, y, w, h)`.
- [x] `T-12` `Rect::is_null()` (`origin.x == inf || origin.y == inf`) and `is_empty()` (`is_null() || width == 0.0 || height == 0.0`).
- [x] `T-13` `Rect::standardized()` handles negative width/height (`min_x`, `min_y`, `abs(width)`, `abs(height)`), preserving `NULL`.
- [x] `T-14` `Rect` edge accessors: `min_x`, `min_y`, `max_x`, `max_y`, `mid_x`, `mid_y`, `width` (`abs`), `height` (`abs`) with deterministic NaN/signed-zero arithmetic.
- [x] `T-15` `Rect::intersection(other)`: returns `NULL` if either is `NULL` or non-overlapping (`w < 0 || h < 0`); preserves touching zero-area intersections (`w >= 0 && h >= 0`).
- [x] `T-16` `Rect::union(other)`: `NULL` is identity.
- [x] `T-17` `Rect::inset_by(dx, dy)`: standardizes first, returns `NULL` if resulting `w < 0 || h < 0`.
- [x] `T-18` `Rect::integral()`: `floor(min_x/min_y)` and `ceil(max_x/max_y)`.
- [x] `T-19` `Rect::contains_point(p)` (`!is_empty() && min_x <= x < max_x && min_y <= y < max_y`) and `contains_rect(other)` (`other.is_null() || (!self.is_null() && ...)`).
- [x] `T-20` `Rect::is_close(other, tol)`: compares `min_x`, `max_x`, `min_y`, `max_y` within `tol`.
- [x] `T-21` `Rect` equality compares `standardized()` rects.

### 1.4 Swift-Compatible Float & Unicode Text Helpers
- [x] `T-22` `swift::max`, `swift::min`, `swift::describe(f64)` (scientific notation for `exp < -4` or `|v| > 2^53`, `-0.0`, `nan`, `inf`), `swift::describe_rect(Rect)` -> `"(x, y, w, h)"`.
- [x] `T-23` Unicode NFC normalization & grapheme segmentation: `characters`, `character_count`, `nfc`, `equal` (NFC-aware), `compare`/`less`, `has_prefix` (grapheme-level), `lowercased`, `split`, `split_whitespace`, `drop_while`, `drop_first`, `first_index`, `Key` (NFC-normalized map key preserving original spelling).
- [x] `T-24` `CharacterSet { Whitespaces, WhitespacesAndNewlines, Newlines }` and `trimming(text, set)` matching exact Unicode whitespace/newline codepoints (`\t`, ` `, `U+00A0`, `U+1680`, `U+2000..=U+200B`, `U+202F`, `U+205F`, `U+3000`; newlines `\n`, `\x0B`, `\x0C`, `\r`, `U+0085`, `U+2028`, `U+2029`).

---

## 2. `gary-wm-layout` (48 items)

### 2.1 Constants & Settings Validation
- [x] `L-01` `MAX_POINTS = 1e12`, `MIN_SHARE = 0.1`, `MINIMUM_RATIO = 0.1`, `USABLE_EXTENT = 100.0`, `RATIO_SUM_TOLERANCE = 1e-6`, `DISPLAY_SCALE = 1e6`.
- [x] `L-02` `Setting { Bounds, Gaps, AccordionPadding, FullscreenWidth, LoneWindowWidth, MinimumSize(WindowId) }` and `SettingError { NotFinite(Setting), TooLarge { setting, value }, OutOfRange { setting, value } }`.
- [x] `L-03` `WorkspaceSpec`: defaults `gaps = Gaps::ZERO`, `accordion_padding = 30.0`, `auto_orient_accordions = false`, `default_layout = LayoutMode::Tiles`.
- [x] `L-04` `tiling_area(frame, visible, dock_autohides)`: when `dock_autohides == true`, reclaims Dock space `(f.min_x(), v.min_y(), f.width(), f.max_y() - v.min_y())`; otherwise returns `v`.
- [x] `L-05` `Gaps { horizontal, vertical, top, bottom, left, right }` with `ZERO`, `all(g)`, `inner(axis)`, `inset(rect)`, `values()`.

### 2.2 Tree Model (`Node`, `Container`, `Active`, `OrientationChoice`)
- [x] `L-06` `Node { Window(WindowId), Container(Container) }` with `windows()`, `for_each_window()`, `minimum_extent(axis, gap, padding, floor, minimums)`.
- [x] `L-07` `OrientationChoice { Inherited, Chosen }` (default `Inherited`).
- [x] `L-08` `Active { Child(usize), AfterRemovedLast }` tracking active child index even when the last child was removed.
- [x] `L-09` `TreeError { RatioCount, RatioNotPositive, RatiosDoNotSumToOne, DuplicateWindow, IndexOutOfRange }`.
- [x] `L-10` `Container::new` rejects duplicate windows across the entire subtree.
- [x] `L-11` `Container::insert` rescales existing ratios by `n / (n + 1)` and inserts new child with `1 / (n + 1)`; shifts `raw_active` when `index <= raw && len > 1`.
- [x] `L-12` `Container::remove` rescales remaining ratios by `1 / (1 - removed_ratio)` (or equal share if `rest <= 0`); decrements `raw_active` when `index < raw`.
- [x] `L-13` `Container::set_ratios` enforces count, finite `> 0`, and `|sum - 1.0| <= 1e-6`.
- [x] `L-14` `Container::balance()` recursively resets every container's children to equal `1 / len` shares.
- [x] `L-15` `Container::normalize()` recursively unwraps single-child containers, removes empty child containers, flattens same-orientation (when `!= Auto`) + same-mode nested containers while multiplying ratios, preserves `OrientationChoice::Chosen` and `active` index, and renormalizes ratio sum to `1.0`. Root unwraps if `root.len() == 1` and child is `Container`.
- [x] `L-16` `Container::axis(rect)`: `Horizontal` / `Vertical` directly; `Auto` picks `Horizontal` when `width >= height`, else `Vertical`.
- [x] `L-17` `Container::most_recent_window()` follows `active_index()` down to a leaf `WindowId`.

### 2.3 Transactional Workspace Operations (`Op` / `Outcome`)
- [x] `L-18` `Focus { Nothing, Window(WindowId), Fullscreen(WindowId) }` with `window() -> Option<WindowId>`.
- [x] `L-19` Transactional semantics (`Workspace::transact`): clones state, applies mutation, commits only on `Some`, clears layout cache, asserts invariants; failed mutations leave `Workspace` untouched (`Outcome::Lost`).
- [x] `L-20` `Op::Insert(id)`: no-op if already contained; if empty, appends to root; otherwise inspects focused leaf frame aspect ratio (`width >= height` -> `Horizontal`, else `Vertical`), joins parent if parent has same axis or `len == 1` or `Accordion` (updating single-child non-`Auto` parent orientation), else splits focused leaf into a 2-child `Tiles` pair; focuses new window.
- [x] `L-21` `Op::Remove(id)`: removes leaf, normalizes tree; if removed window was focused, falls back to `most_recent_window()` or first window, or `Focus::Nothing`.
- [x] `L-22` `Op::Replace { old, new }`: replaces leaf in place (no-op if `new` already present), updates `Focus::Window`/`Focus::Fullscreen`, removes `old` from `minimum_sizes`.
- [x] `L-23` `Op::Focus(id)`: sets `Focus::Window(id)` (preserving `Fullscreen(id)` if already fullscreen on `id`) and updates `active` along the entire ancestor path.
- [x] `L-24` `Op::FocusToward { direction, wrapping }`: uses gapless `neighbor(focused, dir)` (strictly positive center-to-center distance along axis + perpendicular overlap, nearest wins); if none and `wrapping == true`, jumps to `edge_window(dir.opposite())`.
- [x] `L-25` `Op::Move(dir)`: exits fullscreen; (1) same-axis sibling is `Window` -> swap; (2) same-axis sibling is `Container` -> descend along non-matching axes via `active_index` and insert at near end; (3) matching-axis ancestor exists -> promote out before/after ancestor; (4) `root.len() > 1` and root axis differs or root is `Accordion` -> wrap root in new container along `dir.orientation()` and insert at front/back. Normalizes and keeps focus.
- [x] `L-26` `Op::Join(dir)`: exits fullscreen; finds deepest ancestor along `dir.orientation()` with a neighbor in `dir`; detaches focused window and inserts into neighbor container if neighbor's axis is `dir.orientation().opposite()`, else wraps neighbor + focused in a new pair container along `opposite()`. Normalizes and keeps focus.
- [x] `L-27` `Op::ResizeBy { delta, along }`: exits fullscreen; walks up ancestor `Tiles` containers with `len > 1` matching `along` (or first `Tiles` container if `None`); clamps new ratio between `child_floor` (`max(MINIMUM_RATIO, min_extent / avail)`) and `upper` (`max(old, 1 - MINIMUM_RATIO * (1 - old) / min_other)`); scales sibling ratios proportionally; rolls back and returns `false` if focused window's pixel frame didn't change.
- [x] `L-28` `Op::ResizeTo { id, size, edges }`: no-op if fullscreen; adjusts horizontal and vertical axes independently when `|delta| >= 0.5` by splitting ratio delta across adjacent neighbor(s) on the dragged edge(s) respecting `child_floor`.
- [x] `L-29` `Op::SetLayout { mode, orientation }`: exits fullscreen; on focused window's parent container, switching to `Accordion` when `auto_orient_accordions && choice != Chosen` sets orientation to `Auto`; explicit `orientation` marks `choice = Chosen`; normalizes.
- [x] `L-30` `Op::ToggleFullscreen`: toggles `Focus::Window(id) <-> Focus::Fullscreen(id)` without mutating the tree.
- [x] `L-31` `Op::BalanceSizes`: exits fullscreen and calls `root.balance()`.
- [x] `L-32` `Op::Swap(a, b)`: swaps two leaves in place and refreshes focus path.
- [x] `L-33` `Op::Split { target, id, side }`: exits fullscreen; detaches `id` and replaces `target` with a 2-child `Tiles` pair ordered by `side.is_forward()`; normalizes and refreshes focus.
- [x] `L-34` `Op::Flatten`: exits fullscreen; rebuilds flat root with `default_layout` and `root_orientation(default_layout, auto_orient_accordions)` preserving window order and focus.
- [x] `L-35` `Op::Rotate(rotation)`: no-op if `root.len() < 2`; exits fullscreen; recursively flips every container's resolved axis to `opposite()`, marks `Auto` containers as `Chosen`, reverses child order & mirrors `active` index when `(CW && Vertical) || (CCW && Horizontal)`; normalizes.
- [x] `L-36` `Op::SetDefaultLayout(mode)`: rebuilds tree with new `default_layout` if changed.
- [x] `L-37` Setting ops: `SetBounds`, `SetGaps`, `SetAccordionPadding`, `SetAutoOrientAccordions`, `SetFullscreenWidth`, `SetLoneWindowWidth`, `SetMinimumSizes` (all validated and cache-invalidated only when values change).

### 2.4 Layout Computation, Minimum Fitting, Stacking & Raises
- [x] `L-38` `Layout { frames: BTreeMap<WindowId, Rect>, order: Vec<WindowId>, container_rects }` with cached `layout_arc()`, `layout_arc_excluding(id)`, `tiled_layout()`.
- [x] `L-39` Water-filling `fit(sizes, minimums, total)`: iteratively pins undersized children to their minimum and redistributes remaining space proportionally among unpinned children; uses `pref` (floor = `USABLE_EXTENT = 100.0`) when `sum(pref) <= avail`, else falls back to hard `min` (floor = `0.0`).
- [x] `L-40` Whole-point pixel rounding in `push_tile_rects`: when `gap` is finite integer, chains rounded edges (`edge = (b + gap).round()`) to prevent 1-pt seams.
- [x] `L-41` Accordion geometry (`accordion_peek`, `accordion_child_rect`): peek = `min(padding, max(0, (extent - max(extent / (peeks + 1), max_min)) / peeks))` where `peeks = min(last, 2)`; active window gets full peek on both sides (or 1 side at ends), immediate neighbors offset by `2*p` on the far side, others `p` on each side.
- [x] `L-42` `visit_from_active(len, active)`: emits `order` front-to-back starting at `active`, alternating `active - d`, `active + d`.
- [x] `L-43` Narrowing (`fullscreen_width` and `lone_window_width`): fullscreen window gets `narrowed(whole, fullscreen_width)` and moves to `order[0]`; lone tiled window filling `whole` (within 1.0 pt) gets `narrowed(frame, lone_window_width.unwrap_or(fullscreen_width))` centered horizontally.
- [x] `L-44` `Layout::raises(current_z_order)`: computes minimal back-to-front raise list only for overlapping windows whose visible shared regions violate `self.order` (exact 2D rectangle subtraction `subtracting()`).
- [x] `L-45` `Layout::has_overlaps()` and `requires_pass(previous)`.

### 2.5 Layout Invariants (`check_invariants`)
- [x] `L-46` Tree invariants: no duplicate `WindowId`, finite positive ratios summing to `1.0 ± 1e-6`, `active` in range, no `AfterRemovedLast` on empty container or on focus path, no non-root empty or single-child containers.
- [x] `L-47` Focus invariants: non-empty workspace has focus; focused window exists in tree; every container along focus path has `active == toward_focus`.
- [x] `L-48` Layout invariants: `frames` and `order` match tree windows 1-to-1; fullscreen window is `order[0]`; all frames finite; when roomy (`<= DISPLAY_SCALE`, non-negative gaps/padding/frames), all frames inside `inset(bounds) ± 1.0` and non-fullscreen non-accordion frames do not overlap by `> 1.0` pt.

---

## 3. `gary-wm-frames` (42 items)

### 3.1 Write Gate & Pass Ordering (`plain.rs`)
- [x] `F-01` `WriteState { Layout, Overview, Restoration }`, `Permit(u64)`, `FrameWrites { state, generation }`: `permit()` returns `Some(Permit(gen))` in `Layout` and `Restoration`, `None` in `Overview`; `transition(to)` increments `generation` only on state change; invariant `state != Layout => generation > 0`.
- [x] `F-02` `PassId(u64)` and `LatestPasses`: `begin(ids)` mints monotonic `PassId` and records newest pass per window; `is_latest(pass, ids)` checks every window's newest `<= pass`; `forget(id)`; invariant no window has `pass > begun`.
- [x] `F-03` `FailedRestores`: tracks `BTreeMap<WindowId, WindowPosition>`, detects `moved_by_hand(id, now)`, `keep(&ids)`, `clear()`, `ids()`.
- [x] `F-04` `RestoreProblem { Closed, MovedByHand, DisplayGone, NoAnswer { seconds }, Unreadable { wanted }, WrongFrame { got, wanted } }` with `retries()` (`DisplayGone | NoAnswer`) and exact `Display` formatting.
- [x] `F-05` `FrameRecovery`: allows up to 3 re-applications (`spent < 3`) for the same finite tile rect while `!resting && eligible`; resets counter when tile changes or window rests.

### 3.2 Spring Animation (`animation.rs`)
- [x] `F-06` `MAX_SUBSTEPS = 1 << 20`, `MAX_STEP_SECS = 1.0 / 30.0`.
- [x] `F-07` `AnimationClock::advance(now, first_step)`: initializes on first finite `now`, clamps `dt` to `[0.0, MAX_STEP_SECS]`, handles `NaN`/`±inf` and non-monotonic timestamps safely.
- [x] `F-08` `Spring::new(response, damping)`: `omega = 2*pi / max(response, 0.001)`, `stiffness = omega^2`, `friction = 2 * damping * omega`; semi-implicit Euler sub-stepping with stability limit `0.5 / max(sqrt(stiffness), friction)`, snapping to target if `steps > MAX_SUBSTEPS` or fixed point reached.
- [x] `F-09` `FrameAnimation`: tracks `target`, `value: [f64; 4]`, `velocity: [f64; 4]`, `age >= 0.0`; `frame()` rounds `[x, y, w, h]`; `retarget(new)` resets `age = 0.0` only if `new != target`; `step(spring, dt, timeout)` settles when all 4 components have `|val - goal| < 0.5 && |vel| < 10.0` or `age >= timeout`, snapping to exact goal and zeroing velocity.

### 3.3 Accessibility Write Planning (`write_plan.rs`)
- [x] `F-10` Constants: `SHRINK_UNDERSHOOT = 24.0`, `BOTTOM_EDGE_UNDERSHOOT_MARGIN = 48.0`, `FRAME_NOOP_TOLERANCE = 0.5`.
- [x] `F-11` `WriteOp { Position(Point), Size(Size) }`, `ShrinkUndershoot { None, Always, BottomEdge { display_max_y, margin } }`, `WritePlanOptions { shrink_undershoot, trailing_position_on_grow }`.
- [x] `F-12` `plan_frame_write_with_options(prev, target, options)`:
  - Non-finite `target` -> `[]`.
  - Unknown/non-finite `prev` -> `[Size(first), Position(target.origin), Size(target.size)]` (undershooting height by 24 pt when `BottomEdge` and `target` within `margin` of `display_max_y`).
  - `same_origin && same_size` (within `0.5` pt) -> `[]`.
  - `same_size` -> `[Position(target.origin)]`.
  - `same_origin`: undershoot -> `[Size(first), Size(target)]`; pure grow + `trailing_position_on_grow` -> `[Size(target), Position(target)]`; else `[Size(target)]`.
  - `pure_grow` (origin changed): `[Position, Size]` (plus trailing `Position` if `trailing_position_on_grow`).
  - `pure_shrink && !do_undershoot` (origin changed): `[Size, Position]`.
  - Mixed/undershot (origin changed): `[Size(first), Position, Size(target)]`.

### 3.4 Per-PID Responsiveness & Hang Backoff (`write_plan.rs`)
- [x] `F-13` Constants: `UNANSWERED_AFTER = 350ms`, `HANG_THRESHOLD = 500ms`, `HANG_BACKOFF = 5s`, `EWMA_ALPHA = 0.25`, `EWMA_CLAMP_STEP_MS = 30.0`, `EWMA_CAP_MS = 120.0`, `SLOW_LANE_THRESHOLD_MS = 60.0`.
- [x] `F-14` `classify_ax_failure(elapsed)` -> `FastFail` (`< 350ms`) vs `Unanswered { retain_handle: true }` (`>= 350ms`).
- [x] `F-15` `PidHealth { Healthy { ewma_ms }, Backoff { until, ewma_ms } }` and `Responsiveness`: clamped EWMA update (`clamped = min(elapsed_ms, prev + 30.0, 120.0)`), enters `Backoff` for 5 s on `timed_out && elapsed >= 500ms`, exits `Backoff` on success or expired backoff without new hang, `is_slow()` when `ewma_ms >= 60.0`, `forget_pid()`, `check_invariants()` (`NonFiniteEwma`, `EwmaOutOfRange`, `BackoffBelowMinimum`).

### 3.5 Priority Dispatch & Per-PID FrameScheduler (`scheduler.rs`, `driver/`)
- [x] `F-16` `dispatch_order(pids, focus_first, slow)`: 3 tiers — `focus_first` (tier 0), non-slow PIDs ascending (tier 1), slow PIDs ascending (tier 2), deduplicated.
- [x] `F-17` `FrameJob { pid, id, frame, permit, learn_minimums, write_options }`, `Attempts { Skipped, Written, Retried }`, `FrameResult { job, target, got, attempts }` with `matched()` (`got.is_close(target, 2.0)`), `unreadable(results)`.
- [x] `F-18` `WindowIo` trait: `prepare(pid)`, `before_batch(pid)`, `after_batch(pid)`, `alive(pid)`, `read(job)`, `write(job, current) -> WriteOutcome::{Applied, Skipped}`, `step_write(job)`, `move_window(job)`.
- [x] `F-19` `Clock` trait (`SystemClock`, `ManualClock`) with `now()`, `wait_until()`, `wait_until_unless()`, `notify()`, `interrupt()`, `DEFAULT_SETTLE = 100ms`.
- [x] `F-20` `FrameScheduler`: one dedicated worker lane per PID (`gary-wm.frames.<pid>`), coalescing superseding `submit` and `step` jobs per window, supporting `submit`, `submit_with_priority`, `submit_then`, `submit_with_progress`, `step`, `forget(wid)`, `forget_pid(pid)`, `forget_minimums()`, `cancel()`, `outstanding()`, `is_quiet()`, `shutdown()`.
- [x] `F-21` `BatchState { Idle, Active }`: `before_batch` runs lazily before first actual write/step in a drain; if `before_batch` succeeds, `after_batch` is guaranteed to run in cleanup even on cancellation/poisoning.
- [x] `F-22` Animation `step` optimization: tracks `written[wid] == job.frame.size` to dispatch `move_window` (position-only) instead of `step_write`, and records `step_sizes` to avoid false minimum-size learning.
- [x] `F-23` 3-stage settle loop (`15%`, `45%`, `100%` of `settle` duration): skips already-matched windows after 2 consecutive matching reads; waits full duration for retries or windows with learned minimum history; exits early if superseded or cancelled.
- [x] `F-24` Single retry pass: if a written window is readable (`got.is_some()`) and `!matched()` and still live, retries `write(job, None)` once and settles again.
- [x] `F-25` Minimum-size learning (`Learned`): requires 2 consecutive refusals at the same dimension (within 2.0 pt) with two different requested sizes (`|a1 - a0| > 2.0`), while origin matched within 2.0 pt and `got.size` is not in `step_sizes`; gated by `job.learn_minimums`; cleared on match or `forget`/`forget_minimums`.
- [x] `F-26` `DriverPhase { Running, Poisoned, Shutdown { poisoned } }`: catches panics in I/O and callbacks (`DriverPanic { site, message }`), poisons scheduler without hanging pending `Completion` callbacks, delivers `Progress` before `Completion` strictly in order.

---

## 4. `gary-wm-config` (64 items)

### 4.1 File Locations & Default Config
- [x] `CF-01` Default config path: `~/.config/gary/wm.toml` (`default_config_path(home)`).
- [x] `CF-02` `write_default_if_missing(path)`: atomic write via `.wm.toml.gary-wm-default` + rename; does not overwrite existing files or symlinks; creates parent directories.
- [x] `CF-03` UTF-8 BOM stripping on `Config::load` and `GaryPalette::parse`.
- [x] `CF-04` Exact `default_config.toml` defaults:
  - `start-at-login = true`
  - `status-item = false`
  - `workspaces = 5` (valid `1..=10_000`)
  - `default-layout = 'tiles'` (`tiles | dwindle | accordion`)
  - `default-tiling = true`
  - `follow-app-activation = true`
  - `float-windows-without-fullscreen = true`
  - `fullscreen-width = 1.0` (valid `0.1..=1.0`)
  - `lone-window-width = None` (valid `0.1..=1.0`; fallback = `fullscreen-width`)
  - `[accordion] padding = 30` (int; negative warns with fix `"0"`), `orientation = 'auto'` (`auto | keep`)
  - `[gaps] inner = 8` (int or `{ horizontal, vertical }`), `outer = 8` (int or `{ top, bottom, left, right }`); `outer.top` also accepts `'gary-bar'`, `'gary-bar+<n>'`, `'gary-bar-<n>'`
  - `[borders] enabled = true`, `width = 4.0` (`<= 100.0`; negative warns; `nan`/`inf` warns & uses 4), `active-width = None` (`0.0..=100.0`), `active-color = '#e1e3e4'`, `inactive-color = '#494d64'`, `order = 'below'` (`below | above`), `exclude-apps = []`
  - `[animations] enabled = true`, `duration-ms = 150` (`0..=1000`)
  - `[drag] placeholders = true`
  - `[swipe] enabled = false`, `fingers = 3` (`3 | 4`), `natural = true`, `threshold = 0.08` (`0.02..=0.50`), `wrap-around = false`, `skip-empty = false`, `animate = true`
  - `[[rules]]` default: `app-id = 'com.apple.systempreferences'`, `run = 'layout floating'`
  - `[bindings]` default: 36 shipped bindings (`ctrl-left/right`, `alt-1..9`, `alt-shift-1..9`, `alt-tab`, `alt-h/j/k/l`, `alt-shift-h/j/k/l`, `alt-minus/equal`, `alt-f`, `alt-shift-f`, `alt-r`, `alt-shift-r`, `alt-comma`, `alt-slash`, `alt-shift-n`).

### 4.2 TOML Schema, Diagnostics & Removed Keys
- [x] `CF-05` Strict unknown-key rejection with exact 1-based line numbers and dotted paths (`ConfigError { path, message, line }`).
- [x] `CF-06` Warnings with optional `ConfigFix { replace, with }` (`ConfigWarning`).
- [x] `CF-07` All 19 `REMOVED_KEYS` accepted with warning instead of error:
  - Root (7): `follow-space-order`, `workspace`, `scrolling`, `master`, `focus-follows-mouse`, `modifiers`, `mode`
  - Tables (12): `display.*.fullscreen-width`, `display.*.lone-window-width`, `borders.rules`, `drag.split-trigger`, `drag.split-delay-ms`, `hooks.mode-changed`, and rule keys `rules.{app-id-regex, app-name, title, window-identifier, exclude-window-identifier, kind}` (warning skips that rule).
- [x] `CF-08` `[workspace-to-display]`: keys must parse as `1..=workspaces`; non-canonical spellings like `'01'` warn; duplicate numeric workspace keys keep the last and warn on earlier; patterns accept string or list of non-empty strings.
- [x] `CF-09` `[display.<pattern>]`: rejects empty pattern; accepts `gaps` patch; rejects legacy `workspaces` key with migration error.
- [x] `CF-10` `MonitorPattern { Main, Secondary, Name(String) }`: `Secondary` matches `count == 2 && !is_main`; `Name` matches case-insensitively with NFC normalization; `specificity()` is `-1` for `Main`/`Secondary`, grapheme count for `Name`; `Config::overrides(monitor)` sorts ascending by specificity and folds patches.
- [x] `CF-11` `WorkspacePlan::homes(displays)`: assigns each `1..=count` to first display matching any configured pattern, else main display (or first display).
- [x] `CF-12` `Config::requires_retrack(prev)`, `requires_refit(prev)`, `requires_window_update(prev)` diff predicates.

### 4.3 Key Combos, Rules, Hooks, Triggers
- [x] `CF-13` `Modifiers`: bitflags `ALT (1)`, `CTRL (2)`, `CMD (4)`, `SHIFT (8)`, aliases `HYPER (0b1111)`, `MEH (0b1011)`.
- [x] `CF-14` `Key`: all 100 macOS virtual keycodes (`a..z`, `0..9`, `section`, punctuation, `keypad-*`, navigation, `space/enter/esc/backspace/tab`, arrows, `f1..f20`) with exact hex keycodes (`0x00..0x7E`).
- [x] `CF-15` `KeyCombo::parse` & canonical `Display` order (`alt-ctrl-cmd-shift-<key>`); duplicate bindings in `[bindings]` error.
- [x] `CF-16` `WindowRule { app_id: Option<String>, run: NonEmpty<String> }`: `matches(app_id)` uses NFC equality (`None` matches every window); `run` required and non-empty.
- [x] `CF-17` `Hooks`: 7 hook lists (`startup`, `workspace-changing`, `workspace-changed`, `focus-changed`, `focused-display-changed`, `display-changed`, `theme-changed`); accepts string or list (empty list allowed).
- [x] `CF-18` `Triggers`: `TriggerName` (`[A-Za-z0-9_-]+`), `TriggerKey` (`[A-Za-z_][A-Za-z0-9_]*`), `TriggerKey::variable()` -> `GARY_WM_TRIGGER_<UPPER>`, case-insensitive duplicate key check (`same_variable`).

### 4.4 Themes & Colors
- [x] `CF-19` `Color::from_hex` accepts `#rrggbb` and `#rrggbbaa`.
- [x] `CF-20` `ColorSpec { Fixed(Color), Accent { alpha }, Gary { key: GaryKey, alpha: Option<f64> } }`: parses `#rrggbb`, `#rrggbbaa`, `accent`, `accent/<0..1>`, `gary:<key>`, `gary:<key>/<0..1>`.
- [x] `CF-21` `ThemeKey { ActiveColor, InactiveColor, Width, ActiveWidth }`, `ThemeSetting`, `ThemeTable`, `ThemeName` (rejects empty, leading `-`, and reserved `auto`, `set`, `unset`).
- [x] `CF-22` `[themes.<name>]` deduplicates NFC-equal names; `[theme]` selects `light`, `dark`, `high-contrast` (warns and ignores unknown theme names); `for_appearance(dark, increase_contrast)` prefers `high_contrast` when `increase_contrast` is true.

### 4.5 Gary Ecosystem Integration (`gary.rs`, `gary_bus.rs`)
- [x] `CF-23` `GaryEnv::load_from_dir(dir)` reads `palette.toml`, `theme.json` (`bar.height`, default `32`, max `10_000`), `insets.json` (`pid`, `displays: { <id>: { top, bottom, left, right } }`).
- [x] `CF-24` `GaryPalette`: parses `mode = light|dark` (or infers from `background` luminance `0.299r + 0.587g + 0.114b > 0.5`), `#rgb`/`#rrggbb`/`#rrggbbaa` entries, semantic aliases (`accent -> color4`, `muted -> color8/dark_foreground`, etc.), and built-in Dark/Light Tokyo-Night-style fallback colors.
- [x] `CF-25` `GaryInsets::for_display(cg_id, uuid)`: lookup priority `cg-<id>` -> `<uuid>` -> `"*"` -> empty.
- [x] `CF-26` `gary_bus`: NDJSON protocol with `encode_hello(name)`, `encode_subscribe_wm()` (topics `theme`, `insets`, `displays`), `parse_bus_message` (`Welcome`, `Theme { palette, preview }`, `Insets`, `Displays`, `Pong`, `Error`, `Ignored`).
- [x] `CF-27` `GaryBusReconnect` state machine (`Connecting`, `Connected`, `Reconnecting`, `Stopped`), exponential backoff `INITIAL_BUS_BACKOFF = 100ms` doubling up to `MAX_BUS_BACKOFF = 5s`.

### 4.6 Config Watcher State Machine (`watcher/mod.rs`)
- [x] `CF-28` `ConfigPath::resolve(path, fs)`: walks path components following up to `MAX_SYMLINKS = 32` symlinks, recording every directory identity and final file identity.
- [x] `CF-29` `ConfigWatcher`: states with `WatchId`, `TimerId`, `DEBOUNCE = 100ms`, `RETRY = 500ms`; handles `NodeChanged`, `TimerFired`, `ObservationFailed`, `Stop`; emits `Watch`, `Unwatch`, `ArmTimer`, `CancelTimer`, `Reload`; `check_invariants()` verifies unique watch IDs, unique dir identities, single file watch, no stray watches, and incomplete-without-retry invariant.

---

## 5. `gary-wm-commands` (46 items)

### 5.1 Word Tokenization & Quoting (`text.rs`)
- [x] `CM-01` `words(line)` splits on Unicode whitespace with single- and double-quote preservation (allowing empty quoted strings `""` / `''`).
- [x] `CM-02` `line(args)` quotes arguments minimally (`'...'`, `"..."`, or `'"'"'` escaping); `exec-and-forget` passes remaining arguments raw without quoting.

### 5.2 Format Engine (`parse.rs`)
- [x] `CM-03` `Format<V>::parse(src)` parses `%{var}` placeholders and specials `%{right-padding}`, `%{newline}`, `%{tab}`; rejects unclosed `%{` and unknown variables with full expected list.
- [x] `CM-04` `Format<V>::render(rows)` computes column widths by grapheme `character_count`, right-pads every cell before `%{right-padding}` with spaces, joins rows with `\n`.
- [x] `CM-05` Variable sets & defaults:
  - `WorkspaceVariable` (7 vars): `workspace`, `workspace-is-focused`, `workspace-is-visible`, `workspace-layout`, `monitor-id`, `monitor-name`, `monitor-is-main`; default `%{workspace}`.
  - `WindowVariable` (16 vars): `window-id`, `window-title`, `window-layout`, `window-parent-container-layout`, `window-is-floating`, `window-is-fullscreen`, `app-name`, `app-bundle-id`, `app-pid`, + all 7 `WorkspaceVariable`s; default `%{window-id}%{right-padding} | %{app-name}%{right-padding} | %{window-title}`.
  - `MonitorVariable` (3 vars): `monitor-id`, `monitor-name`, `monitor-is-main`; default `%{monitor-id}%{right-padding} | %{monitor-name}`.

### 5.3 All 27 Socket Commands (Exact Syntax, Flags & Canonical `Display`)
- [x] `CM-06` `workspace <number|prev|next>` (positive `Ordinal` >= 1).
- [x] `CM-07` `workspace-back-and-forth`.
- [x] `CM-08` `move-window-to-workspace <number|prev|next> [--follow] [--window-id <id>]` (accepts flags in any position; rejects duplicate `--window-id` or id `<= 0`).
- [x] `CM-09` `move-window-to-display <next|prev> [--follow] [--window-id <id>]`.
- [x] `CM-10` `focus <left|down|up|right> [--boundaries workspace|all-monitors-outer-frame] [--boundaries-action stop|fail|wrap-around-the-workspace|wrap-around-all-monitors] [--wrap-around]` (rejects `wrap-around-all-monitors` with `workspace` boundary).
- [x] `CM-11` `focus-monitor <left|down|up|right|next|prev|N>`.
- [x] `CM-12` `move <left|down|up|right>`.
- [x] `CM-13` `join-with <left|down|up|right>`.
- [x] `CM-14` `resize <smart|width|height> <+N|-N>` (explicit `+` or `-` prefix required).
- [x] `CM-15` `layout <tiles|accordion|horizontal|vertical|auto|h_tiles|v_tiles|h_accordion|v_accordion|floating|tiling>... [--window-id <id>]` + `LayoutName::describing()` and `next_layout()` cycling logic.
- [x] `CM-16` `fullscreen`.
- [x] `CM-17` `rotate [cw|ccw]` (default `Clockwise`; canonical display `rotate` / `rotate ccw`).
- [x] `CM-18` `flatten-workspace-tree`.
- [x] `CM-19` `balance-sizes`.
- [x] `CM-20` `retile`.
- [x] `CM-21` `clear-minimum-sizes`.
- [x] `CM-22` `reload-config`.
- [x] `CM-23` `enable <on|off|toggle>`.
- [x] `CM-24` `theme <name|auto|--json|set <key> <value>|unset <key|--all>>`.
- [x] `CM-25` `list-workspaces [--all|--focused|--monitor <focused|all|n>...] [--visible [yes|no]] [--empty [yes|no]] [--format <fmt>]`.
- [x] `CM-26` `list-windows [--all|--focused|--monitor <focused|all|n>...] [--workspace <focused|visible|n>...] [--app-bundle-id|--app-id <id>] [--format <fmt>]`.
- [x] `CM-27` `list-monitors` / `list-displays [--focused [yes|no]] [--format <fmt>]`.
- [x] `CM-28` `list-themes [--json]`.
- [x] `CM-29` `debug-state`.
- [x] `CM-30` `exec-and-forget <shell command>` (preserves raw tail after command name, trimmed of leading whitespace).
- [x] `CM-31` `subscribe [--all] [--no-send-initial] [<event>...]` (9 event names: `startup`, `workspace-changing`, `workspace-changed`, `focus-changed`, `focused-display-changed`, `display-changed`, `theme-changed`, `trigger`, `workspaces`; rejects `--all` combined with named events).
- [x] `CM-32` `trigger <name> [KEY=VALUE...]` (rejects invalid `TriggerName`, invalid `TriggerKey`, and case-insensitive duplicate keys).

### 5.4 Config Checking & CLI Help Docs
- [x] `CM-33` `check_config(&Config) -> Vec<ConfigFinding>`: emits config warnings, warns when `[bindings]` is empty, parses and validates every command in `[bindings]` (sorted), `[[rules]]`, `[hooks]` (all 7), and `[triggers]`.
- [x] `CM-34` `REFERENCE` (28 docs including `list-displays` alias), `CLI_ONLY_COMMANDS` (5 docs: `app`, `recover`, `debug events|windows`, `doctor [--config <path>]`, `version, -v, --version`), `USAGE`, `help_text(socket)`.

---

## 6. `gary-wm-socket` (28 items)

### 6.1 Wire Protocol & Limits
- [x] `S-01` Transport: Unix domain stream socket (`AF_UNIX`, `SOCK_STREAM`) at `$DARWIN_USER_TEMP_DIR/gary-wm.sock` (fallback `/tmp/gary-wm.sock`).
- [x] `S-02` Request framing: client writes `<line>\n` and calls `shutdown(SHUT_WR)`. Server strips optional UTF-8 BOM and trims `WhitespacesAndNewlines`; empty request closes without reply.
- [x] `S-03` Reply framing: `ok\n<body>` or `error\n<body>` followed by EOF. Missing newline -> `Reply::Error("no reply from the app")`.
- [x] `S-04` Limits: `Limit::SWIFT = 1 MiB` (max request/reply size), `MAX_LINE_BYTES = 64 KiB` (max single stream line), `ServerConfig` defaults `receive_timeout = 2s`, `send_timeout = 2s`, `stream_lines = 256`, `stream_bytes = 1 MiB`, `MAX_PENDING_CONNECTIONS = 64`, `DEPARTURE_CHECK = 1s`, `ACCEPT_BACKOFF = 10ms`.
- [x] `S-05` `Line::new(text)` rejects `len > 64 KiB` and embedded `\n`; appends trailing `\n`.
- [x] `S-06` `SO_NOSIGPIPE` on macOS (`MSG_NOSIGNAL` elsewhere) on every send.

### 6.2 Client API (`io.rs`)
- [x] `S-07` `app_is_running(path) -> bool` (non-destructive connect probe).
- [x] `S-08` `send_to_app(line, path) -> Option<Reply>` (`None` if socket not connectable).
- [x] `S-09` `subscribe(request, path) -> Option<Result<Lines, Reply>>`: reads header line; `ok\n` transitions to streaming `Lines` iterator; anything else reads full error reply up to 1 MiB.
- [x] `S-10` `Lines` iterator enforces `MAX_LINE_BYTES`, UTF-8 decoding with BOM strip, detects unterminated stream before EOF; `Lines::canceller() -> Cancel` shuts down read half.

### 6.3 Non-Blocking Server & Connection State Machine (`connection.rs`, `server.rs`)
- [x] `S-11` `Connection` state machine: `Reading { buf, deadline }`, `Dispatching`, `Writing { buf, sent, deadline }`, `Closed` with exact transitions, `poll_interest()`, `read_budget()`, `remaining_write()`, and `check_invariants()`.
- [x] `S-12` `AcceptGate { Ready, BackoffUntil(Tick) }` backs off 10 ms on non-`WouldBlock`/`EINTR` `accept()` errors (e.g. `EMFILE`) without stalling active connections.
- [x] `S-13` `Server::start` & `Server::start_exclusive` (checks `AlreadyRunning` before unlinking stale socket; removes socket file on shutdown/drop).
- [x] `S-14` Single-threaded `poll()` multiplexer (`gary-wm.socket`) watching `wake` pipe, `nudge` pipe, `listener`, writable subscribers, and pending connections.
- [x] `S-15` Subscriber streaming (`Publisher::publish`, `SubStream`): buffers up to `stream_lines` (256) and `stream_bytes` (1 MiB); on overflow drops queued lines and sends `{"_event":"overflow","dropped":"<N>"}\n`, then disconnects subscriber and notifies `Handler::left(id)`.
- [x] `S-16` Early publish buffering: events published between `SubscriberId` allocation and `adopt(id, stream, initial_snapshot)` are queued behind initial snapshot lines in order.
- [x] `S-17` Idle subscriber departure detection every `DEPARTURE_CHECK` (1 s) via zero-timeout `poll` checking `HUP | ERR`.
- [x] `S-18` Panic isolation: handler panics in `answer()` and `left()` are caught, recorded in `Server::take_panics()`, and return `Reply::Error("the command panicked: <msg>")`.

---

## 7. `gary-wm-core` (108 items)

Core is pure, deterministic, `unsafe`-free, driven by `Wm::step(Input { now, wall, event }, os: &dyn Observe) -> Vec<Effect>`.

### 7.1 Events, Effects, Timers & Ports
- [x] `C-01` All 33 `Event` variants (`Launched`, `TerminateRequested`, `WindowServer(SkyEvent)`, `AppActivated`, `AppHidden`, `AppUnhidden`, `AppLaunched`, `AppTerminated`, `ActiveSpaceChanged`, `ScreenParametersChanged`, `Power`, `HotkeyMatched`, `CloseHint`, `AppSwitcherCommitted`, `LeftMouseUp`, `TapStarted`, `SwipeFrame`, `SwipeTapDisabled`, `WorkspaceCaptured`, `DisplayFrame`, `Command`, `MenuOpened`, `MenuChosen`, `Onboarding`, `ConfigChanged`, `GaryTheme`, `GaryInsets`, `GaryBusDisconnected`, `Appearance`, `SocketFailed`, `NotificationsDropped`, `Timer`, `Completed`).
- [x] `C-02` All 15 `SkyKind` variants (`WindowUpdate`, `WindowClose`, `WindowMove`, `WindowResize`, `WindowReorder`, `WindowLevel`, `WindowUnhide`, `WindowHide`, `WindowTitle`, `WindowCreate`, `WindowDestroy`, `SpaceCreated`, `SpaceDestroyed`, `SpaceChange`, `FrontApp`) and `SkyKind::watched()`.
- [x] `C-03` All 9 `Completion` variants (`Ax`, `Focused`, `FramePass`, `FrameProgress`, `ConfigLoaded`, `BorderCreated`, `Spawned`, `File`, `OtherTilers`).
- [x] `C-04` All 25 `Effect` variants (`Request`, `Timer`, `Log`, `StartHotkeyTap`, `Hotkeys`, `SwipeTap`, `SwipeOverlay`, `CaptureWorkspace`, `CaptureWallpaper`, `RequestScreenCaptureAccess`, `WatchWindows`, `Status`, `Menu`, `Placeholders`, `Covers`, `DisplayLink`, `Reply`, `FrameGate`, `FramePasses`, `Onboarding`, `Open`, `LoginItem`, `Beep`, `Exit`, `Notice`).
- [x] `C-05` All 24 `TimerKind` variants (`Later`, `TrustPoll`, `MoveSettle`, `ClassifyRetry`, `TabRelease`, `DragPoll`, `FocusSync`, `RefocusCheck`, `FollowGrace`, `FollowPoll`, `AnimatorWatchdog`, `BorderRefocus`, `HookFocus`, `HookDisplayFocus`, `JournalSave`, `RestorePoll`, `StatusRefresh`, `TilerScan`, `WakeSettle`, `OverviewSettle`, `ParkRestoreRetry`, `SwipeTimeout`, `SwipeTransitionTimeout`, `CloseWatch`).
- [x] `C-06` `Observe` port traits: `Clock`, `WindowServer`, `Displays`, `Pointer`, `Apps`, `Settings`, `AxQuery` + `ObserveCache` per-step caching.

### 7.2 Core State Machines (M0-M34)
- [x] `C-07` **M0 Root & Busy** (`root/mod.rs`): `Phase::{Idle, Busy { blocker, queued, replies }}`, `Blocker::{Reload, Restore, CommandRun}`; FIFO input queuing while busy, `DisplayFrame` dropped while busy, held replies flushed on exit from busy, `Gone` replies `Reply::Closed`, `Quitting` replies `"gary-wm is quitting"`.
- [x] `C-08` **M1 Lifecycle** (`lifecycle.rs`): `Launching -> AwaitingTrust { poll } -> Starting -> Running -> Quitting(Started) -> Gone`; startup logs `app: status item up, listening on <socket>` and `STATUS:READY`.
- [x] `C-09` **M2 Onboarding** (`lifecycle.rs`): `Closed <-> Accessibility`; opens `x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility` on `OpenAccessibilitySettings`.
- [x] `C-10` **M3 Enablement** (`lifecycle.rs`): `Enabled(Since::{Launch, At(Instant)}) | Disabled`; disable unparks and restores journaled frames; re-enable reconciles displays/workspaces.
- [x] `C-11` **M4 Write gate** (`frames/mod.rs`, `root/mod.rs`): `!enabled -> Restoration`, `overview || suspended -> Overview`, else `Layout`; cancels in-flight frames on every gate change.
- [x] `C-12` **M5 Overview & dirty queue** (`coordinator/mod.rs`): `OverviewState::{Closed, Open, Settling(Token)}`; detects Dock/WindowManager windows at level 19 (Mission Control) or level 18 (Show Desktop) matching display size; `OVERVIEW_EXIT_SETTLE = 350ms`; `pending_flush: BTreeMap<WorkspaceNumber, FlushMode::{Animate, Snap}>`.
- [x] `C-13` **M6 DisplayModel** (`displays.rs`): tracks connected displays, native spaces (`SpaceKind::{User, Fullscreen, System}`), `FocusedBy::{Window, Display(uuid)}` (clears on disconnect), applies `gary_insets` and `tiling_area`.
- [x] `C-14` **M7 WindowTable** (`windows.rs`): excludes own PID, emits `WatchWindows`, 100 ms `MoveSettle(id)` re-read, distinguishes Space departure from close on `WindowDestroy`, honors `RetirePolicy::PauseInaccessible` during sleep/wake grace.
- [x] `C-15` **M8-M9 Classifier, Rules & Native Tabs** (`coordinator/tracking.rs`, `tabs.rs`): `Tracked::{Classifying, Settling, Floating, Tiling(Tile::{Untiled, Held, Tiled})}`; 200 ms `ClassifyRetry` up to 1 s `SETTLE_LIMIT`; sticky/PiP (`is_window_sticky`, `com.apple.pipagent`, Firefox/Zen `is_minimize_disabled`) stay floating & exempt from parking; same-PID frame-overlap (2.0 pt) native tab handoff hold (`TAB_HANDOFF_SETTLE = 1s`, `GHOSTTY_SETTLE_CYCLES = 3`, `TabEligibility::{Eligible, Standalone}`); `TITLE_BAR_OPTIONAL` includes Arc (`company.thebrowser.Browser`); `[[rules]]` evaluated in order.
- [x] `C-16` **M11 Drag & Placeholders** (`coordinator/drag.rs`): `DragState::{Idle, Active { window, start, placeholders, polls }}`; 50 ms `DragPoll`; edge drag resizes tile, center drop over another tile swaps windows; cancels on remove/float/overview/disable.
- [x] `C-17` **M12-M14 FocusTracker** (`focus.rs`): 500 ms monotonic `ClaimState`, 20 ms `FocusSync` debounce, `RefocusState::{Idle, WaitingTimer(150ms), WaitingTabRelease}` guarded by `InputCounters` snapshot so user input suppresses auto-refocus.
- [x] `C-18` **M16-M17 Follower & DirectSwitch** (`follow/`): `FollowPhase::{Idle, Grace(250ms), Polling(250ms up to 1750ms)}`, `SwitchOrigin` bounce guards (`200ms` same-display, `1000ms` cross-display), `POST_PARK_STALE_FOCUS = 750ms`, `SIBLING_HANDOFF = 1500ms`, `GONE_WINDOW = 2s`, `LoopGuard` pauses 5 s after 4 follows in 3 s, `DirectSwitch` 350 ms window for `AppSwitcherCommitted` and Dock clicks (ignoring Finder); ignores `AXDesktop` and `key_focus_pid` (Spotlight/Raycast).
- [x] `C-19` **M18 SwipeRecognizer** (`swipe/`): per-device `Idle / Tracking / Engaged / Triggered / Suppressed`, `INACTIVITY_TIMEOUT = 250ms`, `ENGAGE_THRESHOLD = 0.015`, `PER_FINGER_MIN_SHARE = 0.25`, `VERTICAL_DEADZONE = 0.025`, `VERTICAL_SUPPRESS_RATIO = 0.75`, `BOTTOM_EDGE_PALM_Y = 0.18`, `STATIONARY_PALM_TRAVEL = 0.015`, `MAX_FRAME_JUMP = 0.25`, `MAX_TRACKED_TOUCHES = 6`.
- [x] `C-20` **M18b SwipeTransition** (`swipe_transition.rs`, `kinematics.rs`): `Idle / Capturing / Dragging / Settling / Cancelling`; `SWIPE_GAIN = 2.6`, `SPRING_OMEGA = 28.0`, `SETTLE_POS_EPS = 0.002`, `SETTLE_VEL_EPS = 0.02`, `RUBBER_BAND_MAX = 0.22`, `RUBBER_BAND_STIFFNESS = 3.0`, `VELOCITY_LOOKAHEAD_S = 0.12`, `COMMIT_PROJECTED_THRESHOLD = 0.26`, `COMMIT_OFFSET_THRESHOLD = 0.36`, `CAPTURE_TIMEOUT = 150ms`, `PRE_COMMIT_DEADLINE = 260ms`, `MAX_SETTLE_DURATION = 650ms`; mid-flight re-grab on `Cancelling`, immediate interrupt on `Settling`, hidden AX pre-commit, instant fallback on capture failure.
- [x] `C-21` **M20 Frames & Animator** (`frames/`): `DisplayLinkState`, `MinimumsLoad` (persisted per-app minimum sizes), spring glide with `AnimatorWatchdog = 2s`, `RaisePlan`, `ShrinkUndershoot::BottomEdge`.
- [x] `C-22` **M21-M22 Borders** (`borders.rs`): `BorderWindow::{Uncreated, Creating, Failed, Hidden, Shown}`; 20 ms `BorderRefocus` debounce; flushed once at end of `Wm::settle`; hides on park, overview, close-fade, or excluded app.
- [x] `C-23` **M23 Hotkeys & AppSwitcher** (`hotkeys.rs`): `Keymap`, `AppSwitcher::{Idle, Showing}`, emits `CloseHint` (`Cmd+W`, `Cmd+Q`, `Ctrl+D`, `Return`) and `AppSwitcherCommitted` (`Cmd+Tab`).
- [x] `C-24` **M24 Hooks & Triggers** (`hooks.rs`): 50 ms `HookFocus` and `HookDisplayFocus` debounces; exact env vars (`GARY_WM_WORKSPACE`, `GARY_WM_PREV_WORKSPACE`, `GARY_WM_DISPLAY`, `GARY_WM_PREV_DISPLAY`, `GARY_WM_DISPLAYS`, `GARY_WM_PREV_DISPLAYS`, `GARY_WM_THEME`, `GARY_WM_PREV_THEME`, `GARY_WM_APPEARANCE`, `GARY_WM_ACCENT`, `GARY_WM_THEME_ACTIVE_COLOR`, `GARY_WM_THEME_INACTIVE_COLOR`, `GARY_WM_THEME_WIDTH`, `GARY_WM_THEME_ACTIVE_WIDTH`, `GARY_WM_THEME_REASON`, `GARY_WM_TRIGGER`, `GARY_WM_TRIGGER_<KEY>`); `TRIGGER_CHAIN_LIMIT = 8`, `TRIGGER_STEP_LIMIT = 64`.
- [x] `C-25` **M24b Theme** (`theme.rs`): `Unstarted / Running / ShutDown`; precedence `Override > Pinned > Appearance > Borders`; exact `theme --json` schema (`theme`, `selection`, `appearance`, `increase-contrast`, `accent`, `resolved`, `overrides`, `sources`); `NOTHING_TO_DO = "nothing to do"`.
- [x] `C-26` **M25 VirtualWorkspaces** (`virtual_ws/`): synchronous display-to-workspace assignments, active workspace per display, `last_focused_workspace`, disconnected display orphan history (survives 0-display KVM/clamshell), `home_space` primary Space tracking, `DisplaySuspension::{None, Fullscreen, NonPrimarySpace}`, `switch`, `step_on_display`, `move_window`, `reconcile_displays`.
- [x] `C-27` **M26 Window Parking** (`parking.rs`, `parking/geometry.rs`): `PARK_SLIVER = 2.0`, `COVER_WIDTH = 3.0`, `COVER_HEIGHT = 64.0`, `PARK_CONFIRM_TOLERANCE = 2.0`, `FIXED_DOCK_THRESHOLD = 4.0`, `RESTORE_MAX_RETRIES = 3`, `RESTORE_RETRY_INTERVAL = 1s`; 5 corners (`BottomRight`, `BottomLeft`, `TopRight`, `TopLeft`, `BottomEdge`) minimizing multi-monitor swept bleed and breaking ties away from fixed Dock edges; `is_parked_at` accepts upward AppKit Y-clamping; `active_cover_rects`; `order_back_to_front`; states `Visible / Settling / Parked / Restoring / RestoreStalled / Exempt`; 3 fight-back strikes -> `RehomeToVisible`.
- [x] `C-28` **M27 ModalRescue** (`modal_rescue.rs`): `RECENT_RESTORE_WINDOW = 5s`; rescues off-screen layer 0/3/8 windows (`alpha > 0`, overlap `<= 2.0` pt) of PIDs with parked windows after `os.is_rescuable_modal` check by centering via `AxOp::SetPosition`.
- [x] `C-29` **M28 SleepWake & LogoutGuard** (`power.rs`): `Awake { grace_until } / Suspended { reasons } / SettlingWake { last_match, ax_canary_passed, poll_timer }`; 250 ms `WakeSettle` requiring 2 consecutive matching non-empty awake `TopologySignature`s + `ax_canary()`; 30 s `INACCESSIBLE_GRACE` (also armed on >30 s wall-clock jump); `LogoutGuard` freezes journal writes for 30 s after 3 distinct apps terminate within 30 s.
- [x] `C-30` **M29 UI & Gated Timers** (`ui.rs`): `StatusRefresh` (0.5 s, only when `!suspended && (status_item || !hotkeys.active())`), `TilerScan` (5 s, only when `!suspended`), `OtherTilers` scan, `StatusView`, `MenuModel`.
- [x] `C-31` **M30-M31 Recovery Journal & Restore** (`recovery/`): compact JSON schema `{ activeWorkspaces, bootSessionUUID, launched, pid, windows: [{ bundleID, firstSeen, frame: [[x,y],[w,h]], id, pid, workspace }] }` using Unix seconds (`JournalDate`), 0.5 s `JournalSave` debounce + immediate un-debounced pre-park write-ahead; skips parked frames; ignores mismatched `bootSessionUUID`; `salvage_journal` entry-by-entry + quarantine to `journal.corrupt.json`; `PAUSE_ANSWER_TIMEOUT = 10s`, `QUIT_ANSWER_TIMEOUT = 15s`, `RESTORE_CONFIRM_TOLERANCE = 64.0`.
- [x] `C-32` **M33 Commands & Queries** (`commands/`): all 27 commands + `recover`; `list-windows` async `TitleQuery` in `Blocker::CommandRun`; `list-workspaces`, `list-monitors`, `list-themes`, `debug-state` exact JSON schema (`enabled`, `focused`, `displays`, `workspaces`, `trees`, `placements`, `parked`, `animating`, `dragging`, `minimum-sizes`, `windows`).
- [x] `C-33` **M34 CloseWatch** (`close_watch.rs`, `root/close_watch.rs`): `Idle / Active { windows, poll_token }`, per-window `Watching / Fading / Closing`; `WATCH_INTERVAL = 16ms`, `WATCH_DURATION = 400ms`, `CLOSING_RECOVERY_TIMEOUT = 800ms`, `MIN_BASELINE_ALPHA = 0.05`, `BORDER_HIDE_RATIO = 0.98`, `EARLY_CLOSE_RATIO = 0.60`, `EARLY_CLOSE_ABS = 0.05`, `RECOVER_RATIO = 0.95`; armed by `CloseHint` or `LeftMouseUp` in top-left `84 x 42` pt titlebar zone.
- [x] `C-34` **Notice Stream Serialization** (`notice.rs`): `{"_event":"<name>",...}` single-line JSON (<= 64 KiB), `_initial:"true"` on initial snapshots, structured `workspaces` array `[{"focused":bool,"id":str,"monitor":str,"occupied":bool,"visible":bool}]`, `GARY_WM_*` -> kebab-case field mapping.
- [x] `C-35` **Composed Invariants**: `Wm::check_invariants()` asserted after every `Wm::step()`.

---

## 8. `gary-wm-macos` (54 items)

All macOS/ObjC/C FFI isolated here (in Blood: ARC C23 `native/*.m` + typed Blood wrapper; zero `unsafe` in `.blood`).

### 8.1 CoreGraphics & Input
- [x] `M-01` `cursor::location()` via `CGEvent::new(None)`.
- [x] `M-02` `display`: `DisplayId`, `online_displays()` (up to 64), `bounds`, `is_online`, `is_main`, `is_active`, `is_asleep`.
- [x] `M-03` `events::input`: `button_down(Left|Right|Center)`, `seconds_since_last(EventKind)`, `counter(EventKind)` via `CGEventSourceStateID::CombinedSessionState`.
- [x] `M-04` `window_list`: `CGWindowListCopyWindowInfo` (`OnScreen` / `All`), extracting `id`, `pid`, `level`, `bounds`, `alpha`.

### 8.2 Accessibility (`ax.rs`, `spi/ax_private.rs`)
- [x] `M-05` `_AXUIElementGetWindow` -> `window_number(el) -> Option<u32>`.
- [x] `M-06` `os_version()`, `is_27_3_or_later()`, `needs_protection_override()`.
- [x] `M-07` All-apps trust check on macOS 27.3+: dynamic lookup of `kAXTrustedCheckOptionTargetBundleIdentifier` & `kAXTrustedCheckTargetAllApplications` via `dlsym` / `CFBundle`, passing to `AXIsProcessTrustedWithOptions`; fallback to `AXIsProcessTrusted()`.
- [x] `M-08` All 15 named `AxError` codes (`-25200..=-25214`) + `Unknown(i32)`.
- [x] `M-09` All 19 `Attribute`s (`AXWindows`, `AXMainWindow`, `AXFocusedWindow`, `AXFocusedUIElement`, `AXFrontmost`, `AXManualAccessibility`, `AXPosition`, `AXSize`, `AXTitle`, `AXSubrole`, `AXMinimized`, `AXMain`, `AXFocused`, `AXHidden`, `AXEnhancedUserInterface`, `AXCloseButton`, `AXMinimizeButton`, `AXFullScreenButton`, `AXEnabled`) and 2 `Action`s (`AXRaise`, `AXPress`).
- [x] `M-10` `MessagingTimeout`: `FRAME = 1.0s`, `QUICK = 0.25s`; batch `AXUIElementCopyMultipleAttributeValues`; `is_desktop_focused(pid)` (`AXSubrole == "AXDesktop"`).

### 8.3 SkyLight & HIServices SPI (`spi/`)
- [x] `M-11` Dynamic `dlopen(RTLD_NOLOAD)` on `SkyLight.framework` + `dlsym` `probe_spi_symbols()` for 6 symbols: `_SLPSSetFrontProcessWithOptions`, `SLPSPostEventRecordTo`, `SLPSGetKeyFocusProcess`, `GetProcessForPID`, `SLSCopyManagedDisplaySpaces`, `SLSManagedDisplaysCopyRoleWindows` (+ `SLSWindowIteratorGetCornerRadii`).
- [x] `M-12` `Connection::main()`: window info query (frame, level, space, ordered_in, document, visible, minimized, sticky, parent, corner_radius), `window_alpha` (`SLSGetWindowAlpha`), `displays()` + native Spaces (`SpaceType::{User, Fullscreen, System}`), `focused_window()`, `desktop_role_windows(uuid)`, `watch_windows(&[WindowId])`, `move_overlay`, `order_relative`.
- [x] `M-13` `spi::events`: SkyLight event notification subscription (`EventSubscription`), bounded queue with overflow counter (`NotificationsDropped`).
- [x] `M-14` `spi::focus`: hardened 256-byte `SLPSPostEventRecordTo` buffer (`recordLength = 0xF8`, safe off-screen coords `300_000.0`, `0x3A = 0x10`, `0x3C = wid`), 4-record same-app handoff (`0x0D` deactivate/activate + `0x01` down + `0x02` up), macOS `14..=27` version gate, `FocusCircuitBreaker` (trips open after 3 consecutive SPI failures -> `PublicFallback`).
- [x] `M-15` `spi::borders` & `spi::covers`: `BorderColor`, `BorderOrder`, `fitted_radius()`, corner sliver cover windows.

### 8.4 Event Taps, RunLoop, Signals, Processes, Kqueue, FS Watch, Capture
- [x] `M-16` `event_tap`: `TapSpec::hotkeys()` (Session, Head, Filter: `KeyDown`, `FlagsChanged`, `LeftMouseUp`) and `TapSpec::gestures()` (Hid, Head, ListenOnly: `Gesture` type 29 decoded via `NSEvent::allTouches` -> `GestureTouch`); auto-re-enable on `Timeout` / `UserInput` disable.
- [x] `M-17` `run_loop`: `CFRunLoop` main-thread source/timer integration.
- [x] `M-18` `signals`: `SIGTERM`, `SIGINT`, `SIGHUP` dispatch onto main loop.
- [x] `M-19` `fs_watch` & `kqueue`: `EVFILT_VNODE` file/directory watching for `ConfigWatcher`.
- [x] `M-20` `process`: `all_pids()`, `name(pid)`, `is_alive(pid)`, `boot_session_uuid()` (`kern.bootsessionuuid`), `process_bundle_and_launch_date(pid)`, `ignore_recovery_signals()`, `is_discarded()`, `append_to()` (log redirection), `watch_pipe_closed()`, `parse_watchdog_signal()` (`CleanExit` vs `Recover`), `posix_spawn` for `exec-and-forget` and `--recover-parked` watchdog.
- [x] `M-21` `capture`: `ScreenCaptureKit` async workspace & wallpaper capture + `CGPreflightScreenCaptureAccess` / `CGRequestScreenCaptureAccess`.
- [x] `M-22` `time`: monotonic `Instant` (excluding sleep, `CLOCK_UPTIME_RAW`) and `WallTime`.

### 8.5 AppKit (`appkit/`)
- [x] `M-23` `application`: `NSApplication`, `ActivationPolicy::{Regular, Accessory, Prohibited}`, `finish_launching`, `pump_events_once`, `os_version`, `SMAppService` login item registration.
- [x] `M-24` `appearance`: KVO on `effectiveAppearance` + accent color + `accessibilityDisplayShouldIncreaseContrast` (`AppearanceSample`).
- [x] `M-25` `border_panel`: `BorderPanelMachine` (`Created / Hidden / Shown`, stack-allocated 6-effect batch, `appkit_outer` vs `ws_outer` sync preventing macOS 27 snap-back) + click-through GPU `NSPanel`/`CALayer` (`NSWindowSharingNone`).
- [x] `M-26` `swipe_overlay`: 120 fps `CALayer` curtain overlay (`NSWindowSharingNone`) compositing origin/prev/next workspace captures + wallpaper.
- [x] `M-27` `display_link`: `CADisplayLink` frame pacing callback.
- [x] `M-28` `displays` & `workspace`: `NSScreen` enumeration, `screens_have_separate_spaces`, `stage_manager_enabled`, `expose_group_apps`, `secure_event_input`, `native_horiz_swipe_enabled(fingers)`, `NSWorkspace` app lifecycle & space notifications.
- [x] `M-29` `power`: `NSWorkspace` sleep/wake/screens-sleep/session-active + `NSDistributedNotificationCenter` `com.apple.screenIsLocked` / `com.apple.screenIsUnlocked`.
- [x] `M-30` `ui`: `NSStatusItem` + `NSMenu` delegate (`menu.rs`), `Onboarding` window (`onboarding.rs`), drag `Placeholders` overlay windows (`placeholders.rs`), all hardened against re-entrant self-drop.

---

## 9. `gary-wm` Daemon / App (42 items)

### 9.1 Daemon CLI & Subcommands (`cli/mod.rs`)
- [x] `D-01` Exit codes: `0` (`Success`), `1` (`Failure`), `64` (`Usage`).
- [x] `D-02` No-arg invocation: if bundled (`CFBundleIdentifier` present), redirects discarded stdout/stderr to `~/Library/Logs/gary-wm.log` (rotating/removing if `> 5_000_000` bytes) and launches daemon; if unbundled, prints `USAGE` to stderr and exits `64`.
- [x] `D-03` Local subcommands: `app`, `recover`, `debug`, `doctor [--config <path>]`, `help | --help | -h`, `version | --version | -v` (`gary-wm <ver> (<build>)\n`), `--recover-parked <journal_path>`.
- [x] `D-04` `debug` subcommands: `debug events`, `debug windows`, `debug ax-close <id>`, `debug ax-minimize <id>`, `debug ax-unminimize <id>`, `debug ax-frame <id> <x> <y> <w> <h>`, `debug hide-app <pid>`, `debug unhide-app <pid>`.
- [x] `D-05` `app` launch checks `app_is_running(socket)` -> exits 1 (`gary-wm: already running (<socket>)`), writes default config if missing, then starts AppKit run loop.

### 9.2 `gary-wm doctor` (`cli/doctor.rs`)
- [x] `D-06` Checks macOS version (errors if `< 27`), config parse & `check_config` findings, recovery journal directory writability (probe file cleaned up), per-display workspace plan printout, other running tilers warning.
- [x] `D-07` System snapshot checks (`evaluate_system_checks`):
  - Accessibility & macOS 27.3+ System & App Protection Override
  - Multi-display "Displays have separate Spaces"
  - Single native Desktop Space per display
  - Stage Manager off
  - Mission Control `expose-group-apps` on
  - All 6 SkyLight/HIServices SPI symbols resolved
  - Secure Event Input inactive (with holder PID if active)
  - `[swipe]` native 3-/4-finger horizontal trackpad gesture conflict + Screen Recording note
  - Running daemon probe via `list-monitors --focused --format '%{monitor-name}'`
- [x] `D-08` Summary line `<N> errors, <M> warnings`; exits `0` iff `err == 0`, else `1`.

### 9.3 `SIGKILL`-Safe Parked Window Recovery Watchdog (`cli/recover.rs`)
- [x] `D-09` `--recover-parked <journal_path>`: ignores recovery signals, reads stdin pipe until EOF; exits immediately if `CleanExit` byte written by daemon, else recovers.
- [x] `D-10` Validates `boot_session_uuid`, verifies each entry's PID is alive and matches `(bundle_id, launch_date <= first_seen + 2.0s)`.
- [x] `D-11` `clamp_or_cascade_frame`: if original frame doesn't intersect any connected display, cascades onto main display's visible area in `CASCADE_STEP = 28.0` pt steps.
- [x] `D-12` Restores per PID in parallel (`Size -> Position -> Size`), up to 2 attempts per window, confirming via `CGWindowList` within `RECOVERY_CONFIRM_TOLERANCE = 64.0` pt, bounded by `RECOVERY_TOTAL_TIMEOUT = 60s`; removes journal only when `attempted > 0 && unconfirmed == 0 && timed_out == 0`.

### 9.4 AppKit Lifecycle & Platform Executors (`app/`, `platform/`, `taps.rs`, `socket.rs`, `swipe_*.rs`)
- [x] `D-13` `AppMachine` (`app/machine.rs`): `NotLaunched / Running / Quitting { cause, deadline } / Stopped`; `QUIT_PATIENCE = 10s`, `ABORT_RETRY = 100ms`; answers `TerminateReply::Later` on quit while core restores windows, forces abort if deadline elapses.
- [x] `D-14` `platform/executors/ax_frames.rs`: `ElementCache`, `SharedResponsiveness`, `find_window_timed`, integrates `FrameScheduler` with `MacObserve` and `FrameWrites` permit checks.
- [x] `D-15` `platform/executors/enhanced_ui.rs`: temporarily disables `AXEnhancedUserInterface` on apps (e.g. Electron/browsers) during `before_batch` and restores it in `after_batch` so AX frame writes aren't animated/clamped by the app.
- [x] `D-16` `platform/executors/focus.rs`: executes `FocusRequest::{Window, Activate, Raise}` using `spi::focus` + `FocusCircuitBreaker` with public AppKit/AX fallback.
- [x] `D-17` `platform/executors/borders.rs`: manages live `BorderPanel` map + `BorderPanelMachine` transitions.
- [x] `D-18` `platform/sources/config_watch.rs`: `MultiWatchState` watching `wm.toml`, `palette.toml`, `theme.json`, and `insets.json` with coalesced 100 ms debounce and insets-only fast path.
- [x] `D-19` `platform/sources/gary_bus.rs`: connects to `garyd.sock`, runs `GaryBusReconnect`, feeds `Event::GaryTheme`, `Event::GaryInsets`, `Event::GaryBusDisconnected`.
- [x] `D-20` `taps.rs`, `swipe_tap.rs`, `swipe_compositor.rs`: hotkey tap lifecycle, gesture tap lifecycle, `SwipeCompositor` managing workspace/wallpaper captures and `SwipeOverlay`.
- [x] `D-21` `socket.rs`: bridges `gary-wm-socket::Server` to core's main-thread `Queue`, manages subscriber routing for `Effect::Notice`.

---

## 10. `gary-wm-cli` (24 items)

Fast-path native CLI binary (avoids launching full AppKit daemon for socket commands, falls back to `execv` of sibling `gary-wm-daemon`).

### 10.1 Dispatch & Fast Path (`main.rs`)
- [x] `CL-01` Ignores `SIGPIPE` on startup.
- [x] `CL-02` No args: reads `../Info.plist` relative to canonical executable path; if `CFBundleIdentifier` is present, `execv`s `gary-wm-daemon` with stripped args; else writes `USAGE` to stderr and exits `64`.
- [x] `CL-03` LaunchServices `-psn_*` argument (`argc == 2`): `execv`s `gary-wm-daemon` with stripped args.
- [x] `CL-04` `app | doctor | debug | help | --help | -h`: directly `execv`s `gary-wm-daemon`.
- [x] `CL-05` `version | --version | -v`: reads `CFBundleShortVersionString` (default `dev`) and `CFBundleVersion` (default `0`) from `Info.plist`, prints `gary-wm <ver> (<build>)\n`, exits `0`.
- [x] `CL-06` `recover`, `subscribe`, and all other commands: joins args (up to 8192 bytes, quoting as in `gary-wm-commands::line`, raw for `exec-and-forget`), connects to `$DARWIN_USER_TEMP_DIR/gary-wm.sock` (fallback `/tmp/gary-wm.sock`), writes `<line>\n`, `shutdown(SHUT_WR)`. If join overflows or connect fails, falls back to `execv` of `gary-wm-daemon`.

### 10.2 Wire Framing State Machine (`framing.rs`)
- [x] `CL-07` Constants: `MAX_LINE_BYTES = 64 KiB`, `MAX_LINE_WIRE_BYTES = 65537`, `MAX_REPLY = 1 MiB`.
- [x] `CL-08` `run_reply`: reads up to 8 KiB on stack, spills to 1 MiB+1 heap buffer if larger; rejects `> 1 MiB` (`gary-wm: reply exceeded 1 MiB\n`, exit 1); strips UTF-8 BOM; splits on first `\n` (`ok` -> stdout + `\n` if non-empty, exit 0; else -> stderr + `\n` if non-empty, exit 1; no `\n` -> `no reply from the app\n`, exit 1).
- [x] `CL-09` `SubscribeState` state machine: `AwaitingHeader { matched }`, `Streaming { cursor, used }`, `ReadingReply { used }`, `Done` with `check_invariants()`.
- [x] `CL-10` `KqueueSubscribeIo`: uses `kqueue` watching both socket `EVFILT_READ` and (when stdout is a FIFO/socket) stdout `EVFILT_WRITE` (`EV_EOF` -> clean `ExitOk` exit 0 when downstream pipe closes).
- [x] `CL-11` Streaming framing edge cases: exact 64 KiB line succeeds even in same initial chunk as `ok\n`; 65537-byte line fails (`gary-wm: stream line exceeded 64 KiB\n`, exit 1); non-empty EOF without `\n` fails (`gary-wm: socket stream ended before newline\n`, exit 1); UTF-8 BOM stripped per line; broken pipe on stdout exits `0`; error reply up to 1 MiB prints full error to stderr and exits `1`.

---

## 11. Critical Edge Cases & Regression Suite Checklist

Every Blood package must preserve the invariants and regression behaviors covered by these Oracle test suites:

- [x] `R-01` **NaN / signed-zero / negative-dimension Rects** (`gary-wm-types/tests/types.rs`): standardized equality, `NULL` identity in union/intersection, Swift float formatting (`describe`).
- [x] `R-02` **Layout tree stress & float edge cases** (`gary-wm-layout/tests/all/layout.rs`, `invariants.rs`): `transact` rollback on failure, ratio sum tolerance `1e-6`, `0.05/0.95` below-minimum ratio resize, `rotate` CW/CCW with nested `Auto` containers, `join-with`, `move` promotion/wrapping, `fit` water-filling, `raises` 2D occlusion subtraction.
- [x] `R-03` **Frame scheduler concurrency & minimum learning** (`gary-wm-frames/tests/all/{properties,throughput_dispatch,throughput_plan,write_plan}.rs`): `before_batch`/`after_batch` pairing under panic/cancel, `learn_minimums = false` gate, 2-sample minimum confirmation, `ShrinkUndershoot::BottomEdge` for macOS 27 clamping, `Responsiveness` EWMA clamping & 5 s hang backoff, `focus_first` & slow-lane dispatch priority.
- [x] `R-04` **Config parsing, Gary integration & watcher** (`gary-wm-config/tests/config.rs`): all 19 `REMOVED_KEYS`, duplicate binding rejection, non-canonical workspace key warnings, `gary-bar+N` / `gary-bar-N`, `gary:<key>/<opacity>`, `GaryBusReconnect` backoff, symlink loop (`MAX_SYMLINKS = 32`) in `ConfigWatcher`.
- [x] `R-05` **Command parsing & quoting round-trips** (`gary-wm-commands/tests/commands.rs`): `words(&line(&args)) == args`, `exec-and-forget` raw preservation, `Format` grapheme column padding, `next_layout` cycling, `FocusEdge` invalid combination rejection.
- [x] `R-06` **Socket multiplexing & slow-subscriber overflow** (`gary-wm-socket/tests/socket.rs`): 64-connection cap, partial reads/writes, receive/send timeouts, 64 KiB stream line limit, 1 MiB reply limit, overflow JSON notice + disconnect, handler panic isolation.
- [x] `R-07` **Virtual workspaces, parking & multi-display** (`gary-wm-core/tests/all/{virtual_workspaces,virtual_ws_regressions,parking,phase2_3_wiring,phase4_power_wiring,power}.rs`): 0-display KVM/clamshell orphan retention, native fullscreen & secondary native Space suspension, upward AppKit Y-clamping acceptance in `is_parked_at`, fixed-Dock tie-breaking, fight-back 3-strike `RehomeToVisible`, `RestoreStalled` recovery on `TilerScan`, pre-park write-ahead journal, `SleepWake` 2-match topology settle + `ax_canary` + 30 s grace, `LogoutGuard` 3-app burst freeze.
- [x] `R-08` **Hardening, close-fade, tabs, modals & swipe** (`gary-wm-core/tests/all/{hardening_wave_b,hardening_wave_b_regressions,wave3a_regressions,wm_scenarios,events_and_theme}.rs`): `CloseWatch` translucent baseline, steep 1-tick fade, dip recovery (`RestoreBorder`/`AbortClose`), Ghostty 3-cycle native tab handoff, `TabEligibility::Standalone` anti-hijack, `ModalRescue` layer 0/3/8 centering, `SwipeRecognizer` palm rejection & vertical scroll suppression, `SwipeTransition` mid-flight re-grab & rapid consecutive swipe interrupt, `Follower` post-park & sibling-handoff suppression.
- [x] `R-09` **macOS SPI & AppKit safety** (`gary-wm-macos/tests/all/{hardening,macos,platform_virtual,spi}.rs`, `main_thread_delegates.rs`): 256-byte `SLPSPostEventRecordTo` layout, `FocusCircuitBreaker` 3-failure trip, `BorderPanelMachine` `appkit_outer` vs `ws_outer` anti-snap-back, re-entrant self-drop safety for all ObjC delegates (`Menu`, `DisplayLink`, `Appearance`, `Onboarding`).
- [x] `R-10` **Daemon, doctor, recover watchdog & CLI framing** (`gary-wm/tests/all/{app,cli,doctor,driver,socket,sources,taps,ui,wave_c_shell}.rs`, `gary-wm-cli/src/framing.rs`): `AppMachine` quit patience & abort retry, `doctor` all checks & exit codes, `--recover-parked` PID reuse check & cascade clamp, `gary-wm-cli` exact 64 KiB / 65537-byte / 1 MiB / BOM / kqueue stdout-EOF framing.
