// Inspect only the presence and size of our own desktop window.
import CoreGraphics
import Foundation

guard let pid = Int(CommandLine.arguments[1]) else { exit(2) }
for _ in 0..<60 {
    let windows = CGWindowListCopyWindowInfo(.optionOnScreenOnly, kCGNullWindowID) as? [[String: Any]] ?? []
    for window in windows {
        guard window[kCGWindowOwnerPID as String] as? Int == pid,
              window[kCGWindowLayer as String] as? Int == 0,
              let bounds = window[kCGWindowBounds as String] as? [String: NSNumber],
              let width = bounds["Width"], let height = bounds["Height"],
              width.intValue >= 600, height.intValue >= 350 else { continue }
        print("Native editor window visible (\(width) x \(height))")
        exit(0)
    }
    Thread.sleep(forTimeInterval: 0.5)
}
exit(1)
