# Border development

Gary WM draws window borders as single GPU-composited panels in WindowServer's Metal pipeline rather than per-edge CoreGraphics bitmaps on the CPU.

## Architecture

- **Overlay panel (`OverlayPanel`).** A transparent, click-through, non-activating `NSPanel` subclass in [`crates/gary-wm-macos/src/appkit/border_panel/mod.rs`](../crates/gary-wm-macos/src/appkit/border_panel/mod.rs). It overrides `constrainFrameRect:toScreen:` to return the requested frame verbatim so AppKit never clamps borders below the menu bar.
- **GPU border rendering.** Each panel's backing `CALayer` sets `cornerCurve = "continuous"`, `cornerRadius`, `borderWidth`, and `borderColor` inside a disabled-action `CATransaction`. No CPU `drawRect:` bitmap is allocated or redrawn.
- **Explicit state machine (`BorderPanelMachine`).** [`crates/gary-wm-macos/src/appkit/border_panel/machine.rs`](../crates/gary-wm-macos/src/appkit/border_panel/machine.rs) is `#![forbid(unsafe_code)]`. It owns `Created`, `Hidden(PanelSnapshot)`, and `Shown(PanelSnapshot)` states, returns ordered `BorderPanelEffect` values, and checks `check_invariants()`.
- **AppKit and SkyLight updates.**
  - Visibility and Z-order (`order = 'above'` or `'below'`) go through AppKit (`orderWindow:relativeTo:` and `orderOut:`) so macOS 27's `NSWMWindowCoordinator` honors both stacking orders.
  - Unfocused color or width restyling on an already-shown border uses `BorderRequest::Restyle` (`BorderPanelEvent::Restyle`), which updates the `CALayer` without calling `orderWindow:relativeTo:`.
  - 120 Hz follow moves during animations and drags use `SLSTransactionMoveWindowWithGroup` via [`crates/gary-wm-macos/src/spi/borders.rs`](../crates/gary-wm-macos/src/spi/borders.rs). `BorderPanelMachine` tracks AppKit's cached frame separately from WindowServer's moved origin so a later hide and show never snaps back to a pre-drag coordinate.

## Verification

1. **Unit and Tear models.** [`tools/tear-models/src/border_panel_os.rs`](../tools/tear-models/src/border_panel_os.rs) drives `BorderPanelMachine` against a simulated macOS 27 AppKit and WindowServer model where async SkyLight moves diverge from AppKit's cached frame. Run it with `just tear`.
2. **Core border manager.** [`crates/gary-wm-core/src/borders.rs`](../crates/gary-wm-core/src/borders.rs) checks border visibility, parking suppression, and focus-sync invariants across simulated workspaces.
3. **Live compositing.** Check visual alignment, stacking order (`above` and `below`), Light and Dark appearance transitions, and 120 Hz drag and animation sync inside a disposable macOS 27 VM (`just vm-check`) or on hardware.
