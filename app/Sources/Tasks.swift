import SwiftUI

/// A task someone took, or a deadline that came up, in a meeting.
struct MeetingTask: Codable, Identifiable, Hashable {
    var id: String
    /// The meeting's id, title and start ("2026-12-28 10:30").
    var meeting: String
    var meetingTitle: String
    var meetingDate: String
    var text: String
    /// Who took it, as the transcript names them. Nothing when nobody did.
    var owner: String?
    /// Whether that name is certain ("Speaker 2" and guessed names aren't).
    var ownerSure: Bool
    var mine: Bool
    /// "2026-12-30", when a day can be told from what was said.
    var due: String?
    /// The words the deadline was given in: "by Wednesday", "after the audit".
    var dueSaid: String?
    /// Where in the recording it was said: "12:40".
    var at: String?
    /// The transcript lines it comes from.
    var said: [String]
    var done: Bool
    /// People in that meeting, to pick an owner from.
    var people: [String]

    static let day: DateFormatter = {
        let f = DateFormatter()
        f.locale = Locale(identifier: "en_US_POSIX")
        f.dateFormat = "yyyy-MM-dd"
        return f
    }()

    /// Days from today to the deadline: negative when it has passed.
    var daysLeft: Int? {
        guard let due, let d = Self.day.date(from: due) else { return nil }
        let cal = Calendar.current
        return cal.dateComponents([.day], from: cal.startOfDay(for: Date()), to: cal.startOfDay(for: d)).day
    }

    /// "Today", "Tomorrow", "Wed 30 Dec", or the words it was said in when no day is certain.
    var dueLabel: String? {
        guard let due, let d = Self.day.date(from: due), let left = daysLeft else { return dueSaid }
        if left == 0 { return "Today" }
        if left == 1 { return "Tomorrow" }
        let f = DateFormatter()
        f.dateFormat = "EEE d MMM"
        return f.string(from: d)
    }

    /// Long past, or without a day and from weeks ago: kept out of the way.
    var old: Bool {
        if let left = daysLeft { return left < -7 }
        guard let met = Self.day.date(from: String(meetingDate.prefix(10))) else { return false }
        return Date().timeIntervalSince(met) > 15 * 86400
    }

    enum Group: String, CaseIterable { case overdue = "Overdue", today = "Today", week = "Next 7 days", later = "Later", none = "No exact date" }
    var group: Group {
        guard let left = daysLeft else { return .none }
        return left < 0 ? .overdue : left == 0 ? .today : left < 7 ? .week : .later
    }
}

// MARK: The Tasks page

struct TasksView: View {
    @EnvironmentObject var m: AppModel
    @State private var mineOnly = false
    @AppStorage("tasksByMeeting") private var byMeeting = false
    /// A day picked in the strip.
    @State private var day: String?
    @State private var showDone = false
    @State private var showOld = false

    var body: some View {
        VStack(alignment: .leading, spacing: 20) {
            HStack(alignment: .bottom) {
                PageTitle(title: "Tasks", subtitle: summary)
                Spacer()
                Seg(options: [(false, "Everyone"), (true, "Mine")], selection: $mineOnly)
                Seg(options: [(false, "By date"), (true, "By meeting")], selection: $byMeeting)
            }
            if let e = m.lastError {
                Text(e).font(Night.font(11)).foregroundStyle(Night.live).onTapGesture { m.lastError = nil }
            }
            WeekStrip(tasks: open, day: $day)
            if shown.isEmpty {
                CardBox {
                    Text(all.isEmpty
                         ? "Nothing yet. When someone takes a task or names a deadline in a meeting, it shows up here once the call ends."
                         : "Nothing due here.")
                        .font(Night.font(12)).foregroundStyle(Night.innerMeta)
                }
            }
            if byMeeting { meetings } else { dates }
            if !old.isEmpty {
                Button(showOld ? "Hide older" : "Show \(old.count) older") { showOld.toggle() }.buttonStyle(GhostButton())
                if showOld { TaskList(tasks: old) }
            }
            if !finished.isEmpty {
                Button(showDone ? "Hide done" : "Show \(finished.count) done") { showDone.toggle() }.buttonStyle(GhostButton())
                if showDone { TaskList(tasks: finished) }
            }
        }
        .onAppear { m.refreshTasks() }
    }

