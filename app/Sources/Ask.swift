import SwiftUI

/// A line an answer rests on, as the engine gives it.
struct AnswerSource: Codable, Identifiable, Hashable {
    var n: Int
    var meeting: String
    var title: String
    var date: String
    /// The notes' heading; none for the transcript.
    var section: String?
    var at: String?
    /// The whole line as it is in the file.
    var line: String
    var quote: String
    var who: String?
    /// "named", "guessed" or "unnamed".
    var sure: String?
    var id: Int { n }
}

struct MeetingAnswer: Codable, Hashable {
    var text: String
    var sources: [AnswerSource]
    var lookedAt: Int
    var cautions: [String]
}

/// A question about the meetings and what came of it.
struct MeetingQuestion: Identifiable {
    let id = UUID()
    var question: String
    var answer: MeetingAnswer?
    var problem: String?
    var waiting: Bool { answer == nil && problem == nil }
}

extension AppModel {
    /// Asks about the saved meetings. The questions before it go along, so "and after that?" works.
    func askMeetings(_ text: String) {
        let q = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !q.isEmpty, !(questions.first?.waiting ?? false) else { return }
        let earlier = questions.prefix(3).reversed().compactMap { a in a.answer.map { ["question": a.question, "answer": $0.text] } }
        let asked = MeetingQuestion(question: q)
        questions.insert(asked, at: 0)
        engine.call("ask_meetings", ["question": q, "earlier": Array(earlier)], as: MeetingAnswer.self) { r in
            // Cleared meanwhile: nobody waits for it.
            guard let i = self.questions.firstIndex(where: { $0.id == asked.id }) else { return }
            switch r {
            case .success(let a): self.questions[i].answer = a
            case .failure(let e): self.questions[i].problem = e.localizedDescription
            }
        }
    }

    /// A meeting's file goes by its title: answers given before still open it.
    func meetingRenamed(_ old: String, to new: String, title: String) {
        for q in questions.indices {
            guard var a = questions[q].answer else { continue }
            for i in a.sources.indices where a.sources[i].meeting == old {
                a.sources[i].meeting = new
                a.sources[i].title = title
            }
            questions[q].answer = a
        }
    }
}

