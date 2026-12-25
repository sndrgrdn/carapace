# Border development

Carapace draws window borders as single GPU-composited panels in WindowServer's Metal pipeline rather than per-edge CoreGraphics bitmaps on the CPU.

## Architecture

- **Overlay panel (`OverlayPanel`).** A transparent, click-through, non-activating `NSPanel` subclass in [`pkg/carapace/macos/native/carapace_overlays.m`](../pkg/carapace/macos/native/carapace_overlays.m) (ARC C23, compiled with `-Werror`). It overrides `constrainFrameRect:toScreen:` to return the requested frame verbatim so AppKit never clamps borders below the menu bar.
- **GPU border rendering.** Each panel's backing `CALayer` sets `cornerCurve = kCACornerCurveContinuous`, `cornerRadius`, `borderWidth`, and `borderColor` inside a disabled-action `CATransaction`. No CPU `drawRect:` bitmap is allocated or redrawn.
- **Explicit state machine (`BorderPanelMachine`).** [`pkg/carapace/macos/borders_covers.blood`](../pkg/carapace/macos/borders_covers.blood) contains zero `unsafe` code. `BorderPanelMachine` owns `Created`, `Hidden(PanelSnapshot)`, and `Shown(PanelSnapshot)` states, returns ordered `BorderPanelEffects` (`BorderPanelEffect` values), and checks `check_invariants()`.
- **Linear OS handle (`BorderPanel`).** `BorderPanel` in [`pkg/carapace/macos/borders_covers.blood`](../pkg/carapace/macos/borders_covers.blood) wraps the native panel handle via the `MacOverlays` extern service (`carapace_mac_border_panel_*`) and tears down explicitly through `BorderPanel.close(move bp)`.
- **AppKit and SkyLight updates.**
  - Visibility and Z-order (`order = 'above'` or `'below'`) go through AppKit (`orderWindow:relativeTo:` and `orderOut:`) so macOS 27's `NSWMWindowCoordinator` honors both stacking orders.
  - Unfocused color or width restyling on an already-shown border uses `BorderRequest.Restyle` (`BorderPanelEvent.Restyle`), which updates the `CALayer` without calling `orderWindow:relativeTo:`.
  - 120 Hz follow moves during animations and drags use `SLSTransactionMoveWindowWithGroup`, resolved dynamically via `dlopen(RTLD_NOLOAD)` and `dlsym` in [`pkg/carapace/macos/native/carapace_spi.m`](../pkg/carapace/macos/native/carapace_spi.m). `BorderPanelMachine` tracks AppKit's cached frame separately from WindowServer's moved origin so a later hide and show never snaps back to a pre-drag coordinate.

## Verification

1. **Unit tests and `pkg/verify` models.** [`pkg/carapace/macos/macos_tests.blood`](../pkg/carapace/macos/macos_tests.blood) drives `BorderPanelMachine` against a simulated macOS 27 AppKit and WindowServer model where async SkyLight moves diverge from AppKit's cached frame. Run it with `blood test pkg/carapace/macos/macos_tests.blood`, or with sanitizers via `just asan-macos` and `just ubsan-macos`.
2. **Core border manager.** [`pkg/carapace/core/borders.blood`](../pkg/carapace/core/borders.blood) checks border visibility, parking suppression, and focus-sync invariants across simulated workspaces. Run it with `blood test pkg/carapace/core`.
3. **Benchmarks.** [`pkg/carapace/macos/borders_bench.blood`](../pkg/carapace/macos/borders_bench.blood) measures border state transitions and geometry fitting under `blood bench`.
4. **Live compositing.** Check visual alignment, stacking order (`above` and `below`), Light and Dark appearance transitions, and 120 Hz drag and animation sync inside a disposable macOS 27 VM (`scripts/vm-check.sh`) or on hardware.
