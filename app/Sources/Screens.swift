import AppKit
import SwiftUI

// MARK: Meetings

/// Starts a recording of everyone around the Mac, and of a call if there is one.
struct RoomButton: View {
    @EnvironmentObject var m: AppModel
    var body: some View {
        Button { m.recordRoom() } label: { Label("Room meeting", systemImage: "person.3") }
            .buttonStyle(GhostButton())
            .help("Records everyone sitting around this Mac, along with a call or anything else it plays")
    }
}

struct MeetingsView: View {
    @EnvironmentObject var m: AppModel
    @State private var query = ""
    @State private var contents: MeetingContents?
    @State private var problem: String?
    @State private var tab = 0
    @State private var hits: [String]? = nil
    @State private var allSpeakers = false
    /// The line an answer's source opened.
    @State private var marked: String?
    /// The title being typed, while the open meeting is renamed.
    @State private var newTitle: String?
    /// The transcript line a task was opened at.
    @State private var taskLine: Int?
    @FocusState private var typingTitle: Bool
    /// Speakers shown before "more": a big call's would push the notes off the page.
    private let someSpeakers = 12

    var body: some View {
        ScrollViewReader { page in
            content
                // The line can be scrolled to once its meeting is on the page.
                .onChange(of: marked) { _, line in
                    guard line != nil else { return }
                    DispatchQueue.main.asyncAfter(deadline: .now() + 0.15) { withAnimation { page.scrollTo("marked", anchor: .center) } }
                }
                .environment(\.backToAnswer, m.questions.isEmpty ? nil : { withAnimation { page.scrollTo("ask", anchor: .top) } })
        }
    }

    private var content: some View {
        VStack(alignment: .leading, spacing: 20) {
            HStack(alignment: .bottom) {
                PageTitle(title: "Meetings", subtitle: "Notes and transcripts of your calls and room meetings, saved as Markdown in \(folder).")
                Spacer()
                if m.meeting == nil { RoomButton() }
                Button { m.toggleMeeting() } label: {
                    Label(m.meeting == nil ? "Start meeting notes" : "Stop meeting notes", systemImage: m.meeting == nil ? "record.circle" : "stop.circle")
                }.buttonStyle(PrimaryButton())
            }
            AskMeetings { s in
                m.sourceLine = s.line
                open(s.meeting)
            }
            .id("ask")
            HStack(alignment: .top, spacing: 20) {
                list.frame(width: 260)
                detail
            }
        }
        .onAppear {
            m.refreshMeetings()
            if let id = m.selectedMeeting ?? m.meetings.first?.id { open(id) }
        }
        .onChange(of: m.meetings) { _, all in
            if let shown = contents?.meeting {
                // The open meeting ended or got its notes: show them.
                if let now = all.first(where: { $0.id == shown.id }) {
                    if now != shown { open(now.id) }
                } else if let now = all.first(where: { $0.date == shown.date }) ?? all.first { open(now.id) } // it got its title, and its id with it
            } else if let id = m.selectedMeeting ?? all.first?.id { open(id) }
        }
        .onChange(of: m.selectedLine) { _, at in if at != nil, let id = m.selectedMeeting { open(id) } }
        .onChange(of: m.tasks) { was, now in
            // A ticked or changed task is a changed note.
            guard let id = contents?.meeting.id, was.filter({ $0.meeting == id }) != now.filter({ $0.meeting == id }) else { return }
            open(id)
        }
    }

    private var folder: String {
        ((m.setting("meeting", "notes_dir") as? String) ?? "~/Notes/whisp").replacingOccurrences(of: NSHomeDirectory(), with: "~")
    }

