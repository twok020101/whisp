import AppKit
import SwiftUI

struct MainWindow: View {
    @EnvironmentObject var m: AppModel

    var body: some View {
        VStack(spacing: 0) {
            titlebar
            if m.showSetup {
                SetupView(done: {
                    UserDefaults.standard.set(true, forKey: "setupDone")
                    m.showSetup = false
                })
            } else {
                HStack(spacing: 0) {
                    Sidebar()
                    Rectangle().fill(Night.rule).frame(width: 1)
                    ScrollViewReader { page in
                        ScrollView {
                            screen
                                .padding(.horizontal, 44).padding(.top, 28).padding(.bottom, 26)
                                .frame(maxWidth: .infinity, alignment: .leading)
                        }
                        .scrollIndicators(.never)
                        .onChange(of: m.rowInView) { _, row in
                            guard let row else { return }
                            page.scrollTo(row, anchor: .center)
                            m.rowInView = nil
                        }
                    }
                }
            }
        }
        .background(Night.winFace)
        .preferredColorScheme(.dark)
        .tint(Night.head)
        .ignoresSafeArea()
        .onAppear {
            Dock.apply(windowOpen: true)
            m.refreshAll()
        }
        .onDisappear { Dock.apply(windowOpen: false) }
        .onReceive(NotificationCenter.default.publisher(for: NSWindow.didBecomeKeyNotification)) { _ in
            m.refreshStats(); m.refreshMeetings(); m.refreshTasks(); m.refreshPermissions()
        }
    }

    private var titlebar: some View {
        ZStack {
            Text(m.showSetup ? "Welcome" : m.screen.rawValue).font(Night.font(11)).foregroundStyle(Night.innerMeta)
            HStack(spacing: 8) {
                Spacer()
                if m.needsRestart {
                    Button("Restart engine to apply") { m.restartEngine() }.buttonStyle(GhostButton())
                }
                Button { m.dictate() } label: {
                    Image(systemName: "mic").font(.system(size: 11)).frame(width: 22, height: 22)
                        .foregroundStyle(Night.btnInk).background(RoundedRectangle(cornerRadius: 6).fill(Night.btnLight))
                }.buttonStyle(.plain).help("Dictate")
                Button { m.screen = .meetings } label: {
                    Image(systemName: "text.alignleft").font(.system(size: 11)).frame(width: 22, height: 22)
                        .foregroundStyle(Night.innerTitle).background(RoundedRectangle(cornerRadius: 6).fill(Night.toggleDark))
                }.buttonStyle(.plain).help("Meetings")
            }
            .padding(.horizontal, 14)
        }
        .frame(height: 35)
        .background(Night.titlebar)
        .overlay(alignment: .bottom) { Rectangle().fill(Color.white.opacity(0.03)).frame(height: 1) }
    }

    @ViewBuilder private var screen: some View {
        switch m.screen {
        case .home: HomeView()
        case .meetings: MeetingsView()
        case .tasks: TasksView()
        case .dictation: DictationView()
        case .agent: AgentView()
        case .dictionary: DictionaryView()
        case .settings: SettingsView()
        }
    }
}

struct Sidebar: View {
    @EnvironmentObject var m: AppModel
    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 8) {
                Mark(size: 15)
                Text("whisp").font(Night.font(18, .medium)).tracking(-0.6).foregroundStyle(Night.head)
            }
            .padding(.horizontal, 10).padding(.top, 2).padding(.bottom, 22)
            VStack(spacing: 4) {
                ForEach(Screen.allCases) { s in
                    NavItem(screen: s, active: m.screen == s) { m.screen = s }
                }
            }
            Spacer()
            Rectangle().fill(Night.rule).frame(height: 1).padding(.bottom, 16)
            HStack {
                Text(name).font(Night.font(12)).foregroundStyle(Night.innerTitle).lineLimit(1)
                Spacer()
                HStack(spacing: 5) {
                    Circle().fill(m.connected && m.ready ? Night.ready : Night.pillIdle).frame(width: 5, height: 5)
                    Text(m.connected ? "Local" : "Starting").font(Night.font(10)).foregroundStyle(Night.innerMeta)
                }
            }
            .padding(.horizontal, 6)
        }
        .padding(.horizontal, 14).padding(.top, 20).padding(.bottom, 18)
        .frame(width: 196)
        .background(Color(hex: 0x1b171c, alpha: 0.35))
    }

    private var name: String {
        let n = (m.setting("meeting", "my_name") as? String) ?? ""
        return n.isEmpty || n == "Me" ? NSFullUserName() : n
    }
}

