import AppKit
import ServiceManagement
import SwiftUI

struct OverlayState: Equatable {
    var phase = "hidden"
    var text = ""
    var levels: [Double] = []
    var handsFree = false
    var autoStopIn: Double?
    var seconds: Double = 0
    var title = ""
    /// Others are talking while the agent listens, so a pause may not end it.
    var crowded = false
    /// One short line on what to do now, written by the engine.
    var hint = ""
    /// What the agent does after this ("Next: open Slack").
    var next = ""

    init() {}
    init(_ o: [String: Any]) {
        phase = o["phase"] as? String ?? "hidden"
        text = o["text"] as? String ?? ""
        levels = (o["levels"] as? [NSNumber])?.map(\.doubleValue) ?? []
        handsFree = o["hands_free"] as? Bool ?? false
        autoStopIn = (o["auto_stop_in"] as? NSNumber)?.doubleValue
        seconds = (o["seconds"] as? NSNumber)?.doubleValue ?? 0
        title = o["title"] as? String ?? ""
        crowded = o["crowded"] as? Bool ?? false
        hint = o["hint"] as? String ?? ""
        next = o["next"] as? String ?? ""
    }

    var isAgent: Bool { ["thinking", "acting", "speaking", "asking", "stopped"].contains(phase) }
    /// The agent's, also while it listens in the same pill as dictation.
    var fromAgent: Bool { isAgent || title == "whisp" }
}

struct MeetingInfo: Codable, Identifiable, Hashable {
    var id: String
    var title: String
    var date: String
    var minutes: Int?
    var speakers: [String]
    var hasNotes: Bool
    var live: Bool
}

struct MeetingContents: Codable {
    var meeting: MeetingInfo
    var notes: String
    var transcript: [String]
    var path: String?
}

struct Dictation: Codable, Hashable {
    var text: String
    var raw: String
    var at: String
    var speechMs: Int
    var totalMs: Int
}

struct Stats: Codable {
    struct Day: Codable { var dictations: Int; var words: Int }
    struct Week: Codable { var dictations: Int; var words: Int; var minutesSaved: Int; var meetings: Int; var meetingMinutes: Int }
    var today: Day
    var week: Week
}

struct Permission: Codable, Hashable {
    var name: String
    var why: String
    var pane: String
    var allowed: Bool?
}

struct ModelFile: Codable, Hashable {
    var name: String
    var present: Bool
    var minBytes: Int
}

/// A model for cleanup, notes or the agent, as the engine lists it.
struct LLMModel: Codable, Hashable, Identifiable {
    var id: String
    var name: String
    var provider: String
    var kind: String
    /// USD per million tokens [input, output], when known.
    var price: [Double]? = nil

    /// The agent runs on Bedrock or Claude Code; a model from an OpenAI-compatible server only
    /// tidies dictation and writes notes.
    var agentCanUse: Bool { kind != "openai" && kind != "local" }
}

struct VoiceState: Codable {
    var supported: Bool
    var ready: Bool
    /// What the engine's download is doing, while it runs (it starts by itself).
    var downloading: String?
}

struct AgentEntry: Codable, Hashable {
    var at: String
    var kind: String
    var text: String
    var detail: String?
    var error: Bool?
}

struct AgentRequest: Codable, Identifiable, Hashable {
    var id: Int
    var at: String
    var source: String
    var asked: String
    var answer: String?
    var failed: Bool
    var stopped: Bool
    var entries: [AgentEntry]
}

struct MemoryEntry: Hashable { var key: String; var kind: String; var value: String; var uses: Int }

enum Screen: String, CaseIterable, Identifiable {
    case home = "Home", meetings = "Meetings", tasks = "Tasks", dictation = "Dictation", agent = "Agent", dictionary = "Dictionary", settings = "Settings"
    var id: String { rawValue }
    var icon: String {
        switch self {
        case .home: "house"
        case .meetings: "calendar"
        case .tasks: "checkmark.circle"
        case .dictation: "mic"
        case .agent: "sparkle"
        case .dictionary: "book.closed"
        case .settings: "gearshape"
        }
    }
}

