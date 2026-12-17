import AppKit
import Combine
import SwiftUI

struct SettingsView: View {
    @EnvironmentObject var m: AppModel
    @State private var section = "General"
    private let sections = ["General", "Shortcuts", "Dictation", "Meetings", "Agent", "Models", "Privacy & data", "Updates"]

    var body: some View {
        VStack(alignment: .leading, spacing: 20) {
            PageTitle(title: "Settings")
            HStack(alignment: .top, spacing: 24) {
                VStack(alignment: .leading, spacing: 4) {
                    ForEach(sections, id: \.self) { s in
                        Button { section = s } label: {
                            Text(s).font(Night.font(12)).foregroundStyle(section == s ? Night.activeTab : Night.winText)
                                .padding(.horizontal, 10).padding(.vertical, 7)
                                .frame(maxWidth: .infinity, alignment: .leading)
                                .background(RoundedRectangle(cornerRadius: 8).fill(section == s ? Night.innerCard : .clear))
                                .contentShape(Rectangle())
                        }.buttonStyle(.plain)
                    }
                }
                .frame(width: 150)
                VStack(alignment: .leading, spacing: 20) { page }
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        .onAppear { m.refreshConfig() }
    }

    @ViewBuilder private var page: some View {
        switch section {
        case "General":
            Group_ {
                Row("Open at login", "whisp starts in the menu bar when you log in") {
                    Toggle("", isOn: Binding(get: { m.launchAtLogin }, set: { m.launchAtLogin = $0 })).labelsHidden()
                }
                Row("Dock icon", "Shown only while this window is open") {
                    Seg(options: [("window", "With window"), ("always", "Always"), ("never", "Never")],
                        selection: Binding(get: { Dock.mode }, set: { UserDefaults.standard.set($0, forKey: "dockIcon"); Dock.apply(windowOpen: true); m.objectWillChange.send() }))
                }
                Row("Pill while dictating", "The floating pill with your words as you speak") {
                    flag("dictation", "overlay")
                }
                Row("Captions during calls", "Hidden on their own while you share your screen") {
                    flag("meeting", "captions")
                }
            }
            memory
        case "Shortcuts":
            Group_ {
                Row("Dictate", "Hold, speak, let go to paste. Tap for hands-free.") { keyPicker("dictation", "hotkey") }
                Row("Ask whisp", "Or say “wisp”") { keyPicker("agent", "hotkey") }
                Row("Start or stop meeting notes", "Teams calls start on their own") {
                    TextField("", text: text("meeting", "hotkey")).textFieldStyle(.roundedBorder).frame(width: 140).font(Night.font(12))
                }
            }
            note("Shortcuts take effect after the engine restarts. whisp asks for Input Monitoring the first time.")
        case "Dictation":
            Group_ {
                Row("Language", "Dictation is English unless you change it") {
                    Picker("", selection: text("dictation", "language")) {
                        Text("English").tag("en"); Text("Hindi").tag("hi"); Text("Detect").tag("auto")
                    }.labelsHidden().frame(width: 140)
                }
                Row("Tidy with the model", "Fixes punctuation and filler words with your organization's model") { flag("dictation", "cleanup") }
                Row("Only my voice", "Drops voices behind you (uses your voiceprint)") { flag("dictation", "only_my_voice") }
                Row("Sounds", "A soft tick when the mic opens and closes") { flag("dictation", "sounds") }
                Row("Hands-free stops after", "Seconds of silence") {
                    Stepper(value: number("dictation", "auto_stop_seconds", 2), in: 0.5...10, step: 0.5) {
                        Text(String(format: "%.1f s", (m.setting("dictation", "auto_stop_seconds") as? Double) ?? 2)).font(Night.font(12)).foregroundStyle(Night.innerTitle)
                    }
                }
            }
        case "Meetings":
            Group_ {
                Row("Record Teams calls", "Starts when a call starts, writes notes when it ends") { flag("meeting", "auto_record") }
                Row("Your name", "How you appear in notes, and the name alerts listen for") {
                    TextField("", text: text("meeting", "my_name")).textFieldStyle(.roundedBorder).frame(width: 180).font(Night.font(12))
                }
                Row("Alert when my name comes up", "With a catch-up of what was said") { flag("meeting", "alert_on_name") }
                Row("Tell speakers apart", "Names from Teams captions and voiceprints") { flag("meeting", "speakers") }
                Row("Notes folder", ((m.setting("meeting", "notes_dir") as? String) ?? "").replacingOccurrences(of: NSHomeDirectory(), with: "~")) {
                    Button("Choose…") { chooseFolder() }.buttonStyle(GhostButton())
                }
            }
        case "Agent":
            Group_ {
                Row("Agent", "Acts on your Mac when you ask") {
                    Toggle("", isOn: Binding(get: { m.agentOn }, set: { m.setAgent($0) })).labelsHidden()
                }
                Row("Wake word", "Say “wisp” instead of holding the key") { flag("agent", "wake_word") }
                Row("Talk back", "Answers out loud") { flag("agent", "speak") }
                Row("Ask before", "What it checks with you first") {
                    Picker("", selection: text("agent", "confirm")) {
                        Text("Risky things").tag("risky"); Text("Every change").tag("all"); Text("Nothing").tag("never")
                    }.labelsHidden().frame(width: 150)
                }
                Row("Brain", "Bedrock, or Claude Code when it's signed in") {
                    Picker("", selection: text("agent", "brain")) {
                        Text("Automatic").tag("auto"); Text("Bedrock").tag("bedrock"); Text("Claude Code").tag("claude-code")
                    }.labelsHidden().frame(width: 150)
                }
                Row("Quiet in calls", "Only acts on clear requests while you're unmuted") { flag("agent", "quiet_in_calls") }
            }
            Group_ {
                Row("Model", m.llmModelsError ?? "What it thinks with") {
                    Menu {
                        ForEach(m.llmModels) { model in
                            Button { m.setAgentModel(model) } label: {
                                if model.id == m.agentModelID { Label(model.name, systemImage: "checkmark") } else { Text(model.name) }
                            }
                        }
                    } label: {
                        Text(m.llmModels.first { $0.id == m.agentModelID }?.name ?? (m.agentModelID.isEmpty ? "Choose…" : m.agentModelID))
                            .font(Night.font(11)).lineLimit(1)
                    }
                    .menuStyle(.borderlessButton).fixedSize()
                    .onAppear { if m.llmModels.isEmpty { m.refreshLLMModels() } }
                }
                Row("See the screen", "When an app can't be read as text, a screenshot goes to your model (Bedrock or Claude Code). Needs Screen Recording for Whisp.") {
                    Toggle("", isOn: Binding(get: { (m.setting("agent", "screenshots") as? Bool) ?? false }, set: { on in
                        // Puts Whisp in the Screen Recording list (and asks once), so the agent's screenshots work.
                        if on && !CGPreflightScreenCaptureAccess() { _ = CGRequestScreenCaptureAccess() }
                        m.setAgentSetting("screenshots", on)
                    })).labelsHidden()
                }
                Row("Thinking", "Slower, more careful. Off is faster.") {
                    Toggle("", isOn: Binding(get: { (m.setting("agent", "think") as? Bool) ?? false }, set: { m.setAgentSetting("think", $0) })).labelsHidden()
                }
                Row("Voice", voiceDetail) {
                    Seg(options: [("natural", "Natural"), ("system", "macOS")],
                        selection: Binding(get: { (m.setting("agent", "voice_engine") as? String) ?? "natural" }, set: { m.setAgentSetting("voice_engine", $0) }))
                }
                if m.voice?.supported == true && m.voice?.ready == false {
                    Row("Natural voice", m.voiceError ?? m.voiceDownload ?? "About 1 GB, downloaded once (it starts by itself with the agent). Until then the macOS voice speaks.") {
                        Button("Download") { m.downloadVoice() }.buttonStyle(PrimaryButton()).disabled(m.voiceDownload != nil)
                    }
                }
            }
            .onAppear { m.refreshVoice() }
        case "Models":
            Group_ {
                ForEach(m.models, id: \.self) { f in
                    Row(f.name, f.present ? "Downloaded" : "Missing") {
                        Badge(text: f.present ? "Ready" : "Missing", kind: f.present ? .ready : .live)
                    }
                }
                if m.models.contains(where: { !$0.present }) {
                    Row("Download what's missing", m.download.map { "\(Int($0.done / 1_000_000)) of \(Int($0.total / 1_000_000)) MB" } ?? "") {
                        Button("Download") { m.engine.request("models_pull") }.buttonStyle(PrimaryButton()).disabled(m.download != nil)
                    }
                }
            }
            Group_ {
                Row("Text model", "Cleanup, notes and catch-ups") {
                    Picker("", selection: text("llm", "provider")) {
                        Text("Automatic").tag("auto"); Text("Bedrock").tag("bedrock"); Text("Claude Code").tag("claude-code"); Text("Off").tag("none")
                    }.labelsHidden().frame(width: 150)
                }
                Row("AWS profile", "For Bedrock") {
                    TextField("", text: text("llm", "aws_profile")).textFieldStyle(.roundedBorder).frame(width: 160).font(Night.font(12))
                }
            }
        case "Privacy & data":
            Group_ {
                Row("Speech stays on this Mac", "Whisper runs locally. Only text goes to your organization's model.") { EmptyView() }
                Row("whisp's data folder", "Voiceprints, stats, the agent's record") {
                    Button("Show in Finder") { NSWorkspace.shared.open(Engine.dataDir) }.buttonStyle(GhostButton())
                }
                Row("Engine log", "What the engine wrote") {
                    Button("Show in Finder") { NSWorkspace.shared.activateFileViewerSelecting([Engine.logURL]) }.buttonStyle(GhostButton())
                }
                Row("Send logs", "Zips the last days of logs and your settings to the Desktop. It holds what you dictated: look it over first.") {
                    Button("Make zip") { m.sendLogs() }.buttonStyle(GhostButton())
                }
            }
        default: // Updates
            Group_ {
                Row("Version", m.version.isEmpty ? "—" : m.version) { if let u = m.update { Text(u).font(Night.font(11)).foregroundStyle(Night.innerMeta) } }
                Row("Updates", "New versions come through npm") {
                    Seg(options: [("install", "Install"), ("notify", "Tell me"), ("off", "Off")], selection: text("update", "auto"))
                }
            }
        }
    }

    private var voiceDetail: String {
        guard let v = m.voice else { return "How it talks back" }
        if !v.supported { return "The natural voice needs Apple silicon; the macOS voice speaks here" }
        return v.ready ? "Natural: a lifelike voice on this Mac" : "Natural once downloaded; macOS until then"
    }

    private var memory: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack {
                Text("Memory in use").font(Night.font(12)).foregroundStyle(Night.innerTitle)
                Spacer()
                Text("0% CPU while idle").font(Night.font(10)).foregroundStyle(Night.innerMeta)
            }
            let app = appMemoryMB()
            let engine = m.memoryMB ?? 0
            GeometryReader { g in
                let total = max(1, app + engine)
                HStack(spacing: 0) {
                    Rectangle().fill(Night.head).frame(width: g.size.width * min(1, app / max(total, 1000)))
                    Rectangle().fill(Night.pillIdle).frame(width: g.size.width * min(1, engine / max(total, 1000)))
                    Spacer(minLength: 0)
                }
                .background(Night.bubble)
                .clipShape(Capsule())
            }.frame(height: 5)
            HStack(spacing: 14) {
                legend(Night.head, "App \(Int(app)) MB")
                legend(Night.pillIdle, "Engine \(Int(engine)) MB (speech models while listening)")
            }
        }
        .padding(18)
        .background(RoundedRectangle(cornerRadius: 14).fill(Night.innerCard))
    }