/// The question field of the Meetings page, with the answers under it, newest first.
struct AskMeetings: View {
    @EnvironmentObject var m: AppModel
    @State private var text = ""
    @State private var opened: UUID?
    var open: (AnswerSource) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 10) {
                Image(systemName: "text.magnifyingglass").font(.system(size: 13)).foregroundStyle(Night.innerMeta)
                TextField("Ask about your meetings", text: $text,
                          prompt: Text(m.questions.isEmpty ? "Ask about your meetings" : "Ask a follow-up, or something else").foregroundStyle(Night.innerMeta))
                    .textFieldStyle(.plain).font(Night.font(13)).foregroundStyle(Night.innerTitle)
                    .onSubmit(send)
                if !m.questions.isEmpty {
                    Button("Clear") { m.questions = []; opened = nil }.buttonStyle(GhostButton())
                }
                Button("Ask", action: send).buttonStyle(PrimaryButton())
                    .disabled(waiting || text.trimmingCharacters(in: .whitespaces).isEmpty)
            }
            if m.questions.isEmpty {
                Flow(spacing: 6) {
                    ForEach(examples, id: \.self) { e in
                        Button(e) { text = e; send() }.buttonStyle(GhostButton())
                    }
                }
            }
            ForEach(m.questions) { q in
                Rectangle().fill(Night.rule).frame(height: 1)
                if q.id == m.questions.first?.id || q.id == opened {
                    full(q)
                } else {
                    Button { opened = q.id } label: {
                        HStack(spacing: 8) {
                            Image(systemName: "chevron.right").font(.system(size: 9)).foregroundStyle(Night.innerMeta)
                            Text(q.question).font(Night.font(12)).foregroundStyle(Night.bubbleText).lineLimit(1)
                            Spacer()
                        }.contentShape(Rectangle())
                    }.buttonStyle(.plain)
                }
            }
        }
        .padding(16)
        .background(RoundedRectangle(cornerRadius: 14).fill(Night.innerCard))
    }

    private var waiting: Bool { m.questions.first?.waiting ?? false }

    private func send() {
        guard !waiting else { return }
        opened = nil
        m.askMeetings(text)
        text = ""
    }

    /// Questions these meetings can answer: about somebody heard lately, and the last one with a name.
    private var examples: [String] {
        let me = (m.setting("meeting", "my_name") as? String) ?? "Me"
        var out: [String] = []
        let named = m.meetings.lazy.flatMap(\.speakers).first { s in
            s != me && s != "Others" && s != "Room" && !s.hasPrefix("Speaker ") && !s.hasSuffix("?")
        }
        if let first = named?.split(separator: " ").first { out.append("What did \(first) tell me recently?") }
        if let meet = m.meetings.first(where: { !$0.live && $0.title.rangeOfCharacter(from: .decimalDigits) == nil }) {
            out.append("What happened in \(meet.title)?")
        }
        if !m.meetings.isEmpty { out.append("What did I promise this week?") }
        return out
    }

    @ViewBuilder private func full(_ q: MeetingQuestion) -> some View {
        VStack(alignment: .leading, spacing: 12) {
            Text(q.question).font(Night.font(13, .medium)).foregroundStyle(Night.head).fixedSize(horizontal: false, vertical: true)
            if q.waiting {
                HStack(spacing: 8) {
                    ProgressView().controlSize(.small)
                    Text("Reading your meetings…").font(Night.font(12)).foregroundStyle(Night.innerMeta)
                }
            }
            if let p = q.problem {
                Text("This could not be answered: \(p)").font(Night.font(12)).foregroundStyle(Night.live).fixedSize(horizontal: false, vertical: true)
            }
            if let a = q.answer {
                if !a.text.isEmpty {
                    Markdown(text: a.text, source: { n in a.sources.first { $0.n == n }.map(open) })
                }
                ForEach(a.cautions, id: \.self) { c in
                    HStack(alignment: .top, spacing: 7) {
                        Image(systemName: "exclamationmark.circle").font(.system(size: 11)).foregroundStyle(Night.innerMeta).padding(.top, 1)
                        Text(c).font(Night.font(11)).foregroundStyle(Night.bubbleText).fixedSize(horizontal: false, vertical: true)
                    }
                }
                if !a.sources.isEmpty {
                    VStack(alignment: .leading, spacing: 2) {
                        ForEach(a.sources) { s in
                            Button { open(s) } label: { SourceRow(source: s) }.buttonStyle(.plain).help("Open this line in the meeting")
                        }
                    }
                    Text("From \(a.lookedAt) \(a.lookedAt == 1 ? "meeting" : "meetings") on this Mac.").font(Night.font(10)).foregroundStyle(Night.innerMeta)
                }
            }
        }
    }
}

/// `[1] Standup · Tue 10:30 · 12:40   Asha: "the audit slips to Friday"`
struct SourceRow: View {
    var source: AnswerSource
    @State private var over = false
    var body: some View {
        HStack(alignment: .top, spacing: 10) {
            Text("\(source.n)").font(Night.font(10).monospacedDigit()).foregroundStyle(Night.head)
                .frame(minWidth: 18, minHeight: 18)
                .background(RoundedRectangle(cornerRadius: 5).fill(Night.nameChip))
            VStack(alignment: .leading, spacing: 3) {
                Text([source.title, shortDate(source.date), source.at.map { "at \($0)" } ?? source.section.map { $0.isEmpty ? "Notes" : $0 }].compactMap { $0 }.joined(separator: " · "))
                    .font(Night.font(10)).foregroundStyle(Night.innerMeta).lineLimit(1)
                (Text(who).foregroundStyle(Night.innerTitle) + Text(source.quote).foregroundStyle(Night.bubbleText))
                    .font(Night.font(11)).lineSpacing(2).lineLimit(2).multilineTextAlignment(.leading)
            }
            Spacer(minLength: 0)
            if source.sure == "guessed" { Badge(text: "Name guessed") }
            if source.sure == "unnamed" { Badge(text: "No name") }
        }
        .padding(.horizontal, 8).padding(.vertical, 7)
        .background(RoundedRectangle(cornerRadius: 8).fill(over ? Night.toggleDark : Night.bubble))
        .contentShape(Rectangle())
        .onHover { over = $0 }
    }
    private var who: String { source.who.map { $0 + (source.sure == "guessed" ? "?" : "") + ": " } ?? "" }
}
