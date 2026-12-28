import AppKit
import AVFoundation
import SwiftUI

// Controls for Settings. Each reads its value from the engine's config and saves one setting.
// `agent: true` saves through the agent (it starts again with the new value); the rest show
// "Restart engine to apply".

private func save(_ m: AppModel, _ section: String, _ key: String, _ value: Any, agent: Bool) {
    if agent { m.setAgentSetting(key, value) } else { m.set(section, key, value) }
}

private func read(_ c: [String: Any], _ section: String, _ key: String) -> Any? {
    (c[section] as? [String: Any])?[key]
}

/// Dims a control whose setting your company decided (docs/companies.md), with a lock beside it.
private struct LockedByCompany: ViewModifier {
    @EnvironmentObject var m: AppModel
    var section: String
    var key: String

    func body(content: Content) -> some View {
        let locked = m.companyDecides(section, key)
        HStack(spacing: 6) {
            if locked {
                Image(systemName: "lock.fill").font(.system(size: 9)).foregroundStyle(Night.innerMeta).help("Your company decides this")
            }
            content.disabled(locked)
        }
    }
}

extension View {
    func lockedByCompany(_ section: String, _ key: String) -> some View { modifier(LockedByCompany(section: section, key: key)) }
}

/// A text setting, saved on Return or when the field loses focus (not on every key).
struct CommitField: View {
    @EnvironmentObject var m: AppModel
    var section: String
    var key: String
    var width: CGFloat = 180
    var placeholder = ""
    var agent = false
    @State private var text = ""
    @FocusState private var focused: Bool

    var body: some View {
        TextField(placeholder, text: $text)
            .textFieldStyle(.roundedBorder).frame(width: width).font(Night.font(12))
            .focused($focused)
            .onSubmit(commit)
            .onChange(of: focused) { _, now in if !now { commit() } }
            .onAppear { text = current(m.config) }
            .onReceive(m.$config) { c in if !focused { text = current(c) } }
            .lockedByCompany(section, key)
    }

    private func current(_ c: [String: Any]) -> String { (read(c, section, key) as? String) ?? "" }

    private func commit() {
        let t = text.trimmingCharacters(in: .whitespaces)
        guard t != current(m.config) else { return }
        save(m, section, key, t, agent: agent)
    }
}

/// A number with − and + buttons.
struct NumberSetting: View {
    @EnvironmentObject var m: AppModel
    var section: String
    var key: String
    var range: ClosedRange<Double>
    var step: Double = 1
    var fallback: Double
    var unit = ""
    /// Whole numbers are saved as integers (the engine reads them as counts).
    var whole = true
    var agent = false

    var body: some View {
        let v = (read(m.config, section, key) as? NSNumber)?.doubleValue ?? fallback
        Stepper(value: Binding(get: { v }, set: { store($0) }), in: range, step: step) {
            Text(label(v)).font(Night.font(12)).foregroundStyle(Night.innerTitle).monospacedDigit()
        }.lockedByCompany(section, key)
    }

    private func label(_ v: Double) -> String {
        let n = whole ? "\(Int(v.rounded()))" : String(format: "%.1f", v)
        return unit.isEmpty ? n : "\(n) \(unit)"
    }

    private func store(_ v: Double) {
        let value: Any = whole ? Int(v.rounded()) : (v * 10).rounded() / 10
        save(m, section, key, value, agent: agent)
    }
}

/// An on/off setting.
struct FlagSetting: View {
    @EnvironmentObject var m: AppModel
    var section: String
    var key: String
    var fallback = false
    var agent = false
    var body: some View {
        Toggle("", isOn: Binding(
            get: { (read(m.config, section, key) as? Bool) ?? fallback },
            set: { save(m, section, key, $0, agent: agent) }
        )).labelsHidden().lockedByCompany(section, key)
    }
}

/// When something is deleted by itself (`[keep]`), in days. 0 is never.
struct DeleteAfterSetting: View {
    @EnvironmentObject var m: AppModel
    var key: String

    var body: some View {
        let cur = (read(m.config, "keep", key) as? NSNumber)?.intValue ?? 0
        let usual = [0, 30, 90, 180, 365]
        let all = usual.contains(cur) ? usual : usual + [cur]
        Picker("", selection: Binding(get: { cur }, set: { m.set("keep", key, $0, restart: false) })) {
            ForEach(all, id: \.self) { d in Text(d == 0 ? "Never" : "After \(d) days").tag(d) }
        }.labelsHidden().frame(width: 150).lockedByCompany("keep", key)
    }
}

/// A pick from a few values. A value typed into the file that isn't offered stays shown.
struct ChoiceSetting: View {
    @EnvironmentObject var m: AppModel
    var section: String
    var key: String
    var options: [(String, String)]
    var width: CGFloat = 150
    var agent = false

