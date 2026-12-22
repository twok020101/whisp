import AppKit
import SwiftUI

@main
struct WhispApp: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) var delegate
    @StateObject private var m = AppModel.shared

    var body: some Scene {
        MenuBarExtra {
            MenuBarMenu().environmentObject(m)
        } label: {
            MenuBarLabel().environmentObject(m)
        }
        .menuBarExtraStyle(.window)

        Window("whisp", id: "main") {
            MainWindow().environmentObject(m)
                .frame(minWidth: 900, minHeight: 600)
        }
        .windowStyle(.hiddenTitleBar)
        .defaultSize(width: 1050, height: 700)
        .commands {
            CommandGroup(replacing: .newItem) {}
            CommandGroup(after: .appSettings) {
                Button("Settings…") { m.screen = .settings; m.openWindow?() }.keyboardShortcut(",")
            }
        }
    }
}

final class AppDelegate: NSObject, NSApplicationDelegate {
    func applicationDidFinishLaunching(_ note: Notification) {
        Dock.apply(windowOpen: false)
        AppModel.shared.start()
        // The first time (or when something is missing), open the window on Setup.
        DispatchQueue.main.asyncAfter(deadline: .now() + 1.5) {
            let m = AppModel.shared
            if !UserDefaults.standard.bool(forKey: "setupDone") || m.needsSetup {
                m.openWindow?()
            }
        }
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { false }

    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows: Bool) -> Bool {
        AppModel.shared.openWindow?()
        return true
    }

    func applicationWillTerminate(_ note: Notification) {
        AppModel.shared.engine.stop()
    }
}

/// The Dock icon shows only while whisp's window is open (unless Settings says otherwise).
enum Dock {
    static var mode: String { UserDefaults.standard.string(forKey: "dockIcon") ?? "window" }
    static func apply(windowOpen: Bool) {
        let regular = mode == "always" || (mode == "window" && windowOpen)
        NSApp.setActivationPolicy(regular ? .regular : .accessory)
        if regular && windowOpen { NSApp.activate(ignoringOtherApps: true) }
    }
}

/// The menu bar icon: the mark, with a dot while recording a call or dictating.
struct MenuBarLabel: View {
    @EnvironmentObject var m: AppModel
    @Environment(\.openWindow) private var openWindow

    var body: some View {
        Group {
            if m.meeting != nil {
                Image(systemName: "record.circle").symbolRenderingMode(.hierarchical)
            } else if m.dictating {
                Image(systemName: "waveform")
            } else {
                Image(nsImage: MarkShape.menuBarImage())
            }
        }
            .onAppear {
                m.openWindow = { openWindow(id: "main"); NSApp.activate(ignoringOtherApps: true) }
            }
    }
}

struct MenuBarMenu: View {
    @EnvironmentObject var m: AppModel
    @Environment(\.openWindow) private var openWindow
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 8) {
                Circle().fill(m.connected && m.ready ? Night.ready : Night.pillIdle).frame(width: 6, height: 6)
                Text(headline).font(Night.font(12)).foregroundStyle(Night.innerTitle)
            }
            .padding(.horizontal, 16).padding(.vertical, 12)
            Divider().overlay(Night.rule)
            VStack(spacing: 2) {
                item(m.meeting == nil ? "Start meeting notes" : "Stop meeting notes", shortcut: describe(m.setting("meeting", "hotkey"))) { m.toggleMeeting() }
                if m.meeting?.room != true {
                    item(m.meeting == nil ? "Start room meeting" : "Record the room too", shortcut: "") { m.recordRoom() }
                }
                item(m.dictating ? "Finish dictation" : "Dictate", shortcut: "hold " + describe(m.setting("dictation", "hotkey"))) { m.dictate() }
                if m.agentOn {
                    item("Ask whisp", shortcut: "hold " + describe(m.setting("agent", "hotkey"))) { m.agentListen() }
                }
            }.padding(6)
            Divider().overlay(Night.rule)
            HStack {
                Text("Agent").font(Night.font(12)).foregroundStyle(Night.innerTitle)
                Spacer()
                Toggle("", isOn: Binding(get: { m.agentOn }, set: { m.setAgent($0) })).toggleStyle(.switch).controlSize(.mini).labelsHidden()
            }.padding(.horizontal, 16).padding(.vertical, 8)
            Divider().overlay(Night.rule)
            VStack(spacing: 2) {
                if m.needsSetup {
                    item("Finish setup", shortcut: "") { m.showSetup = true; open(.home) }
                }
                item("Open whisp", shortcut: "⌘O") { open(.home) }
                item("Settings…", shortcut: "⌘,") { open(.settings) }
            }.padding(6)
            Divider().overlay(Night.rule)
            HStack {
                Text(footer).font(Night.font(10)).foregroundStyle(Night.innerMeta)
                Spacer()
                Button("Quit") { NSApp.terminate(nil) }.buttonStyle(.plain).font(Night.font(10)).foregroundStyle(Night.innerMeta)
                    .keyboardShortcut("q")
            }.padding(.horizontal, 16).padding(.vertical, 10)
        }
        .frame(width: 290)
        .background(Night.card)
    }

    private var headline: String {
        if !m.connected { return "Starting…" }
        if !m.ready { return "Finish setup in the window" }
        if let meet = m.meeting { return "Recording “\(meet.title)”" }
        if m.dictating { return "Dictating" }
        return m.agentOn && m.wakeWord ? "Listening for “wisp”" : "Ready"
    }

    private var footer: String {
        let mem = m.memoryMB.map { String(format: "%.0f MB", $0) } ?? "—"
        return "Engine \(mem)" + (m.version.isEmpty ? "" : " · \(m.version)")
    }

    private func open(_ s: Screen) {
        m.screen = s
        openWindow(id: "main")
        NSApp.activate(ignoringOtherApps: true)
        dismiss()
    }

    private func item(_ title: String, shortcut: String, action: @escaping () -> Void) -> some View {
        MenuRow(title: title, shortcut: shortcut) { action(); dismiss() }
    }
}

struct MenuRow: View {
    var title: String
    var shortcut: String
    var action: () -> Void
    @State private var hover = false
    var body: some View {
        Button(action: action) {
            HStack {
                Text(title).font(Night.font(12)).foregroundStyle(Night.innerTitle)
                Spacer()
                Text(shortcut).font(Night.font(11)).foregroundStyle(Night.innerMeta)
            }
            .padding(.horizontal, 10).padding(.vertical, 6)
            .background(RoundedRectangle(cornerRadius: 6).fill(hover ? Night.innerCard : .clear))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { hover = $0 }
    }
}

/// "right_option" → "Right ⌥", "ctrl+option+m" → "⌃⌥M".
func describe(_ hotkey: Any?) -> String {
    guard let s = hotkey as? String, !s.isEmpty else { return "off" }
    let names = ["right_option": "Right ⌥", "right_alt": "Right ⌥", "right_command": "Right ⌘", "right_cmd": "Right ⌘",
                 "right_control": "Right ⌃", "right_ctrl": "Right ⌃", "right_shift": "Right ⇧", "fn": "fn", "globe": "🌐"]
    if let n = names[s] { return n }
    let sym = ["ctrl": "⌃", "control": "⌃", "option": "⌥", "alt": "⌥", "cmd": "⌘", "command": "⌘", "shift": "⇧", "space": "Space"]
    return s.split(separator: "+").map { sym[String($0)] ?? $0.uppercased() }.joined()
}
