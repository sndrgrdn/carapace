// windows [pid]: the on-screen windows (of that process, else all) as one JSON array, front to back:
// {"id", "pid", "owner", "layer", "alpha", "x", "y", "w", "h"} in global top-left points. Reads the window list
// only, no window contents, so it needs no Screen Recording grant. Built and run inside the VM guest only.
import CoreGraphics
import Foundation

let only = CommandLine.arguments.dropFirst().first.flatMap { Int32($0) }
let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID)
    as? [[String: Any]] ?? []
var out: [[String: Any]] = []
for info in list {
    let pid = (info[kCGWindowOwnerPID as String] as? NSNumber)?.int32Value ?? -1
    if let only, pid != only { continue }
    let bounds = info[kCGWindowBounds as String] as? [String: Any] ?? [:]
    func number(_ key: String) -> Double { (bounds[key] as? NSNumber)?.doubleValue ?? 0 }
    out.append([
        "id": (info[kCGWindowNumber as String] as? NSNumber)?.intValue ?? 0,
        "pid": Int(pid),
        "owner": info[kCGWindowOwnerName as String] as? String ?? "",
        "layer": (info[kCGWindowLayer as String] as? NSNumber)?.intValue ?? 0,
        "alpha": (info[kCGWindowAlpha as String] as? NSNumber)?.doubleValue ?? 1,
        "x": number("X"), "y": number("Y"), "w": number("Width"), "h": number("Height"),
    ])
}
let data = try JSONSerialization.data(withJSONObject: out, options: [.sortedKeys])
FileHandle.standardOutput.write(data)
FileHandle.standardOutput.write("\n".data(using: .utf8)!)
