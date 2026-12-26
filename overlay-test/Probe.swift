import AppKit
import SwiftUI
/// Clicks and drags the captions with made-up mouse events sent straight to the panel, so the real
/// mouse is never touched.
enum Probe {
    static let out = ProcessInfo.processInfo.environment["PROBE_OUT"]!
    static var mouse = NSPoint.zero
    /// REAL=1 moves the real mouse (for a machine nobody is using).
    static let real = ProcessInfo.processInfo.environment["REAL"] == "1"
    static var panels: [FloatingPanel] { NSApp.windows.compactMap { $0 as? FloatingPanel }.filter(\.isVisible) }
    static var panel: FloatingPanel? { panels.first }
    static func say(_ s: String) { FileHandle.standardError.write(("PROBE " + s + "\n").data(using: .utf8)!) }
    static func state(_ what: String) {
        guard let p = panel else { return say("\(what): panel NOT VISIBLE") }
        say("\(what): visible, frame \(p.frame), key \(p.isKeyWindow)")
        guard let v = p.contentView, let rep = v.bitmapImageRepForCachingDisplay(in: v.bounds) else { return }
        v.cacheDisplay(in: v.bounds, to: rep)
        let name = what.replacingOccurrences(of: " ", with: "-")
        try? rep.representation(using: .png, properties: [:])?.write(to: URL(fileURLWithPath: "\(out)/\(name).png"))
    }
    static func send(_ t: NSEvent.EventType, _ at: NSPoint, _ p: NSWindow) {
        mouse = p.convertPoint(toScreen: at)
        if real {
            let q = CGPoint(x: mouse.x, y: NSScreen.screens[0].frame.maxY - mouse.y)
            func post(_ k: CGEventType) { CGEvent(mouseEventSource: nil, mouseType: k, mouseCursorPosition: q, mouseButton: .left)?.post(tap: .cghidEventTap) }
            switch t {
            case .leftMouseDown: post(.mouseMoved); usleep(30_000); post(.leftMouseDown)
            case .leftMouseDragged: post(.leftMouseDragged)
            default: post(.leftMouseUp)
            }
            return
        }
        if let e = NSEvent.mouseEvent(with: t, location: at, modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime,
                                      windowNumber: p.windowNumber, context: nil, eventNumber: 1, clickCount: 1, pressure: t == .leftMouseUp ? 0 : 1) {
            NSApp.sendEvent(e)
        }
    }
    /// From the top right corner of the panel.
    static func click(right: CGFloat, top: CGFloat) {
        guard let p = panel else { return say("click: no panel") }
        let at = NSPoint(x: p.frame.width - right, y: p.frame.height - top)
        let hit = p.contentView?.hitTest(at)
        say("click at \(at) hits \(hit.map { String(describing: type(of: $0)).prefix(40) } ?? "nothing"), movesWindow \(hit?.mouseDownCanMoveWindow ?? false), firstMouse \(hit?.acceptsFirstMouse(for: nil) ?? false)")
        send(.leftMouseDown, at, p)
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.08) { send(.leftMouseUp, at, p) }
    }
    /// Drags by (dx, dy) over a second, while the captions keep updating.
    static func drag(right: CGFloat, top: CGFloat, dx: CGFloat, dy: CGFloat) {
        guard let p = panel else { return say("drag: no panel") }
        let start = NSPoint(x: p.frame.width - right, y: p.frame.height - top)
        let from = p.convertPoint(toScreen: start)
        send(.leftMouseDown, start, p)
        for i in 1...20 {
            DispatchQueue.main.asyncAfter(deadline: .now() + Double(i) * 0.05) {
                let s = NSPoint(x: from.x + dx * CGFloat(i) / 20, y: from.y + dy * CGFloat(i) / 20)
                send(.leftMouseDragged, p.convertPoint(fromScreen: s), p)
                if i == 20 { send(.leftMouseUp, p.convertPoint(fromScreen: s), p) }
            }
        }
    }
    static func start() {
        say("real mouse \(real), may post events \(CGPreflightPostEventAccess()), screen \(NSScreen.main?.frame ?? .zero)")
        let steps: [(Double, () -> Void)] = [
            (3, { state("1 start") }),
            (3.2, { drag(right: 250, top: 33, dx: -300, dy: 250) }), (5, { state("2 dragged by the title, expect -300 +250") }),
            (5.2, { drag(right: 28.5, top: 33, dx: 50, dy: 50) }), (7, { state("3 dragged by the x, expect +50 +50 and still open") }),
            (7.2, { click(right: 45.5, top: 33) }), (8, { state("4 minus clicked, expect small, same top left") }),
            (8.2, { click(right: 45.5, top: 33) }), (9, { state("5 plus clicked, expect full size") }),
            (9.2, { click(right: 28.5, top: 33) }), (10, { state("6 x clicked, expect not visible") }),
            (15.5, { state("7 after sharing the screen, expect not visible") }),
            (20, { state("8 next call, expect visible where it was dragged") }),
            (23, { state("9 dictation pill") ; if let p = panels.first(where: { $0.frame.midX == panels.map(\.frame.midX).max() }) { _ = p } }),
            (23.2, { pillDone() }),
            (25, { say("finished"); exit(0) }),
        ]
        for (t, f) in steps { DispatchQueue.main.asyncAfter(deadline: .now() + t, execute: f) }
    }
    static func pillDone() {
        guard let p = panels.first(where: { $0.frame.height < 80 && abs($0.frame.midX - (NSScreen.main?.visibleFrame.midX ?? 0)) < 2 }) else { return say("no pill") }
        let at = NSPoint(x: p.frame.width - 45, y: p.frame.height / 2)
        say("pill \(p.frame): clicking Done (engine.log says if it arrived)")
        send(.leftMouseDown, at, p)
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.08) { send(.leftMouseUp, at, p) }
    }
}