    var body: some View {
        let cur = (read(m.config, section, key) as? String) ?? ""
        let all = options.contains { $0.0 == cur } ? options : options + [(cur, cur.isEmpty ? "Default" : cur)]
        Picker("", selection: Binding(get: { cur }, set: { save(m, section, key, $0, agent: agent) })) {
            ForEach(all.indices, id: \.self) { i in Text(all[i].1).tag(all[i].0) }
        }.labelsHidden().frame(width: width).lockedByCompany(section, key)
    }
}

/// A list of words, one per row, with a field to add more.
struct ListSetting: View {
    @EnvironmentObject var m: AppModel
    var section: String
    var key: String
    var placeholder: String
    var agent = false
    @State private var adding = ""

    private var items: [String] { (read(m.config, section, key) as? [String]) ?? [] }

    var body: some View {
        VStack(alignment: .trailing, spacing: 5) {
            ForEach(items, id: \.self) { item in
                HStack(spacing: 6) {
                    Text(item).font(Night.font(11)).foregroundStyle(Night.innerTitle).lineLimit(1)
                    Button { store(items.filter { $0 != item }) } label: {
                        Image(systemName: "xmark").font(.system(size: 8)).foregroundStyle(Night.innerMeta)
                    }.buttonStyle(.plain).help("Remove")
                }
                .padding(.horizontal, 9).padding(.vertical, 4)
                .background(Capsule().fill(Night.bubble))
            }
            TextField(placeholder, text: $adding)
                .textFieldStyle(.roundedBorder).frame(width: 200).font(Night.font(11))
                .onSubmit {
                    let t = adding.trimmingCharacters(in: .whitespaces)
                    adding = ""
                    if !t.isEmpty && !items.contains(t) { store(items + [t]) }
                }
        }.lockedByCompany(section, key)
    }

    private func store(_ list: [String]) { save(m, section, key, list, agent: agent) }
}

/// The calling apps whisp records, one switch each, then any others by bundle ID. The entries
/// are those of `src/calls.rs`.
struct CallAppsSetting: View {
    @EnvironmentObject var m: AppModel
    @State private var adding = ""

    private static let known: [(name: String, entries: [String])] = [
        ("Microsoft Teams", ["com.microsoft.teams", "teams.microsoft.com"]),
        ("Zoom", ["us.zoom"]),
        ("Google Meet (in a browser)", ["meet.google.com"]),
        ("WhatsApp", ["net.whatsapp", "web.whatsapp.com"]),
        ("Slack huddles", ["com.tinyspeck.slackmacgap"]),
        ("Webex", ["Cisco-Systems.Spark", "com.webex"]),
        ("FaceTime and iPhone calls", ["com.apple.avconferenced"]),
    ]

    private var items: [String] { (read(m.config, "meeting", "apps") as? [String]) ?? [] }
    /// Whether a line of the file belongs to a switch ("us.zoom.xos" is Zoom).
    private static func belongs(_ item: String, _ entries: [String]) -> Bool {
        entries.contains { item.lowercased().hasPrefix($0.lowercased()) }
    }
    private var others: [String] { items.filter { i in !Self.known.contains { Self.belongs(i, $0.entries) } } }

    var body: some View {
        VStack(alignment: .trailing, spacing: 7) {
            ForEach(Self.known, id: \.name) { app in
                HStack(spacing: 10) {
                    Text(app.name).font(Night.font(11)).foregroundStyle(Night.innerTitle)
                    Toggle(app.name, isOn: Binding(
                        get: { items.contains { Self.belongs($0, app.entries) } },
                        set: { on in
                            let rest = items.filter { !Self.belongs($0, app.entries) }
                            store(on ? rest + app.entries : rest)
                        }
                    )).labelsHidden()
                }
            }
            ForEach(others, id: \.self) { item in
                HStack(spacing: 6) {
                    Text(item).font(Night.font(11)).foregroundStyle(Night.innerTitle).lineLimit(1)
                    Button { store(items.filter { $0 != item }) } label: {
                        Image(systemName: "xmark").font(.system(size: 8)).foregroundStyle(Night.innerMeta)
                    }.buttonStyle(.plain).help("Remove")
                }
                .padding(.horizontal, 9).padding(.vertical, 4)
                .background(Capsule().fill(Night.bubble))
            }
            TextField("Another app's bundle ID", text: $adding)
                .textFieldStyle(.roundedBorder).frame(width: 200).font(Night.font(11))
                .onSubmit {
                    let t = adding.trimmingCharacters(in: .whitespaces)
                    adding = ""
                    if !t.isEmpty && !items.contains(t) { store(items + [t]) }
                }
        }.lockedByCompany("meeting", "apps")
    }