    private var list: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 6) {
                Image(systemName: "magnifyingglass").font(.system(size: 11)).foregroundStyle(Night.innerMeta)
                TextField("Search notes and transcripts", text: $query)
                    .textFieldStyle(.plain).font(Night.font(12)).foregroundStyle(Night.innerTitle)
                    .onSubmit(search)
                    .onChange(of: query) { _, q in if q.isEmpty { hits = nil } }
            }
            .padding(.horizontal, 10).padding(.vertical, 8)
            .background(RoundedRectangle(cornerRadius: 8).fill(Night.bubble))
            VStack(spacing: 2) {
                let shown = m.meetings.filter { hits == nil || hits!.contains($0.id) }
                if shown.isEmpty {
                    Text(hits == nil ? "No meetings yet." : "Nothing found.").font(Night.font(11)).foregroundStyle(Night.innerMeta).padding(10)
                }
                ForEach(shown) { meet in
                    Button { open(meet.id) } label: {
                        VStack(alignment: .leading, spacing: 3) {
                            HStack {
                                Text(meet.title).font(Night.font(12)).foregroundStyle(Night.innerTitle).lineLimit(1)
                                Spacer()
                                if meet.live { Badge(text: "Live", kind: .live) }
                            }
                            Text([shortDate(meet.date), meet.minutes.map { "\($0) min" }, meet.speakers.isEmpty ? nil : "\(meet.speakers.count) people", tasksIn(meet.id)]
                                .compactMap { $0 }.joined(separator: " · "))
                                .font(Night.font(10)).foregroundStyle(Night.innerMeta)
                        }
                        .padding(.horizontal, 12).padding(.vertical, 9)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(RoundedRectangle(cornerRadius: 8).fill(contents?.meeting.id == meet.id ? Night.bubble : .clear))
                        .contentShape(Rectangle())
                    }.buttonStyle(.plain)
                }
            }
            .padding(6)
            .background(RoundedRectangle(cornerRadius: 14).fill(Night.innerCard))
        }
    }

    @ViewBuilder private var detail: some View {
        if let c = contents {
            VStack(alignment: .leading, spacing: 14) {
                HStack(alignment: .top) {
                    VStack(alignment: .leading, spacing: 4) {
                        title(c.meeting)
                        Text([c.meeting.date, c.meeting.minutes.map { "\($0) min" }].compactMap { $0 }.joined(separator: " · "))
                            .font(Night.font(11)).foregroundStyle(Night.innerMeta)
                    }
                    Spacer()
                    if let p = c.path {
                        Button("Show in Finder") { NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: p)]) }
                            .buttonStyle(GhostButton())
                    }
                    Button("Copy") {
                        NSPasteboard.general.clearContents()
                        NSPasteboard.general.setString(tab == 0 ? c.notes : c.transcript.joined(separator: "\n"), forType: .string)
                    }.buttonStyle(GhostButton())
                }
                if !c.meeting.speakers.isEmpty {
                    // In rows: one line of them would make a big call's page wider than the window.
                    Flow(spacing: 6) {
                        ForEach(allSpeakers ? c.meeting.speakers : Array(c.meeting.speakers.prefix(someSpeakers)), id: \.self) { s in
                            SpeakerChip(name: s, canName: !c.meeting.live && s != (m.setting("meeting", "my_name") as? String ?? "Me")) { nameSpeaker(c.meeting, s, $0) }
                        }
                        if c.meeting.speakers.count > someSpeakers {
                            Button(allSpeakers ? "Show fewer" : "\(c.meeting.speakers.count - someSpeakers) more") { allSpeakers.toggle() }
                                .buttonStyle(GhostButton())
                        }
                    }
                }
                Seg(options: [(0, "Notes"), (1, "Transcript")], selection: $tab)
                let tasks = m.tasks.filter { $0.meeting == c.meeting.id }
                if tab == 0, !tasks.isEmpty {
                    VStack(alignment: .leading, spacing: 0) {
                        SectionHead(title: "Tasks and deadlines", link: "See all") { m.screen = .tasks }
                        TaskList(tasks: tasks, showMeeting: false)
                    }
                }
                CardBox {
                    if tab == 0 {
                        if c.notes.isEmpty {
                            Text(c.meeting.live ? "Still recording. Notes are written when the meeting ends." : "No notes for this meeting: only the transcript was kept.").font(Night.font(12)).foregroundStyle(Night.innerMeta)
                        } else {
                            Markdown(text: tasks.isEmpty ? c.notes : withoutTasks(c.notes, unless: marked), marked: marked)
                        }
                    } else {
                        LazyVStack(alignment: .leading, spacing: 8) {
                            let at = marked.flatMap { c.transcript.firstIndex(of: $0) }
                            ForEach(c.transcript.indices.map { (id: "line \($0)", n: $0) }, id: \.id) { row in
                                if row.n == at {
                                    TranscriptLine(line: c.transcript[row.n]).marked()
                                } else {
                                    TranscriptLine(line: c.transcript[row.n])
                                        .frame(maxWidth: .infinity, alignment: .leading)
                                        .padding(.horizontal, 8).padding(.vertical, 3)
                                        .background(RoundedRectangle(cornerRadius: 6).fill(row.n == taskLine ? Night.bubble : .clear))
                                        .padding(.horizontal, -8).padding(.vertical, -3)
                                }
                            }
                        }
                    }
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        } else {
            CardBox { Text(problem.map { "This meeting can't be opened: \($0)" } ?? "Pick a meeting.").font(Night.font(12)).foregroundStyle(Night.innerMeta) }
        }
    }

    private func tasksIn(_ id: String) -> String? {
        let n = m.tasks.filter { $0.meeting == id && !$0.done }.count
        return n == 0 ? nil : n == 1 ? "1 task" : "\(n) tasks"
    }

    /// The notes without their "Action items", which have their own list above; with them when an
    /// answer's source is one of them.
    private func withoutTasks(_ notes: String, unless source: String?) -> String {
        var skipping = false
        var left: [Substring] = []
        for l in notes.split(separator: "\n", omittingEmptySubsequences: false) {
            if l.hasPrefix("#") { skipping = l.lowercased().contains("action item") }
            if !skipping {
                left.append(l)
            } else if let source, l.trimmingCharacters(in: .whitespaces) == source.trimmingCharacters(in: .whitespaces) {
                return notes
            }
        }
        return left.joined(separator: "\n")
    }

    /// The open meeting's title, or the field to change it.
    @ViewBuilder private func title(_ meet: MeetingInfo) -> some View {
        if newTitle != nil {
            TextField("Meeting title", text: Binding(get: { newTitle ?? "" }, set: { newTitle = $0 }))
                .textFieldStyle(.plain).font(Night.font(16)).foregroundStyle(Night.head)
                .padding(.horizontal, 8).padding(.vertical, 4)
                .background(RoundedRectangle(cornerRadius: 8).fill(Night.bubble))
                .focused($typingTitle)
                .onAppear { typingTitle = true }
                .onSubmit { rename(meet) }
                .onExitCommand { newTitle = nil }
        } else {
            HStack(spacing: 8) {
                Text(meet.title).font(Night.font(16)).foregroundStyle(Night.head)
                if !meet.live {
                    Button { newTitle = meet.title } label: {
                        Image(systemName: "pencil").font(.system(size: 11)).foregroundStyle(Night.innerMeta).contentShape(Rectangle())
                    }
                    .buttonStyle(.plain).help("Rename this meeting").accessibilityLabel("Rename this meeting")
                }
            }
        }
    }

    private func rename(_ meet: MeetingInfo) {
        let title = (newTitle ?? "").trimmingCharacters(in: .whitespaces)
        newTitle = nil
        guard !title.isEmpty, title != meet.title else { return }
        m.engine.request("meeting_rename", ["meeting": meet.id, "title": title]) { r in
            switch r {
            case .success(let v):
                guard let id = (v as? [String: Any])?["id"] as? String else { return }
                if hits != nil { search() } // the results name meetings by id
                m.meetingRenamed(meet.id, to: id, title: title)
                if m.selectedMeeting == meet.id { open(id) }
                m.refreshMeetings()
            case .failure(let e): m.lastError = e.localizedDescription
            }
        }
    }

    private func nameSpeaker(_ meet: MeetingInfo, _ from: String, _ to: String) {
        m.engine.request("meeting_name_speaker", ["meeting": meet.id, "from": from, "to": to]) { r in
            switch r {
            case .success:
                if m.selectedMeeting == meet.id { open(meet.id) }
                m.refreshMeetings()
            case .failure(let e): m.lastError = e.localizedDescription
            }
        }
    }

    private func open(_ id: String) {
        if contents?.meeting.id != id { allSpeakers = false; newTitle = nil; taskLine = nil }
        m.selectedMeeting = id
        marked = nil
        m.engine.call("meeting_read", ["meeting": id], as: MeetingContents.self) { r in
            guard m.selectedMeeting == id else { return } // another was picked meanwhile
            switch r {
            case .success(let c):
                contents = c; problem = nil
                if let line = m.sourceLine {
                    m.sourceLine = nil
                    tab = c.transcript.contains(line) ? 1 : 0
                    marked = line
                    taskLine = nil
                } else {
                    showLine(c)
                }
            case .failure(let e): contents = nil; problem = e.localizedDescription
            }
        }
    }

    /// Opens the transcript at the line a task was said in.
    private func showLine(_ c: MeetingContents) {
        guard let at = m.selectedLine.flatMap(seconds) else { return }
        m.selectedLine = nil
        let line = c.transcript.lastIndex { l in l.dropFirst().split(separator: "]").first.flatMap { seconds(String($0)) }.map { $0 <= at } ?? false }
        guard let line else { return }
        tab = 1
        taskLine = line
        // Once the transcript is laid out.
        DispatchQueue.main.async { m.rowInView = "line \(line)" }
    }

    /// "12:40" → 760.
    private func seconds(_ clock: String) -> Int? {
        let parts = clock.split(separator: ":").map { Int($0) }
        return parts.isEmpty || parts.contains(nil) ? nil : parts.reduce(0) { $0 * 60 + $1! }
    }

    private func search() {
        let q = query.trimmingCharacters(in: .whitespaces)
        guard !q.isEmpty else { hits = nil; return }
        m.engine.request("search", ["q": q]) { r in
            if case .success(let v) = r, let arr = v as? [[String: Any]] {
                hits = Array(Set(arr.compactMap { $0["id"] as? String }))
            }
        }
    }
}