    private func legend(_ c: Color, _ t: String) -> some View {
        HStack(spacing: 6) { Circle().fill(c).frame(width: 5, height: 5); Text(t).font(Night.font(10)).foregroundStyle(Night.innerMeta) }
    }

    private func note(_ t: String) -> some View {
        Text(t).font(Night.font(11)).foregroundStyle(Night.innerMeta)
    }

    private func flag(_ section: String, _ key: String) -> some View {
        Toggle("", isOn: Binding(get: { (m.setting(section, key) as? Bool) ?? false }, set: { m.set(section, key, $0) })).labelsHidden()
    }

    private func text(_ section: String, _ key: String) -> Binding<String> {
        Binding(get: { (m.setting(section, key) as? String) ?? "" }, set: { m.set(section, key, $0) })
    }

    private func number(_ section: String, _ key: String, _ fallback: Double) -> Binding<Double> {
        Binding(get: { (m.setting(section, key) as? Double) ?? fallback }, set: { m.set(section, key, $0) })
    }

    private func keyPicker(_ section: String, _ key: String) -> some View {
        Picker("", selection: text(section, key)) {
            ForEach(["right_option", "right_command", "right_control", "right_shift", "fn"], id: \.self) { k in
                Text(describe(k)).tag(k)
            }
        }.labelsHidden().frame(width: 120)
    }