struct NavItem: View {
    var screen: Screen
    var active: Bool
    var action: () -> Void
    @EnvironmentObject var m: AppModel
    @State private var hover = false
    private var pressing: Int { m.tasks.filter { $0.mine && !$0.done && !$0.old && ($0.daysLeft ?? 1) <= 0 }.count }
    var body: some View {
        Button(action: action) {
            HStack(spacing: 10) {
                Image(systemName: screen.icon).font(.system(size: 12)).frame(width: 15)
                    .foregroundStyle(active ? Night.head : Night.sideIcon)
                Text(screen.rawValue).font(Night.font(12))
                    .foregroundStyle(active || hover ? Night.activeTab : Night.winText)
                Spacer()
                if screen == .tasks, pressing > 0 {
                    Text("\(pressing)").font(Night.font(10)).foregroundStyle(Night.innerTitle)
                        .help("Yours, due today or overdue")
                }
            }
            .padding(.horizontal, 10).padding(.vertical, 8)
            .background(RoundedRectangle(cornerRadius: 8).fill(active ? Night.innerCard : .clear))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { hover = $0 }
    }
}

/// Section heading with an optional link on the right.
struct SectionHead: View {
    var title: String
    var link: String?
    var action: (() -> Void)?
    var body: some View {
        HStack {
            Text(title).font(Night.font(13)).foregroundStyle(Night.winText)
            Spacer()
            if let link, let action {
                Button(link, action: action).buttonStyle(.plain).font(Night.font(11)).foregroundStyle(Night.innerMeta)
            }
        }
        .padding(.bottom, 12)
    }
}

struct PageTitle: View {
    var title: String
    var subtitle: String?
    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(title).font(Night.font(22)).tracking(-0.5).foregroundStyle(Night.head)
            if let subtitle { Text(subtitle).font(Night.font(12)).foregroundStyle(Night.innerMeta) }
        }
    }
}

// MARK: Home

struct HomeView: View {
    @EnvironmentObject var m: AppModel