/// Someone in a meeting. A click names them, or confirms a name whisp isn't sure of ("Asha Verma?").
struct SpeakerChip: View {
    @EnvironmentObject private var m: AppModel
    var name: String
    var canName: Bool
    var give: (String) -> Void
    @State private var asking = false

    private var unsure: Bool { name.count > 1 && name.hasSuffix("?") }
    private var unnamed: Bool { name.hasPrefix("Speaker ") && Int(name.dropFirst(8)) != nil }

    var body: some View {
        Button { asking = true } label: {
            HStack(spacing: 6) {
                NameChip(name: name).scaleEffect(0.8).frame(width: 20, height: 20)
                Text(name).font(Night.font(11)).foregroundStyle(unsure || unnamed ? Night.innerMeta : Night.innerTitle).lineLimit(1)
            }
            .padding(.leading, 3).padding(.trailing, 9).padding(.vertical, 3)
            .background(RoundedRectangle(cornerRadius: 8).fill(Night.bubble))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .allowsHitTesting(canName)
        .help(unsure ? "whisp isn't sure of this name. Click to confirm or change it." : "Click to name this person")
        .accessibilityLabel(unsure ? "\(name.dropLast()), not certain. Confirm or change the name" : "\(name). Change the name")
        .popover(isPresented: $asking, arrowEdge: .bottom) {
            NameBox(guess: unsure ? String(name.dropLast()) : nil, start: unsure ? String(name.dropLast()) : unnamed ? "" : name,
                    later: (m.setting("meeting", "remember_voices") as? Bool) ?? true) { to in
                asking = false
                if !to.isEmpty, to != name { give(to) }
            }
        }
    }
}

/// The box a click on a person opens. It holds what is typed itself: kept in the chip, the button
/// would go on showing what the text was before the box opened.
private struct NameBox: View {
    var guess: String?
    /// Whether whisp keeps voices, so that it knows this person in the next call (`[meeting] remember_voices`).
    var later: Bool
    var done: (String) -> Void
    @State private var typed: String
    @FocusState private var typing: Bool