    private func chooseFolder() {
        let p = NSOpenPanel()
        p.canChooseDirectories = true
        p.canChooseFiles = false
        p.canCreateDirectories = true
        if p.runModal() == .OK, let u = p.url { m.set("meeting", "notes_dir", u.path) }
    }
}

/// This app's own footprint (Activity Monitor's Memory column).
func appMemoryMB() -> Double {
    var info = task_vm_info_data_t()
    var count = mach_msg_type_number_t(MemoryLayout<task_vm_info_data_t>.size / MemoryLayout<integer_t>.size)
    let kr = withUnsafeMutablePointer(to: &info) {
        $0.withMemoryRebound(to: integer_t.self, capacity: Int(count)) { task_info(mach_task_self_, task_flavor_t(TASK_VM_INFO), $0, &count) }
    }
    return kr == KERN_SUCCESS ? Double(info.phys_footprint) / 1_048_576 : 0
}

/// A card of setting rows.
struct Group_<Content: View>: View {
    @ViewBuilder var content: Content
    var body: some View {
        VStack(spacing: 0) { content }
            .padding(.vertical, 6)
            .background(RoundedRectangle(cornerRadius: 14).fill(Night.innerCard))
    }
}

struct Row<Control: View>: View {
    var title: String
    var detail: String
    @ViewBuilder var control: Control
    init(_ title: String, _ detail: String, @ViewBuilder control: () -> Control) {
        self.title = title; self.detail = detail; self.control = control()
    }
    var body: some View {
        HStack(spacing: 16) {
            VStack(alignment: .leading, spacing: 3) {
                Text(title).font(Night.font(12)).foregroundStyle(Night.innerTitle)
                if !detail.isEmpty { Text(detail).font(Night.font(10)).foregroundStyle(Night.innerMeta) }
            }
            Spacer()
            control.controlSize(.small)
        }
        .padding(.horizontal, 20).padding(.vertical, 11)
    }
}