    private func store(_ list: [String]) { save(m, "meeting", "apps", list, agent: false) }
}

/// Folders, each with a remove button, and Add folder….
struct FolderListSetting: View {
    @EnvironmentObject var m: AppModel
    var section: String
    var key: String
    var empty: String
    var agent = false

    private var items: [String] { (read(m.config, section, key) as? [String]) ?? [] }

    var body: some View {
        VStack(alignment: .trailing, spacing: 5) {
            if items.isEmpty {
                Text(empty).font(Night.font(10)).foregroundStyle(Night.innerMeta)
            }
            ForEach(items, id: \.self) { item in
                HStack(spacing: 6) {
                    Text(tilde(item)).font(Night.font(11)).foregroundStyle(Night.innerTitle).lineLimit(1).truncationMode(.middle)
                    Button { store(items.filter { $0 != item }) } label: {
                        Image(systemName: "xmark").font(.system(size: 8)).foregroundStyle(Night.innerMeta)
                    }.buttonStyle(.plain).help("Remove")
                }
                .frame(maxWidth: 260, alignment: .trailing)
            }
            Button("Add folder…") {
                if let p = chooseFolder(), !items.contains(p) { store(items + [p]) }
            }.buttonStyle(GhostButton())
        }.lockedByCompany(section, key)
    }

    private func store(_ list: [String]) { save(m, section, key, list, agent: agent) }
}

/// One folder, shown short, with Choose….
struct FolderSetting: View {
    @EnvironmentObject var m: AppModel
    var section: String
    var key: String
    var body: some View {
        HStack(spacing: 10) {
            Text(tilde((read(m.config, section, key) as? String) ?? ""))
                .font(Night.font(11)).foregroundStyle(Night.innerMeta).lineLimit(1).truncationMode(.middle)
                .frame(maxWidth: 220, alignment: .trailing)
            Button("Choose…") { if let p = chooseFolder() { m.set(section, key, p) } }.buttonStyle(GhostButton())
        }.lockedByCompany(section, key)
    }
}

func chooseFolder() -> String? {
    let p = NSOpenPanel()
    p.canChooseDirectories = true
    p.canChooseFiles = false
    p.canCreateDirectories = true
    return p.runModal() == .OK ? p.url?.path : nil
}

func tilde(_ p: String) -> String { p.replacingOccurrences(of: NSHomeDirectory(), with: "~") }

// MARK: Models

/// Picks a model your account can call, searchable, or takes an ID typed in.
struct ModelChooser: View {
    @EnvironmentObject var m: AppModel
    var current: String
    /// Only the models the agent can think with.
    var agent = false
    var pick: (LLMModel) -> Void
    @State private var open = false
    @State private var query = ""

    var body: some View {
        Button { open = true } label: {
            HStack(spacing: 6) {
                Text(label).font(Night.font(11)).foregroundStyle(Night.innerTitle).lineLimit(1).truncationMode(.middle)
                Image(systemName: "chevron.up.chevron.down").font(.system(size: 8)).foregroundStyle(Night.innerMeta)
            }
            .padding(.horizontal, 10).padding(.vertical, 5)
            .frame(maxWidth: 240, alignment: .trailing)
            .background(RoundedRectangle(cornerRadius: 7).fill(Night.bubble))
        }
        .buttonStyle(.plain)
        .popover(isPresented: $open, arrowEdge: .bottom) { list }
        .onAppear { if m.llmModels.isEmpty && m.llmModelsError == nil { m.refreshLLMModels() } }
    }

    private var label: String {
        if current.isEmpty { return "Choose…" }
        return m.llmModels.first { $0.id == current }?.name ?? current
    }

    private var choices: [LLMModel] { agent ? m.llmModels.filter(\.agentCanUse) : m.llmModels }

    private var found: [LLMModel] {
        let q = query.trimmingCharacters(in: .whitespaces).lowercased()
        guard !q.isEmpty else { return choices }
        return choices.filter { ($0.name + " " + $0.id + " " + $0.provider).lowercased().contains(q) }
    }