    init(guess: String?, start: String, later: Bool, done: @escaping (String) -> Void) {
        self.guess = guess
        self.later = later
        self.done = done
        _typed = State(initialValue: start)
    }

    private var name: String { typed.trimmingCharacters(in: .whitespaces) }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(guess.map { "Is this \($0)?" } ?? "Who is this?").font(Night.font(12)).foregroundStyle(Night.head)
            TextField("Name", text: $typed)
                .textFieldStyle(.plain).font(Night.font(12)).foregroundStyle(Night.innerTitle)
                .padding(.horizontal, 8).padding(.vertical, 6)
                .background(RoundedRectangle(cornerRadius: 8).fill(Night.bubble))
                .focused($typing).onAppear { typing = true }
                .onSubmit { done(name) }
            HStack {
                Text(later ? "whisp uses it in later calls too." : "For this meeting only.").font(Night.font(10)).foregroundStyle(Night.innerMeta)
                Spacer()
                Button(name == guess ? "Yes" : "Save") { done(name) }.buttonStyle(GhostButton())
            }
        }
        .padding(14).frame(width: 300).background(Night.innerCard)
    }
}

private struct BackToAnswer: EnvironmentKey { static let defaultValue: (() -> Void)? = nil }
extension EnvironmentValues {
    /// Goes back up to the answer whose source is shown.
    var backToAnswer: (() -> Void)? {
        get { self[BackToAnswer.self] }
        set { self[BackToAnswer.self] = newValue }
    }
}

