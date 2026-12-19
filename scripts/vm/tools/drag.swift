// drag <x1> <y1> <x2> <y2> [hold-ms]: press at x1,y1, drag in steps to x2,y2, hold the button down for hold-ms
// (default 200) and release, as a hand moving a window by its title bar. Built and run inside the VM guest only.
import CoreGraphics
import Foundation

let a = CommandLine.arguments.dropFirst().compactMap { Double($0) }
let (from, to) = (CGPoint(x: a[0], y: a[1]), CGPoint(x: a[2], y: a[3]))
let hold = a.count > 4 ? useconds_t(a[4] * 1000) : 200_000
// As click: the button events carry a click state, from a HID-state source.
let source = CGEventSource(stateID: .hidSystemState)
func post(_ type: CGEventType, _ p: CGPoint) {
    let event = CGEvent(mouseEventSource: source, mouseType: type, mouseCursorPosition: p, mouseButton: .left)!
    event.flags = []
    event.setIntegerValueField(.mouseEventClickState, value: 1)
    event.post(tap: .cghidEventTap)
}
post(.mouseMoved, from); usleep(100_000)
post(.leftMouseDown, from); usleep(100_000)
for i in 1...20 {
    let t = Double(i) / 20
    post(.leftMouseDragged, CGPoint(x: from.x + (to.x - from.x) * t, y: from.y + (to.y - from.y) * t)); usleep(16_000)
}
usleep(hold)
post(.leftMouseUp, to)