    private var all: [MeetingTask] { m.tasks.filter { !mineOnly || $0.mine } }
    private var open: [MeetingTask] { all.filter { !$0.done && !$0.old } }
    private var old: [MeetingTask] { day == nil ? all.filter { !$0.done && $0.old } : [] }
    private var finished: [MeetingTask] { day == nil ? all.filter(\.done) : [] }
    private var shown: [MeetingTask] {
        open.filter { day == nil || $0.due == day }.sorted { ($0.due ?? "9", $0.meetingDate) < ($1.due ?? "9", $1.meetingDate) }
    }

    private var summary: String {
        let late = open.filter { $0.group == .overdue }.count, today = open.filter { $0.group == .today }.count
        let parts = [late > 0 ? "\(late) overdue" : nil, today > 0 ? "\(today) due today" : nil, "\(open.count) open"].compactMap { $0 }
        return parts.joined(separator: " · ") + ", from what was said in your meetings."
    }

    private var dates: some View {
        ForEach(MeetingTask.Group.allCases, id: \.self) { g in
            let rows = shown.filter { $0.group == g }
            if !rows.isEmpty {
                VStack(alignment: .leading, spacing: 0) {
                    head(g.rawValue, rows.count, late: g == .overdue)
                    TaskList(tasks: rows)
                }
            }
        }
    }

    private var meetings: some View {
        let ids = shown.map(\.meeting).reduce(into: [String]()) { if !$0.contains($1) { $0.append($1) } }.sorted(by: >)
        return ForEach(ids, id: \.self) { id in
            let rows = shown.filter { $0.meeting == id }
            VStack(alignment: .leading, spacing: 0) {
                HStack(spacing: 8) {
                    Text(rows[0].meetingTitle).font(Night.font(13)).foregroundStyle(Night.innerTitle).lineLimit(1)
                    Text(shortDate(rows[0].meetingDate)).font(Night.font(11)).foregroundStyle(Night.innerMeta)
                    Spacer()
                    Button("Open meeting") { m.openMeeting(id) }
                        .buttonStyle(.plain).font(Night.font(11)).foregroundStyle(Night.innerMeta)
                }.padding(.bottom, 10)
                TaskList(tasks: rows, showMeeting: false)
            }
        }
    }

    private func head(_ t: String, _ n: Int, late: Bool) -> some View {
        HStack(spacing: 7) {
            Text(t).font(Night.font(13)).foregroundStyle(late ? Night.live : Night.winText)
            Text("\(n)").font(Night.font(11)).foregroundStyle(Night.innerMeta)
        }.padding(.bottom, 10)
    }
}

/// The next seven days, with a bar for each task due (light: yours). A click shows only that day.
struct WeekStrip: View {
    var tasks: [MeetingTask]
    @Binding var day: String?

    var body: some View {
        HStack(spacing: 6) {
            ForEach(0..<7, id: \.self) { i in cell(Calendar.current.date(byAdding: .day, value: i, to: Date())!, first: i == 0) }
        }
        .padding(6)
        .background(RoundedRectangle(cornerRadius: 14).fill(Night.innerCard))
    }

    private func cell(_ date: Date, first: Bool) -> some View {
        let key = MeetingTask.day.string(from: date)
        let due = tasks.filter { $0.due == key }.sorted { $0.mine && !$1.mine }
        let on = day == key
        return Button { day = on ? nil : key } label: {
            VStack(alignment: .leading, spacing: 7) {
                HStack(spacing: 5) {
                    Text(first ? "Today" : name(date)).font(Night.font(10)).foregroundStyle(first || on ? Night.innerTitle : Night.innerMeta)
                    Spacer(minLength: 0)
                    if !due.isEmpty { Text("\(due.count)").font(Night.font(10)).foregroundStyle(Night.innerMeta) }
                }
                Text("\(Calendar.current.component(.day, from: date))").font(Night.font(16)).foregroundStyle(due.isEmpty ? Night.innerMeta : Night.head)
                HStack(spacing: 3) {
                    ForEach(due.prefix(5)) { t in Capsule().fill(t.mine ? Night.head : Night.pillIdle).frame(width: 12, height: 3) }
                }.frame(height: 3)
            }
            .padding(.horizontal, 11).padding(.vertical, 9)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(RoundedRectangle(cornerRadius: 9).fill(first || on ? Night.bubble : .clear))
            .overlay(RoundedRectangle(cornerRadius: 9).stroke(on ? Night.keycapBorder : .clear, lineWidth: 1))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help(due.isEmpty ? "Nothing due" : "Show only what is due this day")
    }

    private func name(_ d: Date) -> String {
        let f = DateFormatter()
        f.dateFormat = "EEE"
        return f.string(from: d)
    }
}

// MARK: Rows

struct TaskList: View {
    var tasks: [MeetingTask]
    var showMeeting = true
    var body: some View {
        VStack(spacing: 2) {
            ForEach(tasks) { t in TaskRow(task: t, showMeeting: showMeeting) }
        }
        .padding(6)
        .background(RoundedRectangle(cornerRadius: 14).fill(Night.innerCard))
    }
}

/// One task. A click shows the words it comes from.
struct TaskRow: View {
    @EnvironmentObject var m: AppModel
    var task: MeetingTask
    var showMeeting = true
    @State private var hover = false
    @State private var changing = false

