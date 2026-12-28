import AppKit
import Combine
import SwiftUI

struct SettingsView: View {
    @EnvironmentObject var m: AppModel
    @State private var section = "General"
    private let sections = ["General", "Shortcuts", "Dictation", "Meetings", "Agent", "Models", "Privacy & data", "Advanced", "Updates"]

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
        case "General": general
        case "Shortcuts": shortcuts
        case "Dictation": dictation
        case "Meetings": meetings
        case "Agent": agent
        case "Models": models
        case "Privacy & data": privacy
        case "Advanced": advanced
        default: updates
        }
    }

    private var general: some View {
        VStack(alignment: .leading, spacing: 20) {
            Group_ {
                Row("Open at login", "whisp starts in the menu bar when you log in") {
                    Toggle("", isOn: Binding(get: { m.launchAtLogin }, set: { m.launchAtLogin = $0 })).labelsHidden()
                }
                Row("Dock icon", "Shown only while this window is open") {
                    Seg(options: [("window", "With window"), ("always", "Always"), ("never", "Never")],
                        selection: Binding(get: { Dock.mode }, set: { UserDefaults.standard.set($0, forKey: "dockIcon"); Dock.apply(windowOpen: true); m.objectWillChange.send() }))
                }
                Row("Pill while dictating", "The floating pill with your words as you speak") {
                    FlagSetting(section: "dictation", key: "overlay", fallback: true)
                }
                Row("Captions during calls", "Hidden on their own while you share your screen") {
                    FlagSetting(section: "meeting", key: "captions", fallback: true)
                }
            }
            memory
        }
    }

    private var shortcuts: some View {
        VStack(alignment: .leading, spacing: 20) {
            Group_ {
                Row("Dictate", "Hold, speak, let go to paste. Tap for hands-free.") {
                    ChoiceSetting(section: "dictation", key: "hotkey", options: keyOptions, width: 130)
                }
                Row("Ask whisp", "Or say “wisp”") {
                    ChoiceSetting(section: "agent", key: "hotkey", options: keyOptions, width: 130, agent: true)
                }
                Row("Start or stop meeting notes", "A key combination such as ctrl+option+m. Calls start on their own.") {
                    CommitField(section: "meeting", key: "hotkey", width: 140, placeholder: "ctrl+option+m")
                }
            }
            note("A combination such as ctrl+option+d works for every shortcut; type it in the file or the terminal's Shortcuts tab. whisp asks for Input Monitoring the first time.")
        }
    }

    private var dictation: some View {
        VStack(alignment: .leading, spacing: 20) {
            Group_ {
                Row("Language", "What you speak while dictating") {
                    ChoiceSetting(section: "dictation", key: "language", options: languages)
                }
                Row("Tidy with the model", "Fixes punctuation and filler words with your organization's model") {
                    FlagSetting(section: "dictation", key: "cleanup", fallback: true)
                }
                Row("Names on this Mac", "Expects the names of your apps, tools and projects, so Claude isn't heard as Cloud") {
                    FlagSetting(section: "dictation", key: "mac_words", fallback: true)
                }
                Row("Words as you speak", "Shows the words in the pill while you talk (re-reads the last seconds about once a second)") {
                    FlagSetting(section: "dictation", key: "live_preview", fallback: true)
                }
                Row("Sounds", "A soft tick when the mic opens and closes") {
                    FlagSetting(section: "dictation", key: "sounds", fallback: true)
                }
                Row("Hands-free stops after", "Seconds of silence once you've said something. 0 waits for the key.") {
                    NumberSetting(section: "dictation", key: "auto_stop_seconds", range: 0...10, step: 0.5, fallback: 2, unit: "s", whole: false)
                }
            }
            Group_ {
                Row("Only my voice", "Drops voices behind you and background noise (uses your voiceprint once learnt)") {
                    FlagSetting(section: "dictation", key: "only_my_voice", fallback: true)
                }
                Row("Background voices", "How much quieter than you a voice must be to be dropped") {
                    let opts: [(Double, String)] = [(8, "Strict"), (12, "Normal"), (18, "Gentle")]
                    let cur = (m.setting("dictation", "background_db") as? NSNumber)?.doubleValue ?? 12
                    Seg(options: opts.contains { $0.0 == cur } ? opts : opts + [(cur, "\(Int(cur)) dB")],
                        selection: Binding(get: { cur }, set: { m.set("dictation", "background_db", $0) }))
                }
            }
            Group_ {
                Row("Dictionary", "Names, terms and “heard → written” fixes") {
                    Button("Open Dictionary") { m.screen = .dictionary }.buttonStyle(GhostButton())
                }
                Row("Team dictionary", "A TOML file your team shares, read only. Your own entries win.") {
                    CommitField(section: "dictation", key: "team_file", width: 220, placeholder: "~/team/whisp-words.toml")
                }
            }
        }
    }

    private var meetings: some View {
        VStack(alignment: .leading, spacing: 20) {
            Group_ {
                Row("Record calls", "Starts when a call starts, writes notes when it ends") {
                    FlagSetting(section: "meeting", key: "auto_record", fallback: true)
                }
                Row("Calling apps", "Whose calls are recorded. Applies when whisp next starts") {
                    CallAppsSetting()
                }
                Row("Language", "Detect works per turn for English and Hindi calls") {
                    ChoiceSetting(section: "meeting", key: "language", options: [("auto", "Detect"), ("en", "English"), ("hi", "Hindi")])
                }
                Row("Ends after", "Seconds the app must stay off the mic") {
                    NumberSetting(section: "meeting", key: "end_after_seconds", range: 5...300, step: 5, fallback: 20, unit: "s")
                }
                Row("Transcribe every", "Seconds of call audio at a time while it runs") {
                    NumberSetting(section: "meeting", key: "chunk_seconds", range: 5...60, step: 1, fallback: 15, unit: "s")
                }
                Row("Notes folder", "") { FolderSetting(section: "meeting", key: "notes_dir") }
                Row("Delete meetings", "For good, with the transcript, counted from the day of the call") {
                    DeleteAfterSetting(key: "meetings_days")
                }
            }
            Group_ {
                Row("Your name", "How you appear in notes, and the name alerts listen for") {
                    CommitField(section: "meeting", key: "my_name", width: 180)
                }
                Row("Also heard as", "Nicknames, and how Whisper writes your name") {
                    ListSetting(section: "meeting", key: "name_heard_as", placeholder: "Add a spelling")
                }
                Row("Alert when my name comes up", "With a catch-up of what was said") {
                    FlagSetting(section: "meeting", key: "alert_on_name", fallback: true)
                }
                Row("Catch-up covers", "Minutes before your name was said") {
                    NumberSetting(section: "meeting", key: "catch_up_minutes", range: 1...30, fallback: 5, unit: "min")
                }
                Row("Tell speakers apart", "Names from the call's window, captions and voices whisp knows") {
                    FlagSetting(section: "meeting", key: "speakers", fallback: true)
                }
                Row("Remember colleagues' voices", "Names them in the next call. Kept on this Mac as numbers, never sound. Off forgets those learnt so far.") {
                    FlagSetting(section: "meeting", key: "remember_voices", fallback: true)
                }
                Row("Live captions", "A small panel with what's being said") {
                    FlagSetting(section: "meeting", key: "captions", fallback: true)
                }
            }
        }
    }

    private var agent: some View {
        VStack(alignment: .leading, spacing: 20) {
            Group_ {
                Row("Agent", "Acts on your Mac when you ask") {
                    Toggle("", isOn: Binding(get: { m.agentOn }, set: { m.setAgent($0) })).labelsHidden().lockedByCompany("agent", "enabled")
                }
                Row("Brain", "Bedrock, or Claude Code when it's signed in") {
                    ChoiceSetting(section: "agent", key: "brain", options: [("auto", "Automatic"), ("bedrock", "Bedrock"), ("claude-code", "Claude Code")], agent: true)
                }
                Row("Model", m.llmModelsError ?? "What it thinks with") {
                    ModelChooser(current: m.agentModelID, agent: true) { m.setAgentModel($0) }.lockedByCompany("agent", "model")
                }
                Row("Claude Code model", "When the brain is Claude Code: haiku, sonnet, opus or a full name") {
                    CommitField(section: "agent", key: "claude_code_model", width: 160, agent: true)
                }
                Row("Your Claude Code settings", "Start Claude Code with your hooks and plugins. Slower; only if it needs them to reach its model.") {
                    FlagSetting(section: "agent", key: "claude_code_user_settings", agent: true)
                }
                Row("Thinking", "Slower, more careful. Off is faster.") {
                    FlagSetting(section: "agent", key: "think", agent: true)
                }
                Row("See the screen", "When an app can't be read as text, a screenshot goes to your model (Bedrock or Claude Code). Needs Screen Recording for Whisp.") {
                    Toggle("", isOn: Binding(get: { (m.setting("agent", "screenshots") as? Bool) ?? true }, set: { on in
                        // Puts Whisp in the Screen Recording list (and asks once), so the agent's screenshots work.
                        if on && !CGPreflightScreenCaptureAccess() { _ = CGRequestScreenCaptureAccess() }
                        m.setAgentSetting("screenshots", on)
                    })).labelsHidden().lockedByCompany("agent", "screenshots")
                }
            }
            Group_ {
                Row("Wake word", "Say “wisp” instead of holding the key") {
                    FlagSetting(section: "agent", key: "wake_word", fallback: true, agent: true)
                }
                Row("Wake words", "What it sounds like, as plain words") {
                    ListSetting(section: "agent", key: "wake_words", placeholder: "Add a word", agent: true)
                }
                Row("Wake word microphone", "The built-in one keeps AirPods in music quality") {
                    ChoiceSetting(section: "agent", key: "wake_mic", options: micOptions, width: 190, agent: true)
                }
                Row("Keep listening after", "Seconds to wait for a reply without the key. 0 turns it off.") {
                    NumberSetting(section: "agent", key: "follow_up_seconds", range: 0...30, step: 1, fallback: 6, unit: "s", whole: false, agent: true)
                }
                Row("Stop listening after", "Hands-free: a pause this long means you have finished. Shorter answers sooner but may cut in while you think. While others talk it goes by your last word instead.") {
                    NumberSetting(section: "agent", key: "pause_seconds", range: 0.5...3, step: 0.1, fallback: 1.4, unit: "s", whole: false, agent: true)
                }
                Row("Flexible wait", "Reads what you said at each pause: a whole command ends sooner, “and…” waits longer") {
                    FlagSetting(section: "agent", key: "flexible_pause", fallback: true, agent: true)
                }
                Row("Early start", "Begins while you still speak: it looks things up, and changes and says nothing until you have finished. Asks the model more often.") {
                    FlagSetting(section: "agent", key: "early_start", fallback: true, agent: true)
                }
                Row("Names on screen", "Trying out: expects the people and channels in the window in front. Read on this Mac only. May write a name nobody said.") {
                    FlagSetting(section: "agent", key: "screen_names", fallback: false, agent: true)
                }
                Row("Instant commands", "“Open Chrome”, “next tab” and menu commands are done at once, without the model") {
                    FlagSetting(section: "agent", key: "instant", fallback: true, agent: true)
                }
                Row("Ask before", "What it checks with you first") {
                    ChoiceSetting(section: "agent", key: "confirm", options: [("risky", "Risky things"), ("all", "Every change"), ("never", "Nothing")], agent: true)
                }
                Row("Quiet in calls", "Answers in the overlay only during a call") {
                    FlagSetting(section: "agent", key: "quiet_in_calls", fallback: true, agent: true)
                }
                Row("Forget after", "Idle minutes before the conversation starts fresh") {
                    NumberSetting(section: "agent", key: "idle_minutes", range: 1...120, fallback: 10, unit: "min", agent: true)
                }
            }
            Group_ {
                Row("Talk back", "Answers out loud") {
                    FlagSetting(section: "agent", key: "speak", fallback: true, agent: true)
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
                Row("macOS voice", "Used when the natural voice isn't") {
                    ChoiceSetting(section: "agent", key: "voice", options: voiceOptions, width: 190, agent: true)
                }
                Row("Speaking rate", "Words per minute, for the macOS voice") {
                    NumberSetting(section: "agent", key: "rate", range: 120...400, step: 10, fallback: 230, unit: "wpm", agent: true)
                }
            }
            .onAppear { m.refreshVoice() }
            Group_ {
                Row("Project folders", "Where “start <project>” looks") {
                    FolderListSetting(section: "agent", key: "project_roots", empty: "The usual places", agent: true)
                }
                Row("May change files in", "The only folders it may delete or overwrite files in") {
                    FolderListSetting(section: "agent", key: "write_roots", empty: "None", agent: true)
                }
                Row("Delete history", "What you asked, what it did and what it answered") {
                    DeleteAfterSetting(key: "agent_days")
                }
            }
        }
    }

    private var models: some View {
        VStack(alignment: .leading, spacing: 20) {
            Group_ {
                Row("Text model", "Who tidies dictation and writes notes") {
                    ChoiceSetting(section: "llm", key: "provider", options: [("auto", "Automatic"), ("bedrock", "Bedrock"), ("claude-code", "Claude Code"), ("openai", "OpenAI-compatible"), ("none", "Off")], width: 170)
                }
                if (m.setting("llm", "provider") as? String) == "openai" {
                    Row("Server address", "Ollama, LM Studio, Azure, Vertex or your company's gateway. Your text goes here.") {
                        CommitField(section: "llm", key: "base_url", width: 240, placeholder: "http://localhost:11434/v1")
                    }
                    Row("Key variable", "The name of the variable that holds the key, not the key. Empty for a model on this Mac.") {
                        CommitField(section: "llm", key: "api_key_env", width: 240, placeholder: "OPENAI_API_KEY")
                    }
                    Row("Or a key command", "Prints the key, for example from the Keychain") {
                        CommitField(section: "llm", key: "api_key_command", width: 240, placeholder: "gcloud auth print-access-token")
                    }
                }
                Row("Dictation cleanup", "Also catch-ups when your name comes up: pick a fast one") {
                    ModelChooser(current: (m.setting("llm", "cleanup_model") as? String) ?? "") { m.setTextModel("cleanup_model", $0.id) }.lockedByCompany("llm", "cleanup_model")
                }
                Row("Meeting notes", "Writes the notes after a call") {
                    ModelChooser(current: (m.setting("llm", "notes_model") as? String) ?? "") { m.setTextModel("notes_model", $0.id) }.lockedByCompany("llm", "notes_model")
                }
                Row("Agent", "What the agent thinks with") {
                    ModelChooser(current: m.agentModelID, agent: true) { m.setAgentModel($0) }.lockedByCompany("agent", "model")
                }
                Row("Fast cleanup", "Turns the model's thinking off for cleanup where it allows") {
                    FlagSetting(section: "llm", key: "fast_cleanup", fallback: true)
                }
                Row("Wait for cleanup", "Then pastes the raw words instead") {
                    NumberSetting(section: "llm", key: "cleanup_timeout_seconds", range: 1...30, fallback: 4, unit: "s")
                }
            }
            Group_ {
                Row("AWS profile", "From ~/.aws/config, for Bedrock") {
                    CommitField(section: "llm", key: "aws_profile", width: 160)
                }
                Row("AWS Region", "Empty uses the profile's own") {
                    CommitField(section: "llm", key: "aws_region", width: 160, placeholder: "ap-south-1")
                }
            }
            Group_ {
                Row("Speech model", "Whisper, on this Mac. A new one downloads below.") {
                    ChoiceSetting(section: "models", key: "whisper", options: [
                        ("ggml-large-v3-turbo-whisp-q5_0.bin", "whisp's own (best)"),
                        ("ggml-large-v3-turbo-q5_0.bin", "Whisper large turbo"),
                        ("ggml-large-v3-turbo.bin", "Large turbo, full size"),
                        ("ggml-medium.bin", "Medium"),
                        ("ggml-small.bin", "Small (faster)"),
                        ("ggml-base.bin", "Base (fastest)"),
                    ], width: 190)
                }
                Row("Hindi in meetings", "A second model that gets more of the Hindi right, beside whisp's own. About 570 MB, downloaded the first time a meeting has Hindi in it.") {
                    ChoiceSetting(section: "models", key: "hindi", options: [
                        ("ggml-large-v3-turbo-thewhisper-q5_0.bin", "Second model (best)"),
                        ("", "Same model"),
                    ], width: 190)
                }
                Row("Free it after", "Idle minutes before the speech model leaves memory. 0 keeps it.") {
                    NumberSetting(section: "models", key: "unload_after_minutes", range: 0...120, fallback: 10, unit: "min")
                }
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
            .onAppear { m.refreshModels() }
        }
    }

    private var privacy: some View {
        Group_ {
            Row("Speech stays on this Mac", "Whisper runs locally. Only text goes to your organization's model.") { EmptyView() }
            Row("whisp's data folder", "Voiceprints, stats, the agent's record") {
                Button("Show in Finder") { NSWorkspace.shared.open(Engine.dataDir) }.buttonStyle(GhostButton())
            }
            Row("Engine log", "What the engine wrote") {
                Button("Show in Finder") { NSWorkspace.shared.activateFileViewerSelecting([Engine.logURL]) }.buttonStyle(GhostButton())
            }
            Row("Send logs", "Zips the last days of logs and your settings to the Desktop. Nothing anyone said or wrote is in it, and no names.") {
                Button("Make zip") { m.sendLogs() }.buttonStyle(GhostButton())
            }
            if m.canShare {
                Row("Share how whisp does", "Once a day, numbers for whisp's developer: words you had to fix, crashes, which parts you use. Never what you said, wrote or asked, and no names.") {
                    HStack(spacing: 8) {
                        SeeReportButton()
                        Toggle("", isOn: Binding(get: { m.sharing == "yes" }, set: { m.share($0) })).labelsHidden().toggleStyle(.switch)
                            .lockedByCompany("usage", "share")
                    }
                }
            }
        }
    }

    private var advanced: some View {
        VStack(alignment: .leading, spacing: 20) {
            Group_ {
                Row("Prices", "USD per million tokens. Models not listed here are priced from LiteLLM's list, the way ccusage does, refreshed daily.") {
                    PricesEditor()
                }
            }
            Group_ {
                Row("Models folder", "") { FolderSetting(section: "models", key: "dir") }
                Row("Silence model", "Voice activity file (ggml Silero)") {
                    CommitField(section: "models", key: "vad", width: 220)
                }
                Row("Speaker segmentation", "sherpa-onnx pyannote folder") {
                    CommitField(section: "models", key: "segmentation", width: 220)
                }
                Row("Speaker voiceprints", "sherpa-onnx embedding model") {
                    CommitField(section: "models", key: "speaker_embedding", width: 220)
                }
            }
            note("Everything here is saved to ~/.config/whisp/config.toml, which the terminal app reads too.")
        }
    }

    private var updates: some View {
        VStack(alignment: .leading, spacing: 20) {
            updateRows
            Group_ {
                Row("Same setup on your Macs", "A folder they all see, like iCloud Drive. Carries your dictionary and settings.") {
                    HStack(spacing: 8) {
                        FolderSetting(section: "sync", key: "folder")
                        if !((m.setting("sync", "folder") as? String) ?? "").isEmpty {
                            Button("Off") { m.set("sync", "folder", "") }.buttonStyle(GhostButton())
                        }
                    }
                }
                Row("Carry voices too", "The folder then holds voiceprints of people you named") {
                    FlagSetting(section: "sync", key: "people", fallback: false)
                }
            }
        }
    }

    private var updateRows: some View {
        Group_ {
            Row("Version", m.version.isEmpty ? "—" : m.version) { if let u = m.update { Text(u).font(Night.font(11)).foregroundStyle(Night.innerMeta) } }
            Row("Updates", "New versions come through npm") {
                Seg(options: [("install", "Install"), ("notify", "Tell me"), ("off", "Off")], selection: Binding(
                    get: { (m.setting("update", "auto") as? String) ?? "install" }, set: { m.set("update", "auto", $0) }))
            }
            Row("Check every", "Hours between checks") {
                NumberSetting(section: "update", key: "check_hours", range: 1...168, fallback: 24, unit: "h")
            }
        }
    }

    private var keyOptions: [(String, String)] {
        ["right_option", "right_command", "right_control", "right_shift", "fn"].map { ($0, describe($0)) } + [("", "Off")]
    }

    private var languages: [(String, String)] {
        [("en", "English"), ("hi", "Hindi"), ("auto", "Detect"), ("mr", "Marathi"), ("es", "Spanish"), ("fr", "French"),
         ("de", "German"), ("pt", "Portuguese"), ("it", "Italian"), ("ja", "Japanese"), ("zh", "Chinese")]
    }

    private var micOptions: [(String, String)] {
        [("built-in", "Built-in microphone")] + microphones().filter { !$0.localizedCaseInsensitiveContains("built-in") && !$0.contains("MacBook") }.map { ($0, $0) }
    }

    private var voiceOptions: [(String, String)] {
        [("", "System voice")] + systemVoices().map { ($0, $0) }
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

// MARK: Sharing how whisp does

/// Asked once, in setup or on Home after an update. Nothing is sent until it is answered yes.
struct ShareQuestion: View {
    @EnvironmentObject var m: AppModel
    var body: some View {
        CardBox {
            HStack(alignment: .center, spacing: 16) {
                VStack(alignment: .leading, spacing: 4) {
                    Text("Share how whisp does?").font(Night.font(12)).foregroundStyle(Night.innerTitle)
                    Text("Once a day, numbers for whisp's developer: words you had to fix, crashes, which parts you use. Never what you said, wrote or asked, and no names.")
                        .font(Night.font(10)).foregroundStyle(Night.innerMeta).fixedSize(horizontal: false, vertical: true)
                }
                Spacer(minLength: 0)
                HStack(spacing: 8) {
                    SeeReportButton()
                    Button("No") { m.share(false) }.buttonStyle(GhostButton())
                    Button("Share") { m.share(true) }.buttonStyle(PrimaryButton())
                }
                .fixedSize()
            }
        }
    }
}

/// Shows today's report as it would be sent.
struct SeeReportButton: View {
    @EnvironmentObject var m: AppModel
    @State private var shown = false
    var body: some View {
        Button("See it") { m.refreshSharing(); shown = true }.buttonStyle(GhostButton())
            .popover(isPresented: $shown) {
                ScrollView {
                    Text(m.shareReport).font(.system(size: 10, design: .monospaced)).textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading).padding(16)
                }
                .frame(width: 380, height: 420)
            }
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

            if m.canShare && m.sharing.isEmpty {
                ShareQuestion().padding(.top, 20)
            }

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
        .onAppear { m.refreshPermissions(); m.refreshModels(); m.refreshVoice(); m.refreshSharing() }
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