/// Everything the app shows, kept up to date from the engine's events.
final class AppModel: ObservableObject {
    static let shared = AppModel()
    let engine = Engine()

    @Published var connected = false
    @Published var ready = false
    @Published var version = ""
    @Published var overlay = OverlayState()
    /// The call's captions, kept while a dictation borrows the pill.
    @Published var captions: OverlayState?
    @Published var captionLines: [String] = []
    @Published var dictating = false
    @Published var phase = "idle"
    @Published var meeting: (title: String, at: String, seconds: Int, room: Bool)? = nil
    @Published var agentOn = false
    @Published var wakeWord = false
    @Published var memoryMB: Double?
    @Published var update: String?
    @Published var log: [String] = []
    @Published var history: [Dictation] = []
    @Published var stats: Stats?
    @Published var meetings: [MeetingInfo] = []
    @Published var tasks: [MeetingTask] = []
    /// The task whose words are shown.
    @Published var openTask: String?
    @Published var permissions: [Permission] = []
    @Published var llmModels: [LLMModel] = []
    @Published var llmModelsError: String?
    @Published var voice: VoiceState?
    /// The natural voice's download: its last progress line, while it runs.
    @Published var voiceDownload: String?
    @Published var voiceError: String?
    /// Setup shows on the first run, and again from "Finish setup" while something is missing.
    @Published var showSetup = !UserDefaults.standard.bool(forKey: "setupDone")
    @Published var models: [ModelFile] = []
    @Published var download: (done: Double, total: Double, name: String)?
    @Published var downloadError: String?
    @Published var config: [String: Any] = [:]
    @Published var screen: Screen = .home
    @Published var selectedMeeting: String?
    /// Whether this build can send its numbers to whisp's developer at all (src/usage.rs).
    @Published var canShare = false
    /// Today's report, exactly as it would be sent.
    @Published var shareReport = ""
    /// The time ("12:40") of the line to show when that meeting opens.
    @Published var selectedLine: String?
    /// The transcript row the window should bring into view.
    @Published var rowInView: String?
    /// A line of that meeting to go to, whole as it is in the file (an answer's source).
    @Published var sourceLine: String?
    /// Questions asked about the meetings since the app started, newest first. Never saved.
    @Published var questions: [MeetingQuestion] = []
    @Published var needsRestart = false
    @Published var lastError: String?

    var openWindow: (() -> Void)?
    private var finished: [String] = []
    private var lastFinished: String?

    private init() {
        engine.onEvent = { [weak self] e in self?.handle(e) }
        engine.onConnection = { [weak self] up in
            self?.connected = up
            if up { self?.refreshAll() }
        }
    }

    func start() { engine.start() }

    private func handle(_ e: [String: Any]) {
        switch e["event"] as? String {
        case "hello":
            version = e["version"] as? String ?? ""
            ready = e["ready"] as? Bool ?? false
        case "ready":
            ready = true
            refreshAll()
        case "status":
            applyStatus(e)
        case "meetings":
            refreshMeetings()
            refreshTasks()
            refreshStats()
        case "overlay":
            applyOverlay(OverlayState(e))
        case "captions":
            // They go on in their own window while the pill shows something else.
            applyCaptions(OverlayState(e))
            Panels.shared.update(self)
        case "voice_progress":
            if e["finished"] as? Bool == true {
                voiceDownload = nil
                refreshVoice()
            } else if let err = e["error"] as? String {
                voiceDownload = nil
                voiceError = err
            } else {
                voiceDownload = e["line"] as? String ?? voiceDownload
            }
        case "progress":
            if e["finished"] as? Bool == true {
                download = nil
                refreshModels()
            } else if let err = e["error"] as? String {
                download = nil
                downloadError = err
            } else {
                download = ((e["done"] as? NSNumber)?.doubleValue ?? 0, (e["total"] as? NSNumber)?.doubleValue ?? 0, e["name"] as? String ?? "")
            }
        default: break
        }
    }