    private var expanded: Bool { m.openTask == task.id }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(alignment: .top, spacing: 11) {
                Button { m.setTask(task, done: !task.done) } label: {
                    Image(systemName: task.done ? "checkmark.circle.fill" : "circle").font(.system(size: 14))
                        .foregroundStyle(task.done ? Night.ready : Night.pillIdle).contentShape(Rectangle())
                }
                .padding(.top, 2)
                .buttonStyle(.plain).help(task.done ? "Not done" : "Done").accessibilityLabel(task.done ? "Mark as not done" : "Mark as done")
                VStack(alignment: .leading, spacing: 3) {
                    Text(task.text).font(Night.font(12)).foregroundStyle(task.done ? Night.innerMeta : Night.head.opacity(0.92))
                        .strikethrough(task.done).lineLimit(expanded ? nil : 2).fixedSize(horizontal: false, vertical: true)
                    if !source.isEmpty { Text(source).font(Night.font(10)).foregroundStyle(Night.innerMeta).lineLimit(1) }
                }
                .padding(.top, 2)
                Spacer(minLength: 12)
                OwnerTag(task: task)
                Text(task.dueLabel ?? "No date").font(Night.font(11)).lineLimit(1)
                    .foregroundStyle(task.group == .overdue && !task.done ? Night.live : task.group == .today ? Night.head : task.due == nil ? Night.innerMeta : Night.innerTitle)
                    .frame(width: 92, alignment: .trailing)
                    .padding(.top, 3)
            }
            if expanded { evidence.padding(.leading, 26).padding(.top, 10) }
        }
        .padding(.horizontal, 12).padding(.vertical, 9)
        .background(RoundedRectangle(cornerRadius: 9).fill(expanded || hover ? Night.bubble : .clear))
        .contentShape(Rectangle())
        .onTapGesture { m.openTask = expanded ? nil : task.id }
        .onHover { hover = $0 }
    }

    private var source: String {
        [showMeeting ? task.meetingTitle : nil, showMeeting ? shortDate(task.meetingDate) : nil, task.due == nil ? nil : task.dueSaid.map { "“\($0)”" }]
            .compactMap { $0 }.joined(separator: " · ")
    }

    private var unsure: String {
        guard let who = task.owner else { return "Nobody took this. Give it to" }
        let voice = who == "Others" || who == "Room" || who.hasPrefix("Speaker ")
        return voice ? "whisp doesn't know who \(who) is. Pick" : "whisp isn't sure this is \(who). Pick"
    }

    private var evidence: some View {
        VStack(alignment: .leading, spacing: 10) {
            if !task.said.isEmpty {
                VStack(alignment: .leading, spacing: 7) {
                    ForEach(Array(task.said.enumerated()), id: \.offset) { _, l in TranscriptLine(line: l) }
                }
                .padding(.horizontal, 12).padding(.vertical, 10)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(RoundedRectangle(cornerRadius: 8).fill(Night.innerCard))
            }
            if changing {
                TaskEditor(task: task) { changing = false }
            } else if !task.ownerSure, !task.people.isEmpty {
                HStack(spacing: 6) {
                    Text(unsure)
                        .font(Night.font(11)).foregroundStyle(Night.innerMeta)
                    ForEach(task.people.prefix(4), id: \.self) { p in
                        Button(p == m.myName ? "You" : p) { m.setTask(task, owner: p) }.buttonStyle(GhostButton())
                    }
                }
            }
            HStack(spacing: 6) {
                Button("Open meeting\(task.at.map { " at \($0)" } ?? "")") { m.openMeeting(task.meeting, at: task.at) }.buttonStyle(GhostButton())
                if !changing {
                    Button("Change") { changing = true }.buttonStyle(GhostButton()).help("Change the task, its owner or its date")
                }
                Spacer()
                Button("Not a task") { m.dropTask(task) }.buttonStyle(.plain).font(Night.font(11)).foregroundStyle(Night.innerMeta)
            }
        }
    }
}

