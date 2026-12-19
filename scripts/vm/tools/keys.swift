// keys <keycode> [cmd] [alt] [ctrl] [shift] [fn]: one key press with those modifiers, posted to the HID event
// tap of the machine it runs on. Built and run inside the VM guest only (scripts/vm/guest/setup.sh).
import CoreGraphics
import Foundation

let args = CommandLine.arguments.dropFirst()
guard let code = args.first.flatMap({ CGKeyCode($0) }) else {
    FileHandle.standardError.write("usage: keys <keycode> [cmd] [alt] [ctrl] [shift] [fn]\n".data(using: .utf8)!)
    exit(2)
}
var flags: CGEventFlags = []
for word in args.dropFirst() {
    switch word {
    case "cmd": flags.insert(.maskCommand)
    case "alt": flags.insert(.maskAlternate)
    case "ctrl": flags.insert(.maskControl)
    case "shift": flags.insert(.maskShift)
    case "fn": flags.insert(.maskSecondaryFn)
    default: break
    }
}
for down in [true, false] {
    let event = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: down)!
    event.flags = flags
    event.post(tap: .cghidEventTap)
    usleep(50_000)
}
if !flags.isEmpty, let clear = CGEvent(source: nil) {
    clear.type = .flagsChanged
    clear.flags = []
    clear.post(tap: .cghidEventTap)
    usleep(50_000)
}