    private func applyStatus(_ s: [String: Any]) {
        ready = s["ready"] as? Bool ?? ready
        dictating = s["dictating"] as? Bool ?? false
        phase = s["phase"] as? String ?? "idle"
        if let m = s["meeting"] as? [String: Any] {
            meeting = (m["title"] as? String ?? "", m["at"] as? String ?? "", (m["seconds"] as? NSNumber)?.intValue ?? 0, m["room"] as? Bool ?? false)
        } else {
            meeting = nil
        }
        if let a = s["agent"] as? [String: Any] {
            agentOn = a["on"] as? Bool ?? false
            wakeWord = a["wake_word"] as? Bool ?? false
        }
        memoryMB = (s["memory_mb"] as? NSNumber)?.doubleValue
        update = s["update"] as? String
        if let lines = s["log"] as? [String], !lines.isEmpty {
            log = Array((log + lines).suffix(200))
            if let err = lines.last(where: { $0.contains("ERR ") }) { lastError = err }
        }
        let len = s["history_len"] as? Int ?? 0
        if len != history.count { refreshHistory() }
    }

    private func applyOverlay(_ o: OverlayState) {
        if o.phase == "meeting" || o.phase == "hidden" { applyCaptions(o) }
        overlay = o.phase == "meeting" ? OverlayState() : o
        Panels.shared.update(self)
    }

    private func applyCaptions(_ o: OverlayState) {
        if o.phase == "meeting" {
            captions = o
            // The engine sends the last finished line and the words being said now; earlier
            // finished lines are kept here so the widget shows a little history.
            let lines = o.text.split(separator: "\n").map(String.init).filter { !$0.isEmpty }
            if let first = lines.first, first != lastFinished {
                if let old = lastFinished { finished = Array((finished + [old]).suffix(2)) }
                lastFinished = first
            }
            captionLines = finished + lines
        } else {
            captions = nil; captionLines = []; finished = []; lastFinished = nil
        }
    }

    // MARK: requests

    func refreshAll() {
        refreshHistory(); refreshStats(); refreshMeetings(); refreshTasks(); refreshPermissions(); refreshModels(); refreshConfig(); refreshVoice(); refreshSharing()
    }