/// A task's words, owner and day, to put right by hand.
struct TaskEditor: View {
    @EnvironmentObject var m: AppModel
    var task: MeetingTask
    var close: () -> Void
    @State private var text: String
    @State private var owner: String
    @State private var dated: Bool
    @State private var date: Date

    init(task: MeetingTask, close: @escaping () -> Void) {
        self.task = task
        self.close = close
        _text = State(initialValue: task.text)
        _owner = State(initialValue: task.owner ?? "")
        _dated = State(initialValue: task.due != nil)
        _date = State(initialValue: task.due.flatMap { MeetingTask.day.date(from: $0) } ?? Date())
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            field("Task", $text)
            HStack(spacing: 8) {
                field("Owner (empty: nobody)", $owner).frame(width: 200)
                ForEach(task.people.filter { $0 != owner }.prefix(3), id: \.self) { p in
                    Button(p == m.myName ? "You" : p) { owner = p }.buttonStyle(GhostButton())
                }
            }
            HStack(spacing: 8) {
                Toggle("Due", isOn: $dated).toggleStyle(.checkbox).font(Night.font(11)).foregroundStyle(Night.innerTitle)
                if dated { DatePicker("", selection: $date, displayedComponents: .date).labelsHidden().controlSize(.small).font(Night.font(11)) }
                Spacer()
                Button("Cancel", action: close).buttonStyle(GhostButton())
                Button("Save", action: save).buttonStyle(PrimaryButton()).disabled(words.isEmpty)
            }
        }
        // A click between the fields is not one on the row.
        .contentShape(Rectangle()).onTapGesture {}
    }

    private var words: String { text.trimmingCharacters(in: .whitespacesAndNewlines) }

    private func field(_ name: String, _ value: Binding<String>) -> some View {
        TextField(name, text: value)
            .textFieldStyle(.plain).font(Night.font(12)).foregroundStyle(Night.head)
            .padding(.horizontal, 10).padding(.vertical, 7)
            .background(RoundedRectangle(cornerRadius: 8).fill(Night.innerCard))
            .onSubmit(save)
    }

    /// Only what was changed, so a deadline's own words stay when just the owner is new.
    private func save() {
        guard !words.isEmpty else { return }
        var change: [String: Any] = [:]
        if words != task.text { change["text"] = words }
        let who = owner.trimmingCharacters(in: .whitespaces)
        if who != task.owner ?? "" { change["owner"] = who }
        let day = dated ? MeetingTask.day.string(from: date) : ""
        // Without a day the deadline's words stay, unless the day was taken away here.
        if day != task.due ?? "" { change["due"] = day }
        if !change.isEmpty { m.setTask(task, change) }
        close()
    }
}

/// Who took it: a solid chip when certain, dashed when not.
struct OwnerTag: View {
    var task: MeetingTask
    var body: some View {
        let name = task.mine ? "You" : task.owner ?? "No owner"
        HStack(spacing: 5) {
            Text(task.owner == nil ? name : task.ownerSure ? name : name + "?").font(Night.font(11)).lineLimit(1)
                .foregroundStyle(task.mine ? Night.btnInk : task.ownerSure ? Night.innerTitle : Night.innerMeta)
        }
        .padding(.horizontal, 8).padding(.vertical, 3)
        .background(RoundedRectangle(cornerRadius: 6).fill(task.mine ? Night.btnLight : task.ownerSure ? Night.keycapBg : .clear))
        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(task.ownerSure ? .clear : Night.pillIdle, style: StrokeStyle(lineWidth: 1, dash: [3, 2.5])))
        .help(task.ownerSure ? "" : task.owner == nil ? "It came up, and nobody took it" : "Not sure who this is")
    }
}