/// The line an answer came from, with the way back.
private struct MarkedLine: ViewModifier {
    @Environment(\.backToAnswer) private var back
    func body(content: Content) -> some View {
        HStack(alignment: .top, spacing: 10) {
            content.frame(maxWidth: .infinity, alignment: .leading)
            if let back { Button("Back to the answer", action: back).buttonStyle(GhostButton()) }
        }
        .padding(8)
        .background(RoundedRectangle(cornerRadius: 8).fill(Night.nameChip.opacity(0.55)))
        .padding(.horizontal, -8)
        .id("marked")
    }
}
extension View {
    func marked() -> some View { modifier(MarkedLine()) }
}

/// `[mm:ss] Speaker (lang): text`
struct TranscriptLine: View {
    var line: String
    var body: some View {
        let (time, rest) = split(line)
        HStack(alignment: .top, spacing: 10) {
            Text(time).font(Night.font(10).monospacedDigit()).foregroundStyle(Night.innerMeta).frame(width: 42, alignment: .leading)
            CaptionLine(line: rest)
        }
    }
    private func split(_ l: String) -> (String, String) {
        guard l.hasPrefix("["), let close = l.firstIndex(of: "]") else { return ("", l) }
        let t = String(l[l.index(after: l.startIndex)..<close])
        var rest = String(l[l.index(after: close)...]).trimmingCharacters(in: .whitespaces)
        // Drop the language tag after the name: "Priya (en): …" → "Priya: …"
        if let colon = rest.firstIndex(of: ":"), let paren = rest[..<colon].lastIndex(of: "(") {
            rest = rest[..<paren].trimmingCharacters(in: .whitespaces) + String(rest[colon...])
        }
        return (t, rest)
    }
}

/// Just enough Markdown for meeting notes: headings, bullets, checkboxes, bold.
struct Markdown: View {
    var text: String
    /// A line to show as an answer's source.
    var marked: String? = nil
    /// In an answer: opens the source `[1]` stands for.
    var source: ((Int) -> Void)? = nil

    var body: some View {
        let lines = text.split(separator: "\n", omittingEmptySubsequences: false).map(String.init)
        let at = marked.flatMap { m in lines.firstIndex { $0.trimmingCharacters(in: .whitespaces) == m.trimmingCharacters(in: .whitespaces) } }
        VStack(alignment: .leading, spacing: 6) {
            ForEach(Array(lines.enumerated()), id: \.offset) { i, line in
                if i == at { row(line).marked() } else { row(line) }
            }
        }
        .textSelection(.enabled)
        // In an answer only sources open: nothing said in a meeting becomes a link to somewhere.
        .environment(\.openURL, OpenURLAction { url in
            guard let source else { return .systemAction }
            if url.scheme == "whisp-source", let n = Int(url.lastPathComponent) { source(n) }
            return .handled
        })
    }