    func refreshHistory() {
        engine.call("history", as: [Dictation].self) { if case .success(let h) = $0 { self.history = h } }
    }
    func refreshStats() {
        engine.call("stats", as: Stats.self) { if case .success(let s) = $0 { self.stats = s } }
    }
    func refreshSharing() {
        engine.request("usage") { r in
            guard case .success(let v) = r, let v = v as? [String: Any] else { return }
            self.canShare = v["available"] as? Bool ?? false
            let today = v["today"] as? [Any] ?? []
            let data = try? JSONSerialization.data(withJSONObject: today, options: [.prettyPrinted, .sortedKeys, .withoutEscapingSlashes])
            self.shareReport = today.isEmpty ? "Nothing yet today." : data.flatMap { String(data: $0, encoding: .utf8) } ?? ""
        }
    }
    /// "yes", "no", or empty until the question is answered. Nothing is sent before a yes.
    var sharing: String { (setting("usage", "share") as? String) ?? "" }
    func share(_ yes: Bool) { set("usage", "share", yes ? "yes" : "no", restart: false) }
    func refreshMeetings() {
        engine.call("meetings", as: [MeetingInfo].self) { if case .success(let m) = $0 { self.meetings = m } }
    }
    func refreshTasks() {
        engine.call("tasks", as: [MeetingTask].self) { if case .success(let t) = $0 { self.tasks = t } }
    }
    func setTask(_ t: MeetingTask, done: Bool) { changeTask(t, ["done": done]) }
    func setTask(_ t: MeetingTask, owner: String) { changeTask(t, ["owner": owner]) }
    func setTask(_ t: MeetingTask, _ change: [String: Any]) { changeTask(t, change) }
    func dropTask(_ t: MeetingTask) { changeTask(t, ["drop": true]) }
    private func changeTask(_ t: MeetingTask, _ change: [String: Any]) {
        engine.request("task_set", change.merging(["task": t.id]) { a, _ in a }) { r in
            self.report(r)
            // Its id comes from its words, so an open task stays open under its new one.
            if case .success(let v) = r, self.openTask == t.id { self.openTask = (v as? [String: Any])?["id"] as? String }
            self.refreshTasks()
        }
    }
    var myName: String { setting("meeting", "my_name") as? String ?? "Me" }
    /// Shows a meeting, at the line said at `at` when there is one.
    func openMeeting(_ id: String, at: String? = nil) {
        selectedMeeting = id
        selectedLine = at
        screen = .meetings
    }
    func refreshPermissions() {
        engine.call("permissions", as: [Permission].self) {
            guard case .success(let p) = $0 else { return }
            // The keyboard listener is set up when the engine starts, so a permission allowed
            // since then only takes effect after a restart.
            let needsRestart = ["Input Monitoring", "Accessibility", "Full Disk Access"].contains { name in
                let was = self.permissions.first { $0.name == name }?.allowed
                let now = p.first { $0.name == name }?.allowed
                return !self.permissions.isEmpty && was != true && now == true
            }
            self.permissions = p
            guard needsRestart else { return }
            // Not in the middle of a recording: the window offers the restart instead.
            if self.meeting == nil { self.engine.restart() } else { self.needsRestart = true }
        }
    }
    func refreshLLMModels() {
        llmModelsError = nil
        engine.call("llm_models", as: [LLMModel].self) {
            switch $0 {
            case .success(let m): self.llmModels = m
            case .failure(let e): self.llmModelsError = e.localizedDescription
            }
        }
    }

    func refreshVoice() {
        engine.call("voice", as: VoiceState.self) {
            if case .success(let v) = $0 {
                self.voice = v
                if let d = v.downloading { self.voiceDownload = d } else if v.ready { self.voiceDownload = nil }
            }
        }
    }

    /// The agent's model as the settings name it (Claude Code's or Bedrock's).
    var agentModelID: String {
        let brain = (setting("agent", "brain") as? String) ?? "auto"
        let claude = brain == "claude-code" || (brain == "auto" && llmModels.contains { $0.kind == "claude-code" } && (setting("llm", "aws_profile") as? String ?? "").isEmpty)
        return (setting("agent", claude ? "claude_code_model" : "model") as? String) ?? ""
    }

    func setAgentModel(_ m: LLMModel) {
        // Show the pick at once: the reply waits for the agent to start again.
        let claude = m.kind == "claude-code"
        var agent = (config["agent"] as? [String: Any]) ?? [:]
        agent[claude ? "claude_code_model" : "model"] = m.id
        agent["brain"] = claude ? "claude-code" : "bedrock"
        config["agent"] = agent
        engine.request("agent_model", ["model": m.id, "kind": m.kind]) { r in
            self.report(r)
            self.refreshConfig()
        }
    }

    /// Saves an agent setting it reads when it starts, then starts it again with it.
    func setAgentSetting(_ key: String, _ value: Any) {
        engine.request("set", ["section": "agent", "key": key, "value": value]) { r in
            self.report(r)
            guard case .success = r else { return }
            self.engine.request("agent_restart") { r in self.report(r); self.refreshConfig() }
        }
    }

    func downloadVoice() {
        voiceError = nil
        voiceDownload = "Starting…"
        engine.request("voice_download") { r in
            if case .failure(let e) = r { self.voiceDownload = nil; self.voiceError = e.localizedDescription }
        }
    }

