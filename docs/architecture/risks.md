# Risks

## Timing- and order-dependent behaviour

| # | Behaviour | Handling |
|---|---|---|
| R1 | Observer order of window and display models fans out synchronously; changing it alters who sees partial state | Fixed dispatch order in the root (`events.md` rule 4) |
| R2 | Coalescing work (border flush in `Wm::settle`, deferred rule commands) must run after state updates | Border flush runs directly at the end of `Wm::settle`; deferred rule commands use zero-delay timers (`TimerKind::Later`) delivered after already-queued inputs |
| R3 | Blocking waits on main (config reload, title reads, restore) would stall taps and menu input | `Phase::Busy` queues unrelated inputs and replays them in arrival order once the operation finishes |
| R4 | Tap thread to main hops race against main-thread notifications (app switcher commit vs app activation) | Single ordered input queue; `sim` lanes test interleavings explicitly |
| R5 | Grace windows and timeouts (arrival 300 ms, gone 300 ms, window grace 250 ms, pending follow 1,750 ms, app switcher 350 ms, own activation 300 ms, throttle 50 ms, focus claim 500 ms, refocus 150 ms, tab 250 ms, settle 100 ms, classification 1 s / 200 ms, border refocus 20 ms, focus sync 20 ms, hooks 50 ms, park settle grace 250 ms / repeat window 350 ms / unhide grace 200 ms, save 0.5 s, trust 1 s, refresh 0.5 s, tilers 5 s, drag poll 50 ms, animator watchdog 1 s / 2 s) | Explicit constants in each module |
| R6 | Re-tracking windows on config reload decides tree insertion order | Iterate in deterministic `WindowId` order |
| R7 | Workspace iteration during display fit | Sorted by `WorkspaceNumber`; per-workspace effects are independent |
| R8 | `coord_move_tree` updates placements while walking workspaces | Collect updates before mutating placements |
| R9 | Display topology reconciliation across multiple displays | Sorted by `DisplayUuid` via `BTreeMap` |
| R10 | Multiple tab candidates waiting on the same host | Deterministic smallest `WindowId` |
| R11 | Parking multiple windows on workspace switch | Back-to-front order (`parking::order_back_to_front`) after incoming visible windows are scheduled |
| R12 | Mission Control detection compares window frames against `NSScreen` point sizes | `WindowServer::screen_sizes()` provides display sizes in points |
| R13 | Apps fighting back against off-screen parking coordinates | `ParkTable` re-parks up to 3 strikes outside the repeat window, then emits `RehomeToVisible` |
| R14 | `SkyKind::WindowDestroy` fires both on window close and when leaving a native Space (e.g., native fullscreen) | Re-read `window()` on destroy to distinguish Space transitions from closes |

## Not verifiable without a live system

- SkyLight event semantics (1326, ordering of create/order-in, front-app events from WindowManager).
- AX timing and Electron/Chromium quirks (no `AXWindowNumber`; main vs focused window).
- AppKit off-screen window clamping behaviour per app and multi-monitor L-shaped edge clamping.
- Ghostty/Terminal native tab ordering and the 250 ms tab windows.
- Display-link cadence after sleep and with ProMotion.
- Whether `keyboard_window`'s 0.25 s bound is enough on a loaded machine.