// MARK: First run

struct SetupView: View {
    @EnvironmentObject var m: AppModel
    var done: () -> Void
    private let timer = Timer.publish(every: 2, on: .main, in: .common).autoconnect()

    var body: some View {
        VStack(spacing: 0) {
            Spacer(minLength: 30)
            Mark(size: 15).frame(width: 44, height: 44).background(RoundedRectangle(cornerRadius: 12).fill(Night.innerCard))
            Text("Set up whisp").font(Night.font(22)).tracking(-0.5).foregroundStyle(Night.head).padding(.top, 18)
            Text("\(m.permissions.count == 0 ? "A few" : "\(m.permissions.count)") permissions and one download. Your speech stays on this Mac.")
                .font(Night.font(12)).foregroundStyle(Night.secondary).padding(.top, 6)
            VStack(spacing: 0) {
                ForEach(m.permissions, id: \.self) { p in
                    HStack(spacing: 12) {
                        Image(systemName: icon(p.name)).font(.system(size: 12)).foregroundStyle(Night.innerTitle)
                            .frame(width: 32, height: 32).background(RoundedRectangle(cornerRadius: 8).fill(Night.bubble))
                        VStack(alignment: .leading, spacing: 2) {
                            Text(p.name).font(Night.font(12)).foregroundStyle(Night.innerTitle)
                            Text("For " + p.why).font(Night.font(10)).foregroundStyle(Night.innerMeta)
                        }
                        Spacer()
                        if p.allowed == true {
                            Badge(text: "Allowed", kind: .ready)
                        } else if p.allowed == nil {
                            Button("Allow") { m.engine.request("ask_permissions") }.buttonStyle(PrimaryButton())
                        } else {
                            Button("Open Settings") { openPane(p.pane) }.buttonStyle(GhostButton())
                        }
                    }
                    .padding(.horizontal, 16).padding(.vertical, 12)
                }
            }
            .padding(.vertical, 4)
            .background(RoundedRectangle(cornerRadius: 14).fill(Night.innerCard))
            .padding(.top, 28)

            VStack(alignment: .leading, spacing: 10) {
                HStack {
                    Text("Speech models").font(Night.font(12)).foregroundStyle(Night.innerTitle)
                    Spacer()
                    Text(downloadText).font(Night.font(10)).foregroundStyle(Night.innerMeta)
                }
                GeometryReader { g in
                    Capsule().fill(Night.bubble).overlay(alignment: .leading) {
                        Capsule().fill(Night.head).frame(width: g.size.width * progress)
                    }
                }.frame(height: 4)
                if let e = m.downloadError {
                    Text(e).font(Night.font(10)).foregroundStyle(Night.live)
                }
                if !modelsReady && m.download == nil {
                    Button("Download (about 600 MB)") { m.downloadError = nil; m.engine.request("models_pull") }.buttonStyle(PrimaryButton())
                }
                if m.voice?.supported == true && m.voice?.ready == false {
                    // The agent's natural voice follows by itself (about 1 GB); setup doesn't wait for it.
                    Text("Natural voice: " + (m.voiceError ?? m.voiceDownload ?? "downloads after the speech models, about 1 GB. The macOS voice speaks until then."))
                        .font(Night.font(10)).foregroundStyle(m.voiceError == nil ? Night.innerMeta : Night.live)
                }
            }
            .padding(18)
            .background(RoundedRectangle(cornerRadius: 14).fill(Night.innerCard))
            .padding(.top, 20)

            HStack {
                Text("You can change all of this later in Settings.").font(Night.font(11)).foregroundStyle(Night.innerMeta)
                Spacer()
                Button("Continue") {
                    if !m.launchAtLogin && !UserDefaults.standard.bool(forKey: "loginAsked") {
                        UserDefaults.standard.set(true, forKey: "loginAsked")
                        m.launchAtLogin = true
                    }
                    if !m.ready { m.engine.request("start") }
                    done()
                }
                .buttonStyle(PrimaryButton()).disabled(!modelsReady)
            }
            .padding(.top, 22)
            Spacer(minLength: 30)
        }
        .frame(width: 560)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .onAppear { m.refreshPermissions(); m.refreshModels(); m.refreshVoice() }
        .onReceive(timer) { _ in m.refreshPermissions() }
    }

    private var modelsReady: Bool { !m.models.isEmpty && m.models.allSatisfy(\.present) }
    private var progress: Double {
        if modelsReady { return 1 }
        guard let d = m.download, d.total > 0 else { return 0 }
        return d.done / d.total
    }
    private var downloadText: String {
        if modelsReady { return "Ready" }
        if let d = m.download { return "\(d.name): \(Int(d.done / 1_000_000)) of \(Int(d.total / 1_000_000)) MB" }
        return "\(m.models.filter { !$0.present }.count) to download"
    }

    private func icon(_ name: String) -> String {
        switch name {
        case "Microphone": "mic"
        case "Accessibility": "figure.stand"
        case "Input Monitoring": "keyboard"
        case "Full Disk Access": "internaldrive"
        default: "speaker.wave.2"
        }
    }
}

func openPane(_ pane: String) {
    if let u = URL(string: "x-apple.systempreferences:com.apple.preference.security?\(pane)") { NSWorkspace.shared.open(u) }
}