    @ViewBuilder private func row(_ line: String) -> some View {
        let t = line.trimmingCharacters(in: .whitespaces)
        if t.isEmpty {
            Color.clear.frame(height: 2)
        } else if t.hasPrefix("#") {
            Text(t.drop(while: { $0 == "#" }).trimmingCharacters(in: .whitespaces))
                .font(Night.font(13, .medium)).foregroundStyle(Night.head).padding(.top, 6)
        } else if t.hasPrefix("- [ ]") || t.hasPrefix("- [x]") {
            HStack(alignment: .top, spacing: 8) {
                Image(systemName: t.hasPrefix("- [x]") ? "checkmark.square" : "square").font(.system(size: 11)).foregroundStyle(Night.innerMeta)
                inline(String(t.dropFirst(5)))
            }
        } else if t.hasPrefix("- ") || t.hasPrefix("* ") {
            HStack(alignment: .top, spacing: 8) {
                Text("•").foregroundStyle(Night.innerMeta)
                inline(String(t.dropFirst(2)))
            }.padding(.leading, CGFloat(line.prefix(while: { $0 == " " }).count) * 6)
        } else {
            inline(t)
        }
    }
    private func inline(_ s: String) -> some View {
        Text(styled(s))
            .font(Night.font(12)).foregroundStyle(Night.innerTitle).lineSpacing(3)
            .fixedSize(horizontal: false, vertical: true)
    }
}

extension Markdown {
    private func styled(_ s: String) -> AttributedString {
        var out = (try? AttributedString(markdown: s)) ?? AttributedString(s)
        guard source != nil else { return out }
        var from = out.startIndex
        while let open = out[from...].range(of: "["), let close = out[open.upperBound...].range(of: "]") {
            if let n = Int(String(out[open.upperBound..<close.lowerBound].characters)) {
                out[open.lowerBound..<close.upperBound].link = URL(string: "whisp-source:///\(n)")
                out[open.lowerBound..<close.upperBound].foregroundColor = Night.head
            }
            from = close.upperBound
        }
        return out
    }
}

// MARK: Agent

struct AgentView: View {
    @EnvironmentObject var m: AppModel
    @State private var requests: [AgentRequest] = []
    @State private var memory: [MemoryEntry] = []
    @State private var query = ""
    @State private var open: Int?

    var body: some View {
        VStack(alignment: .leading, spacing: 20) {
            HStack(alignment: .bottom) {
                PageTitle(title: "Agent", subtitle: m.agentOn
                          ? "Say “wisp” or hold \(describe(m.setting("agent", "hotkey"))), then ask. Everything it did is listed here."
                          : "The agent acts on your Mac when you ask: opens apps, drafts mail, starts projects.")
                Spacer()
                Toggle(isOn: Binding(get: { m.agentOn }, set: { m.setAgent($0) })) {
                    Text(m.agentOn ? "On" : "Off").font(Night.font(12)).foregroundStyle(Night.innerTitle)
                }.toggleStyle(.switch).controlSize(.small)
                if m.agentOn {
                    Button { m.agentListen() } label: { Label("Ask", systemImage: "waveform") }.buttonStyle(PrimaryButton())
                }
            }
            HStack(alignment: .top, spacing: 20) {
                VStack(alignment: .leading, spacing: 10) {
                    HStack(spacing: 6) {
                        Image(systemName: "magnifyingglass").font(.system(size: 11)).foregroundStyle(Night.innerMeta)
                        TextField("Search what it did", text: $query).textFieldStyle(.plain).font(Night.font(12))
                            .onSubmit(load)
                    }
                    .padding(.horizontal, 10).padding(.vertical, 8)
                    .background(RoundedRectangle(cornerRadius: 8).fill(Night.bubble))
                    VStack(spacing: 4) {
                        if requests.isEmpty {
                            Text("Nothing yet.").font(Night.font(12)).foregroundStyle(Night.innerMeta).padding(14)
                                .frame(maxWidth: .infinity, alignment: .leading)
                        }
                        ForEach(requests) { r in request(r) }
                    }
                    .padding(6)
                    .background(RoundedRectangle(cornerRadius: 14).fill(Night.innerCard))
                }
                VStack(alignment: .leading, spacing: 0) {
                    SectionHead(title: "What whisp has learned")
                    VStack(alignment: .leading, spacing: 10) {
                        if memory.isEmpty {
                            Text("When you tell it “remember…”, or it works out which app you use for what, it shows up here.")
                                .font(Night.font(11)).foregroundStyle(Night.innerMeta)
                        }
                        ForEach(memory, id: \.key) { e in
                            HStack(alignment: .top) {
                                VStack(alignment: .leading, spacing: 3) {
                                    Text(e.value).font(Night.font(12)).foregroundStyle(Night.innerTitle).fixedSize(horizontal: false, vertical: true)
                                    Text(e.kind).font(Night.font(10)).foregroundStyle(Night.innerMeta)
                                }
                                Spacer()
                                Button { forget(e.key) } label: { Image(systemName: "xmark").font(.system(size: 9)) }
                                    .buttonStyle(.plain).foregroundStyle(Night.innerMeta).help("Forget")
                            }
                        }
                    }
                    .padding(16)
                    .background(RoundedRectangle(cornerRadius: 14).fill(Night.innerCard))
                }
                .frame(width: 280)
            }
        }
        .onAppear(perform: load)
    }

