// click <x> <y> [click]: moves the pointer to x,y (top-left origin) and, with a third argument, clicks there.
// Built and run inside the VM guest only. As upstream's /tmp/click.
import CoreGraphics
import Foundation

let p = CGPoint(x: Double(CommandLine.arguments[1])!, y: Double(CommandLine.arguments[2])!)
// A click with no click state (and no HID-state source) moves the pointer on macOS 27 but activates nothing.
let source = CGEventSource(stateID: .hidSystemState)
func post(_ t: CGEventType) {
    guard let event = CGEvent(mouseEventSource: source, mouseType: t, mouseCursorPosition: p, mouseButton: .left)
    else { return }
    event.flags = []
    event.setIntegerValueField(.mouseEventClickState, value: 1)
    event.post(tap: .cghidEventTap)
}
for _ in 0..<4 { post(.mouseMoved); usleep(250_000) }
if CommandLine.arguments.count > 3 { post(.leftMouseDown); usleep(80_000); post(.leftMouseUp) }
