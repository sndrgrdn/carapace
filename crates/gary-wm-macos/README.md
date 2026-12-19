# gary-wm-macos

Safe wrappers over all macOS APIs Gary WM calls: Accessibility, AppKit, private SkyLight/CGS SPI,
event taps, CFRunLoop sources and timers, displays, the cursor, the window list, kqueue file and
signal watching, clocks, and process lookups.

All `unsafe` FFI and Objective-C/CoreFoundation/SkyLight handles stay inside this crate so
`crates/gary-wm` remains `#![forbid(unsafe_code)]`.

## Modules

| Module | Wraps | Thread rules |
|---|---|---|
| `appkit` | `NSBundle`, `NSApplication`/delegate/login item/UserDefaults, `NSWorkspace`/`NSScreen`/`NSRunningApplication`, `AppearanceObserver`, `CADisplayLink`, status bar menu, onboarding window, placeholder panels | main thread (`MainThread`) unless noted |
| `ax` | `AXUIElement` attributes, actions and timeouts, `AXValue`, `AXError`, all-apps trust check, `_AXUIElementGetWindow` | `AxElement` is `Send + Sync` |
| `spi` | Private SkyLight/CGS `Connection`, WindowServer `EventSubscription`, `Border` windows, Space operations, Mach-O symbol resolution, private AX/TCC checks | `EventSubscription` and `switch` take `MainThread`; `Connection` is `Copy` |
| `event_tap` | `CGEventTapCreate`/`Enable`, the tap state machine, kinds, masks and placement | `EventTap` is bound to the run loop of the thread that made it |
| `events` | `CGEventSource` input state: button, flags counters, seconds since the last event | any thread |
| `run_loop` | `CFRunLoop`, a version-0 source as a mailbox, `CFRunLoopTimer` | `RunLoop`, `Mailbox`, `Timer` are thread-bound; `MailboxSender` crosses threads |
| `display` | the online list, bounds, main/online/active flags | any thread |
| `cursor` | location (`CGEventCreate` + `CGEventGetLocation`) | any thread |
| `window_list` | `CGWindowListCopyWindowInfo` | any thread |
| `fs_watch` | kqueue `EVFILT_VNODE` (`O_EVTONLY`) with a watch thread and `O_EVTONLY` identity probe | `FsWatcher` is `Clone + Send + Sync` |
| `signals` | `sigaction(SIG_IGN)` plus kqueue `EVFILT_SIGNAL`, and the child-signal reset | `SignalWatcher` is `Send + Sync` |
| `process` | `getpid`, `kill(pid, 0)`, `proc_listallpids`, `proc_name`, `fstat`/`stat`, `dup2`, `CFPreferencesCopyAppValue`, thread quality of service | any thread |
| `time` | `CLOCK_UPTIME_RAW` uptime nanoseconds and `CLOCK_REALTIME`/`localtime_r` timestamps | any thread |

## Callbacks

No handler unwinds into C or Objective-C: every trampoline runs its handler through a panic guard,
keeps a `CallbackPanic` for the handle's `take_panics`, and takes its own reference to the callback
context for the whole call-out, so a handler may drop its own handle.