    private func request(_ r: AgentRequest) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Button { open = open == r.id ? nil : r.id } label: {
                HStack(alignment: .top, spacing: 10) {
                    VStack(alignment: .leading, spacing: 4) {
                        Text("“\(r.asked)”").font(Night.font(12)).foregroundStyle(Night.innerTitle).lineLimit(2)
                        if let a = r.answer, !a.isEmpty {
                            Text(a).font(Night.font(11)).foregroundStyle(Night.bubbleText).lineLimit(open == r.id ? nil : 1)
                        }
                    }
                    Spacer()
                    if r.failed { Badge(text: r.stopped ? "Stopped" : "Failed", kind: .live) }
                    Text(time(r.at)).font(Night.font(10)).foregroundStyle(Night.innerMeta)
                }
                .contentShape(Rectangle())
            }.buttonStyle(.plain)
            if open == r.id {
                VStack(alignment: .leading, spacing: 5) {
                    ForEach(Array(r.entries.filter { $0.kind == "step" || $0.kind == "asked" }.enumerated()), id: \.offset) { _, e in
                        HStack(alignment: .top, spacing: 8) {
                            Image(systemName: e.error == true ? "xmark.circle" : (e.kind == "asked" ? "questionmark.circle" : "checkmark.circle"))
                                .font(.system(size: 10)).foregroundStyle(e.error == true ? Night.live : Night.ready)
                            Text(e.text + (e.kind == "asked" && !(e.detail ?? "").isEmpty ? " → \(e.detail!)" : ""))
                                .font(Night.font(11)).foregroundStyle(Night.bubbleText).fixedSize(horizontal: false, vertical: true)
                        }
                    }
                }
                .padding(.horizontal, 12).padding(.vertical, 10)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(RoundedRectangle(cornerRadius: 8).fill(Night.bubble))
            }
        }
        .padding(.horizontal, 14).padding(.vertical, 10)
    }

    private func time(_ rfc: String) -> String {
        let f = ISO8601DateFormatter()
        f.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        let d = f.date(from: rfc) ?? ISO8601DateFormatter().date(from: rfc)
        guard let d else { return "" }
        let o = DateFormatter()
        o.dateFormat = Calendar.current.isDateInToday(d) ? "HH:mm" : "d MMM"
        return o.string(from: d)
    }

    private func load() {
        var args: [String: Any] = ["limit": 60]
        if !query.isEmpty { args["q"] = query }
        m.engine.call("agent_activity", args, as: [AgentRequest].self) { if case .success(let r) = $0 { requests = r } }
        m.engine.request("agent_memory") { r in
            guard case .success(let v) = r, let d = v as? [String: [String: Any]] else { return }
            memory = d.map { MemoryEntry(key: $0.key, kind: $0.value["kind"] as? String ?? "", value: $0.value["value"] as? String ?? "", uses: $0.value["uses"] as? Int ?? 0) }
                .sorted { $0.uses > $1.uses }
        }
    }

    private func forget(_ key: String) {
        m.engine.request("agent_forget", ["key": key]) { _ in load() }
    }
}

// MARK: Dictionary

struct DictionaryView: View {
    @EnvironmentObject var m: AppModel
    @State private var word = ""
    @State private var heard = ""
    @State private var written = ""