    /// Zips the recent logs to the Desktop and shows the zip in Finder.
    func sendLogs() {
        engine.request("logs_bundle") { r in
            switch r {
            case .success(let p):
                if let p = p as? String { NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: p)]) }
            case .failure: self.report(r)
            }
        }
    }

    func refreshModels() {
        engine.call("models", as: [ModelFile].self) { if case .success(let m) = $0 { self.models = m } }
    }
    func refreshConfig() {
        engine.request("config") { if case .success(let c) = $0, let c = c as? [String: Any] { self.config = c } }
    }

    func dictate() { engine.request("dictate", done: report) }
    func toggleMeeting() { engine.request("meeting", done: report) }
    /// Everyone around the laptop, and whatever the Mac plays. During a recording, adds the room to it.
    func recordRoom() { engine.request("meeting", ["room": true], done: report) }
    func agentListen() { engine.request("agent_listen", done: report) }
    func agentStop() { engine.request("agent_stop") }
    /// Sends what is being said now, without waiting for a pause.
    func agentSend() { engine.request("agent_send") }
    /// Forgets what is being said. What the agent is working on goes on.
    func agentDiscard() { engine.request("agent_discard") }
    /// Answers its yes/no question.
    func agentAnswer(_ yes: Bool) { engine.request("agent_answer", ["yes": yes]) }
    /// Goes on with what was stopped.
    func agentCarryOn() { engine.request("agent_carry_on") }
    func setAgent(_ on: Bool) {
        engine.request("agent", ["on": on]) { r in
            self.report(r)
            if case .success(let v) = r, let v = v as? [String: Any] {
                self.agentOn = v["on"] as? Bool ?? on
                if let p = v["problem"] as? String { self.lastError = p }
            }
        }
    }

    /// Saves one setting. Most take effect after the engine restarts.
    func set(_ section: String, _ key: String, _ value: Any, restart: Bool = true) {
        engine.request("set", ["section": section, "key": key, "value": value]) { r in
            self.report(r)
            if case .success = r {
                self.refreshConfig()
                if restart { self.needsRestart = true }
            }
        }
    }

    /// Takes a setting out of the file, so its default applies again.
    func unset(_ section: String, _ key: String) {
        engine.request("unset", ["section": section, "key": key]) { r in
            self.report(r)
            if case .success = r { self.refreshConfig() }
        }
    }

    /// The model for cleanup or notes, applied at once (the engine starts again with it).
    /// Saves the cleanup or notes model and switches to it at once. (It used to restart the
    /// whole engine, and the reply carrying the new choice was lost in that restart, so the
    /// picker kept showing the old model.)
    func setTextModel(_ key: String, _ id: String) {
        if var llm = config["llm"] as? [String: Any] {
            llm[key] = id
            config["llm"] = llm
        }
        engine.request("text_model", ["key": key, "model": id]) { r in
            self.report(r)
            self.refreshConfig()
        }
    }

    func setting(_ section: String, _ key: String) -> Any? {
        (config[section] as? [String: Any])?[key]
    }

    /// Whether your company decided this setting, so it can't be changed here (src/managed.rs).
    func companyDecides(_ section: String, _ key: String) -> Bool {
        (config["managed"] as? [String])?.contains("\(section).\(key)") ?? false
    }

    func restartEngine() {
        needsRestart = false
        engine.restart()
    }

    private func report(_ r: Result<Any, Error>) {
        if case .failure(let e) = r { lastError = e.localizedDescription }
    }

    // MARK: the app itself

    var launchAtLogin: Bool {
        get { SMAppService.mainApp.status == .enabled }
        set {
            do {
                if newValue { try SMAppService.mainApp.register() } else { try SMAppService.mainApp.unregister() }
            } catch { lastError = "Open at login: \(error.localizedDescription)" }
            objectWillChange.send()
        }
    }

    var needsSetup: Bool {
        (!models.isEmpty && models.contains { !$0.present }) || permissions.contains { $0.allowed != true }
    }
}
