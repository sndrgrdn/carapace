# Gary WM glossary

Gary WM is a macOS tiling window manager built for the Gary ecosystem. Use these canonical terms across code, docs, and tests, and avoid the listed alternatives.

## Architecture and runtime

**Daemon**:
The AppKit background process (`gary-wm-daemon`) that runs the `Wm` core against macOS (`pkg/gary_wm/macos`), serves the Unix domain socket, manages borders/overlays, and spawns the crash-recovery watchdog.
_Avoid_: Server, agent, app process

**CLI**:
The zero-AppKit command-line frontend (`gary-wm`) that talks to the Daemon over the Unix domain socket, streams `subscribe` notices, and launches the Daemon when requested.
_Avoid_: Frontend, tool, wrapper

**Core**:
The pure (`caps: []`) window manager engine in `pkg/gary_wm/core` owning `Wm`, all explicit state machines (`M0`–`M35`), the `Observe` effect bundle, and the deterministic `sim` test harness.
_Avoid_: Engine, backend, controller

**Observe**:
The algebraic effect bundle (`Clock`, `WindowServer`, `Displays`, `Pointer`, `Apps`, `Settings`, `AxQuery`) through which the Core reads synchronous platform state.
_Avoid_: Platform trait, OS adapter, bridge

**Effect**:
A pure value returned by `Wm.step` instructing the Daemon shell to perform asynchronous I/O, arm/cancel timers, update borders/covers/overlays, reply to a command, or emit a notice.
_Avoid_: Action, command, side effect

**Permit**:
A monotonically increasing write-gate token issued by `FrameWrites` (`Layout`, `Overview`, `Restoration`) and checked immediately before every Accessibility frame write so stale passes cannot move windows during Mission Control, sleep, or disable/restore.
_Avoid_: Epoch, generation, lock

## Displays, workspaces, and windows

**Display**:
A connected physical or virtual monitor identified by `DisplayUuid`, with a full `frame`, a `visible_area`, a `backing_scale`, and read-only native `Space` snapshots.
_Avoid_: Screen, monitor

**Virtual Workspace**:
A numbered workspace (`1..=workspaces`) managed purely by `VirtualWorkspaces` (`M25`) on a Display's primary native `User` Space by showing the active workspace's windows and parking hidden workspaces' windows off-screen.
_Avoid_: Space, desktop, tag

**Native Space**:
A macOS WindowServer Space (`User`, `Fullscreen`, or `System`) observed read-only via SkyLight to detect native fullscreen and secondary native Desktop Spaces (`DisplaySuspension`).
_Avoid_: Workspace, mission control space

**Parking**:
Moving hidden Virtual Workspace windows to minimal-bleed off-screen coordinates managed by `ParkTable` (`M26`), protected by corner sliver **Covers** and fight-back detection.
_Avoid_: Hiding, minimizing, stashing

**Cover**:
A thin overlay strip placed over the visible sliver of a parked window at a Display edge (`Effect.Covers`) while tiling is active and Overview is closed.
_Avoid_: Mask, blocker, curtain

**Overview**:
macOS Mission Control (window level 19) or Show Desktop (window level 18), tracked by `OverviewState` (`M5`) with a 350 ms exit settle period (`OverviewSettle`).
_Avoid_: Expose, mission control mode

**Border**:
A GPU `CALayer` overlay panel (`BorderWindow`, `M21`–`M22`) tracking the active tiled or floating window's frame, corner radius, and theme color.
_Avoid_: Outline, highlight, frame

**Swipe Curtain**:
The 120fps `CALayer` overlay (`SwipeTransition`, `M18`) driven by `ScreenCaptureKit` workspace and wallpaper snapshots during multi-finger trackpad workspace swipes.
_Avoid_: Transition window, screenshot overlay

**Recovery Journal**:
The crash-safe `journal.json` file (`M30`–`M31`, written atomically with `F_FULLFSYNC` and a pre-park write-ahead) storing `bootSessionUUID`, per-window original frames, and active Virtual Workspaces for disable, quit, restart, and `--recover-parked` watchdog restoration.
_Avoid_: State file, checkpoint, backup

**Close Watch**:
The `CloseWatch` (`M34`) 16 ms `window_alpha` monitor armed only on close-capable inputs (`Cmd+W`, `Cmd+Q`, `Ctrl+D`, `Return`, or top-left titlebar click) to hide borders and retile siblings early as a closing window fades out.
_Avoid_: Fade detector, close poll