    var body: some View {
        VStack(alignment: .leading, spacing: 24) {
            // The numbers move under the greeting when the window is too narrow for one row.
            ViewThatFits(in: .horizontal) {
                HStack(alignment: .bottom, spacing: 16) {
                    greetingText
                    Spacer(minLength: 0)
                    numbers
                    meetingButtons
                }
                VStack(alignment: .leading, spacing: 14) {
                    HStack(alignment: .bottom, spacing: 16) {
                        greetingText
                        Spacer(minLength: 0)
                        meetingButtons
                    }
                    numbers
                }
            }

            if m.canShare && m.sharing.isEmpty { ShareQuestion() }

            VStack(alignment: .leading, spacing: 0) {
                SectionHead(title: "Meetings", link: "See all") { m.screen = .meetings }
                HStack(alignment: .top, spacing: 20) {
                    if let live = m.meeting { liveCard(live.title, live.seconds) }
                    ForEach(m.meetings.filter { !$0.live }.prefix(m.meeting == nil ? 2 : 1)) { meet in
                        meetingCard(meet)
                    }
                    if m.meeting == nil && m.meetings.isEmpty {
                        CardBox {
                            VStack(alignment: .leading, spacing: 6) {
                                Text("No meetings yet").font(Night.font(12)).foregroundStyle(Night.innerTitle)
                                Text("Calls are recorded on their own. Notes land here when the call ends.")
                                    .font(Night.font(11)).foregroundStyle(Night.innerMeta)
                            }
                        }
                    }
                }
            }

            if !dueSoon.isEmpty {
                VStack(alignment: .leading, spacing: 0) {
                    SectionHead(title: "Due soon", link: "See all") { m.screen = .tasks }
                    TaskList(tasks: dueSoon)
                }
            }

            VStack(alignment: .leading, spacing: 0) {
                SectionHead(title: "Recent dictations", link: m.history.isEmpty ? nil : "See all") { m.screen = .dictation }
                VStack(spacing: 4) {
                    if m.history.isEmpty {
                        Text("Hold \(describe(m.setting("dictation", "hotkey"))) anywhere, speak, and let go. What you say lands where your cursor is.")
                            .font(Night.font(12)).foregroundStyle(Night.innerMeta).padding(14)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                    ForEach(Array(m.history.prefix(5).enumerated()), id: \.offset) { _, d in
                        DictationRow(d: d)
                    }
                }
                .padding(6)
                .background(RoundedRectangle(cornerRadius: 14).fill(Night.innerCard))
            }

            HStack(spacing: 18) {
                shortcut("Dictate", "hold", m.setting("dictation", "hotkey"))
                shortcut("Meeting notes", "", m.setting("meeting", "hotkey"))
                if m.agentOn { shortcut("Ask whisp", "hold", m.setting("agent", "hotkey")) }
                Spacer()
                if let e = m.lastError {
                    Text(e).font(Night.font(10)).foregroundStyle(Night.live).lineLimit(1)
                        .onTapGesture { m.lastError = nil }
                }
            }
        }
    }

    /// The three nearest deadlines, overdue ones first.
    private var dueSoon: [MeetingTask] {
        Array(m.tasks.filter { !$0.done && !$0.old && ($0.daysLeft ?? 99) < 7 }
            .sorted { ($0.due ?? "", $0.mine ? 0 : 1) < ($1.due ?? "", $1.mine ? 0 : 1) }.prefix(3))
    }

    private var greeting: String {
        let h = Calendar.current.component(.hour, from: Date())
        let first = ((m.setting("meeting", "my_name") as? String).flatMap { $0 == "Me" ? nil : $0 } ?? NSFullUserName()).split(separator: " ").first.map(String.init) ?? ""
        let part = h < 12 ? "Good morning" : h < 17 ? "Good afternoon" : "Good evening"
        return first.isEmpty ? part : "\(part), \(first)"
    }

    private func stat(_ value: String, _ label: String) -> some View {
        VStack(alignment: .leading, spacing: 1) {
            Text(value).font(Night.font(13)).foregroundStyle(Night.head)
            Text(label).font(Night.font(10)).foregroundStyle(Night.innerMeta)
        }
    }

    private func shortcut(_ label: String, _ how: String, _ key: Any?) -> some View {
        HStack(spacing: 6) {
            Text(label).font(Night.font(11)).foregroundStyle(Night.innerMeta)
            if !how.isEmpty { Text(how).font(Night.font(10)).foregroundStyle(Night.innerMeta) }
            Keycap(text: describe(key))
        }
    }

    private var greetingText: some View {
        Text(greeting).font(Night.font(22)).tracking(-0.5).foregroundStyle(Night.head).lineLimit(1)
    }

    @ViewBuilder private var numbers: some View {
        if let s = m.stats {
            HStack(spacing: 16) {
                stat("\(s.week.words.formatted())", "words this week")
                Rectangle().fill(Night.rule).frame(width: 1, height: 22)
                stat("\(s.week.minutesSaved) min", "saved typing")
                Rectangle().fill(Night.rule).frame(width: 1, height: 22)
                stat("\(s.week.meetings)", "meetings")
            }
            .fixedSize()
            .padding(.horizontal, 14).padding(.vertical, 8)
            .background(RoundedRectangle(cornerRadius: 10).fill(Night.innerCard))
        }
    }

    private var meetingButtons: some View {
        HStack(spacing: 16) {
            if m.meeting == nil { RoomButton() }
            Button { m.toggleMeeting() } label: {
                Label(m.meeting == nil ? "Start meeting notes" : "Stop meeting notes", systemImage: m.meeting == nil ? "record.circle" : "stop.circle")
            }.buttonStyle(PrimaryButton())
        }
        .fixedSize()
    }

    private func soFar(_ seconds: Int) -> some View {
        Text("\(seconds / 60) min so far").font(Night.font(10)).foregroundStyle(Night.innerMeta).lineLimit(1)
    }

    private var liveButtons: some View {
        HStack {
            if m.meeting?.room == true {
                Label("Room", systemImage: "person.3.fill").font(Night.font(10)).foregroundStyle(Night.innerMeta)
            } else {
                Button("Add the room") { m.recordRoom() }.buttonStyle(GhostButton())
                    .overlay(RoundedRectangle(cornerRadius: 8).stroke(Night.innerMeta.opacity(0.5), lineWidth: 1))
                    .help("People are sitting around this Mac: record them too")
            }
            Button("End and write notes") { m.toggleMeeting() }.buttonStyle(DangerButton())
        }
        .fixedSize()
    }

    private func liveCard(_ title: String, _ seconds: Int) -> some View {
        CardBox {
            VStack(alignment: .leading, spacing: 12) {
                HStack {
                    NameChip(name: title)
                    Text(title).font(Night.font(12)).foregroundStyle(Night.innerTitle).lineLimit(1)
                    Spacer()
                    Badge(text: "Live", kind: .live)
                }
                VStack(alignment: .leading, spacing: 6) {
                    if m.captionLines.isEmpty {
                        Text(m.meeting?.room == true ? "Listening to the room…" : "Listening to the call…").font(Night.font(11)).foregroundStyle(Night.bubbleText)
                    }
                    ForEach(Array(m.captionLines.suffix(2).enumerated()), id: \.offset) { _, l in CaptionLine(line: l) }
                }
                .padding(.horizontal, 12).padding(.vertical, 10)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(RoundedRectangle(cornerRadius: 8).fill(Night.bubble))
                ViewThatFits(in: .horizontal) {
                    HStack { soFar(seconds); Spacer(minLength: 0); liveButtons }
                    VStack(alignment: .leading, spacing: 8) { soFar(seconds); liveButtons }
                }
            }
        }
    }

    private func meetingCard(_ meet: MeetingInfo) -> some View {
        CardBox {
            VStack(alignment: .leading, spacing: 12) {
                HStack {
                    NameChip(name: meet.title)
                    Text(meet.title).font(Night.font(12)).foregroundStyle(Night.innerTitle).lineLimit(1)
                    Text(shortDate(meet.date)).font(Night.font(11)).foregroundStyle(Night.innerMeta)
                    Spacer()
                    Badge(text: meet.hasNotes ? "Notes ready" : "Transcript", kind: meet.hasNotes ? .ready : .plain)
                }
                VStack(alignment: .leading, spacing: 6) {
                    HStack {
                        Text(meet.speakers.prefix(3).joined(separator: ", ") + (meet.speakers.count > 3 ? " +\(meet.speakers.count - 3)" : ""))
                            .font(Night.font(12)).foregroundStyle(Night.innerTitle).lineLimit(1)
                        Spacer()
                        Button("Open") { m.selectedMeeting = meet.id; m.screen = .meetings }.buttonStyle(.plain)
                            .font(Night.font(11)).foregroundStyle(Night.winText)
                    }
                    Text(meet.minutes.map { "\($0) min" } ?? "").font(Night.font(10)).foregroundStyle(Night.innerMeta)
                }
                .padding(.horizontal, 12).padding(.vertical, 10)
                .background(RoundedRectangle(cornerRadius: 8).fill(Night.bubble))
            }
        }
    }
}

struct DictationRow: View {
    var d: Dictation
    @State private var hover = false
    @State private var copied = false
    var body: some View {
        HStack(spacing: 12) {
            Text(d.text).font(Night.font(12)).foregroundStyle(Night.innerTitle).lineLimit(1)
            Spacer(minLength: 16)
            if hover {
                Button(copied ? "Copied" : "Copy") {
                    NSPasteboard.general.clearContents()
                    NSPasteboard.general.setString(d.text, forType: .string)
                    copied = true
                }.buttonStyle(.plain).font(Night.font(10)).foregroundStyle(Night.winText)
            }
            Text(String(d.at.prefix(5))).font(Night.font(10)).foregroundStyle(Night.innerMeta)
        }
        .padding(.horizontal, 14).padding(.vertical, 10)
        .background(RoundedRectangle(cornerRadius: 8).fill(hover ? Night.bubble : .clear))
        .onHover { hover = $0; if !$0 { copied = false } }
    }
}

/// "2026-12-17 10:30" → "10:30" today, "Tue 10:30" this week, else "12 Dec".
func shortDate(_ s: String) -> String {
    let f = DateFormatter()
    f.dateFormat = "yyyy-MM-dd HH:mm"
    guard let d = f.date(from: s) else { return s }
    let cal = Calendar.current
    let out = DateFormatter()
    if cal.isDateInToday(d) { out.dateFormat = "HH:mm" }
    else if cal.isDateInYesterday(d) { return "Yesterday" }
    else if abs(d.timeIntervalSinceNow) < 6 * 86400 { out.dateFormat = "EEE HH:mm" }
    else { out.dateFormat = "d MMM" }
    return out.string(from: d)
}

// MARK: Dictation (this session's dictations)

struct DictationView: View {
    @EnvironmentObject var m: AppModel
    var body: some View {
        VStack(alignment: .leading, spacing: 20) {
            PageTitle(title: "Dictation", subtitle: "This session's dictations. They're kept in memory only and never written to disk.")
            if let s = m.stats {
                HStack(spacing: 20) {
                    CardBox { stat("\(s.today.words)", "words today") }
                    CardBox { stat("\(s.week.dictations)", "dictations this week") }
                    CardBox { stat("\(s.week.minutesSaved) min", "saved typing this week") }
                }
            }
            VStack(spacing: 4) {
                if m.history.isEmpty {
                    Text("Nothing yet this session.").font(Night.font(12)).foregroundStyle(Night.innerMeta).padding(14)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
                ForEach(Array(m.history.enumerated()), id: \.offset) { _, d in DictationRow(d: d) }
            }
            .padding(6)
            .background(RoundedRectangle(cornerRadius: 14).fill(Night.innerCard))
        }
    }

    private func stat(_ v: String, _ l: String) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(v).font(Night.font(18)).foregroundStyle(Night.head)
            Text(l).font(Night.font(10)).foregroundStyle(Night.innerMeta)
        }
    }
}