    var words: [String] { (m.setting("dictation", "words") as? [String]) ?? [] }
    var replacements: [String: String] { (m.setting("dictation", "replacements") as? [String: String]) ?? [:] }

    var body: some View {
        VStack(alignment: .leading, spacing: 20) {
            PageTitle(title: "Dictionary", subtitle: "Words whisp should always hear right. Colleagues' names and terms from Teams calls are picked up on their own.")
            HStack(spacing: 10) {
                TextField("Add a word or name…", text: $word)
                    .textFieldStyle(.plain).font(Night.font(13)).foregroundStyle(Night.innerTitle)
                    .padding(.horizontal, 11).padding(.vertical, 9)
                    .background(RoundedRectangle(cornerRadius: 8).fill(Night.bubble))
                    .onSubmit(add)
                Button("Add", action: add).buttonStyle(PrimaryButton()).disabled(word.trimmingCharacters(in: .whitespaces).isEmpty)
            }
            VStack(spacing: 0) {
                if words.isEmpty {
                    Text("No words yet.").font(Night.font(12)).foregroundStyle(Night.innerMeta).padding(14)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
                ForEach(words, id: \.self) { w in
                    HStack {
                        Text(w).font(Night.font(12)).foregroundStyle(Night.innerTitle)
                        Spacer()
                        Button { save(words.filter { $0 != w }) } label: { Image(systemName: "xmark").font(.system(size: 9)) }
                            .buttonStyle(.plain).foregroundStyle(Night.innerMeta)
                    }
                    .padding(.horizontal, 18).padding(.vertical, 12)
                }
            }
            .padding(.vertical, 4)
            .background(RoundedRectangle(cornerRadius: 14).fill(Night.innerCard))

            VStack(alignment: .leading, spacing: 0) {
                SectionHead(title: "Replacements")
                VStack(spacing: 0) {
                    ForEach(replacements.keys.sorted(), id: \.self) { k in
                        HStack(spacing: 12) {
                            Text(k).font(Night.font(11)).foregroundStyle(Night.langInk)
                                .padding(.horizontal, 8).padding(.vertical, 3)
                                .background(RoundedRectangle(cornerRadius: 6).fill(Night.bubble))
                            Image(systemName: "arrow.right").font(.system(size: 9)).foregroundStyle(Night.innerMeta)
                            Text(replacements[k] ?? "").font(Night.font(12)).foregroundStyle(Night.innerTitle)
                            Spacer()
                            Button { var r = replacements; r[k] = nil; m.set("dictation", "replacements", r, restart: false) } label: {
                                Image(systemName: "xmark").font(.system(size: 9))
                            }.buttonStyle(.plain).foregroundStyle(Night.innerMeta)
                        }
                        .padding(.horizontal, 18).padding(.vertical, 11)
                    }
                    HStack(spacing: 10) {
                        TextField("Heard as", text: $heard).textFieldStyle(.plain).font(Night.font(12))
                        Image(systemName: "arrow.right").font(.system(size: 9)).foregroundStyle(Night.innerMeta)
                        TextField("Write as", text: $written).textFieldStyle(.plain).font(Night.font(12)).onSubmit(addReplacement)
                        Button("Add", action: addReplacement).buttonStyle(GhostButton())
                    }
                    .padding(.horizontal, 18).padding(.vertical, 11)
                }
                .padding(.vertical, 4)
                .background(RoundedRectangle(cornerRadius: 14).fill(Night.innerCard))
            }
        }
    }

    private func add() {
        let w = word.trimmingCharacters(in: .whitespaces)
        guard !w.isEmpty, !words.contains(where: { $0.caseInsensitiveCompare(w) == .orderedSame }) else { word = ""; return }
        save(words + [w])
        word = ""
    }

    private func addReplacement() {
        let h = heard.trimmingCharacters(in: .whitespaces), w = written.trimmingCharacters(in: .whitespaces)
        guard !h.isEmpty, !w.isEmpty else { return }
        var r = replacements
        r[h] = w
        m.set("dictation", "replacements", r, restart: false)
        heard = ""; written = ""
    }

    private func save(_ list: [String]) {
        // Dictation reads the live settings, so new words count from the next dictation.
        m.set("dictation", "words", list, restart: false)
    }
}