    private var list: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                TextField("Search, or type a model ID", text: $query)
                    .textFieldStyle(.roundedBorder).font(Night.font(12))
                    .onSubmit { if let only = found.first, found.count == 1 { choose(only) } else { typedIn() } }
                Button { m.refreshLLMModels() } label: { Image(systemName: "arrow.clockwise") }
                    .buttonStyle(.plain).foregroundStyle(Night.innerMeta).help("List the models again")
            }
            if let e = m.llmModelsError {
                Text(e).font(Night.font(10)).foregroundStyle(Night.live).fixedSize(horizontal: false, vertical: true)
            } else if m.llmModels.isEmpty {
                Text("Listing the models your account can use…").font(Night.font(10)).foregroundStyle(Night.innerMeta)
            } else if choices.isEmpty {
                Text("The agent works with Bedrock or Claude Code. Type a model ID to use one.").font(Night.font(10)).foregroundStyle(Night.innerMeta)
            }
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 0) {
                    ForEach(found) { model in
                        Button { choose(model) } label: {
                            HStack(spacing: 10) {
                                VStack(alignment: .leading, spacing: 2) {
                                    Text(model.name).font(Night.font(12)).foregroundStyle(Night.innerTitle)
                                    Text("\(model.provider) · \(model.id)").font(Night.font(9)).foregroundStyle(Night.innerMeta)
                                        .lineLimit(1).truncationMode(.middle)
                                }
                                Spacer()
                                if let p = model.price, p.count == 2 {
                                    Text("$\(money(p[0])) / $\(money(p[1]))").font(Night.font(9)).foregroundStyle(Night.innerMeta)
                                        .help("USD per million tokens, input / output")
                                }
                                if model.id == current { Image(systemName: "checkmark").font(.system(size: 10)).foregroundStyle(Night.ready) }
                            }
                            .padding(.horizontal, 8).padding(.vertical, 6)
                            .background(RoundedRectangle(cornerRadius: 6).fill(model.id == current ? Night.innerCard : .clear))
                            .contentShape(Rectangle())
                        }.buttonStyle(.plain)
                    }
                }
            }
            let typed = query.trimmingCharacters(in: .whitespaces)
            if !typed.isEmpty && !m.llmModels.contains(where: { $0.id == typed }) {
                Button("Use “\(typed)”") { typedIn() }.buttonStyle(GhostButton())
            }
        }
        .padding(12)
        .frame(width: 400, height: 440)
        .background(Night.panel)
    }

    private func choose(_ model: LLMModel) {
        open = false
        query = ""
        if model.id != current { pick(model) }
    }

    private func typedIn() {
        let t = query.trimmingCharacters(in: .whitespaces)
        guard !t.isEmpty else { return }
        choose(LLMModel(id: t, name: t, provider: "", kind: "custom"))
    }
}

func money(_ d: Double) -> String {
    d >= 1 ? String(format: "%.2f", d) : String(format: "%.3g", d)
}

// MARK: Prices

/// What each model costs, for the cost estimates. Keys are part of a model ID.
struct PricesEditor: View {
    @EnvironmentObject var m: AppModel
    @State private var model = ""
    @State private var input = ""
    @State private var output = ""

    private var prices: [String: [String: Any]] { (m.config["prices"] as? [String: [String: Any]]) ?? [:] }

    var body: some View {
        VStack(alignment: .trailing, spacing: 6) {
            ForEach(prices.keys.sorted(), id: \.self) { k in
                HStack(spacing: 8) {
                    Text(k).font(Night.font(11)).foregroundStyle(Night.innerTitle)
                    Text("$\(num(prices[k]?["input"])) in · $\(num(prices[k]?["output"])) out")
                        .font(Night.font(10)).foregroundStyle(Night.innerMeta)
                    Button { m.unset("prices", k) } label: {
                        Image(systemName: "xmark").font(.system(size: 8)).foregroundStyle(Night.innerMeta)
                    }.buttonStyle(.plain).help("Remove")
                }
            }
            HStack(spacing: 6) {
                TextField("Model (part of the ID)", text: $model).frame(width: 150)
                TextField("$ in", text: $input).frame(width: 52)
                TextField("$ out", text: $output).frame(width: 52)
                Button("Add") {
                    guard let i = Double(input), let o = Double(output), !model.trimmingCharacters(in: .whitespaces).isEmpty else { return }
                    m.set("prices", model.trimmingCharacters(in: .whitespaces), ["input": i, "output": o], restart: false)
                    model = ""; input = ""; output = ""
                }.buttonStyle(GhostButton())
            }
            .textFieldStyle(.roundedBorder).font(Night.font(11))
        }
    }

    private func num(_ v: Any?) -> String {
        guard let d = (v as? NSNumber)?.doubleValue else { return "?" }
        return d == d.rounded() ? String(Int(d)) : String(d)
    }
}

// MARK: The Mac's own lists

/// macOS voices for `say`, English first.
func systemVoices() -> [String] {
    let all = AVSpeechSynthesisVoice.speechVoices()
    let en = all.filter { $0.language.hasPrefix("en") }.map(\.name)
    let rest = all.filter { !$0.language.hasPrefix("en") }.map(\.name)
    var seen = Set<String>()
    return (en.sorted() + rest.sorted()).filter { seen.insert($0).inserted }
}

/// Microphones by name.
func microphones() -> [String] {
    AVCaptureDevice.DiscoverySession(deviceTypes: [.microphone], mediaType: .audio, position: .unspecified)
        .devices.map(\.localizedName)
}
