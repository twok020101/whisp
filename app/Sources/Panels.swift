import AppKit
import SwiftUI

/// A borderless panel that floats over every app without taking focus, and stays out of
/// screenshots and screen shares.
final class FloatingPanel: NSPanel {
    init<V: View>(_ view: V, movable: Bool) {
        super.init(contentRect: NSRect(x: 0, y: 0, width: 400, height: 60),
                   styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: true)
        isFloatingPanel = true
        level = .statusBar
        collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .stationary, .ignoresCycle]
        backgroundColor = .clear
        isOpaque = false
        hasShadow = false
        sharingType = .none
        hidesOnDeactivate = false
        isMovableByWindowBackground = movable
        let host = NSHostingView(rootView: view)
        host.sizingOptions = [.intrinsicContentSize]
        contentView = host
    }
    override var canBecomeKey: Bool { false }
    override var canBecomeMain: Bool { false }
}

/// The pill (dictation and agent) and the captions widget.
final class Panels {
    static let shared = Panels()
    private var pill: FloatingPanel?
    private var captions: FloatingPanel?
    private var captionsMoved = false
    private var captionsHidden = false
    private var placing = false

    func update(_ m: AppModel) {
        let showPill = m.overlay.phase != "hidden" && m.overlay.phase != "meeting"
        if showPill {
            if pill == nil { pill = FloatingPanel(PillView().environmentObject(m), movable: false) }
            place(pill!, bottom: 64)
            pill!.orderFrontRegardless()
        } else {
            pill?.orderOut(nil)
        }
        if m.captions != nil && !captionsHidden {
            if captions == nil {
                captions = FloatingPanel(CaptionsView(onHide: { [weak self] in self?.hideCaptions() }).environmentObject(m), movable: true)
                NotificationCenter.default.addObserver(forName: NSWindow.didMoveNotification, object: captions, queue: .main) { [weak self] _ in
                    if self?.placing == false { self?.captionsMoved = true }
                }
            }
            if !captionsMoved, let screen = NSScreen.main {
                let f = captions!.frame
                placing = true
                captions!.setFrameOrigin(NSPoint(x: screen.visibleFrame.maxX - f.width - 24, y: screen.visibleFrame.minY + 24))
                placing = false
            }
            captions!.orderFrontRegardless()
        } else {
            captions?.orderOut(nil)
            if m.captions == nil { captionsHidden = false }
        }
    }

    /// The captions stay off until the next call.
    func hideCaptions() {
        captionsHidden = true
        captions?.orderOut(nil)
    }

    private func place(_ p: NSPanel, bottom: CGFloat) {
        guard let screen = NSScreen.main else { return }
        p.layoutIfNeeded()
        let size = p.contentView?.fittingSize ?? p.frame.size
        let x = screen.visibleFrame.midX - size.width / 2
        p.setFrame(NSRect(x: x, y: screen.visibleFrame.minY + bottom, width: size.width, height: size.height), display: true)
    }
}

/// The dictation pill, and the agent's card while it works or answers.
struct PillView: View {
    @EnvironmentObject var m: AppModel

    var body: some View {
        Group {
            if m.overlay.isAgent { agentCard } else { pill }
        }
        .padding(8) // room for the shadow
        .fixedSize()
    }

    private var pill: some View {
        HStack(spacing: 12) {
            Button { m.overlay.fromAgent ? m.agentStop() : m.dictate() } label: {
                Mark(size: 13)
                    .frame(width: 32, height: 32)
                    .background(RoundedRectangle(cornerRadius: 10).fill(Night.page))
            }.buttonStyle(.plain)
            content
        }
        .padding(.leading, 9).padding(.trailing, 14).padding(.vertical, 9)
        .background(RoundedRectangle(cornerRadius: 18).fill(Night.pillBg))
        .overlay(RoundedRectangle(cornerRadius: 18).stroke(Night.pillRim, lineWidth: 3))
        .shadow(color: .black.opacity(0.45), radius: 10, y: 6)
        .animation(.easeOut(duration: 0.15), value: m.overlay.phase)
    }

    @ViewBuilder private var content: some View {
        let o = m.overlay
        switch o.phase {
        case "listening":
            if o.text.isEmpty {
                Text(o.handsFree && !o.fromAgent ? "Listening… tap to finish" : "Listening…").font(Night.font(13)).foregroundStyle(Night.pillIdle)
            } else {
                Text(tail(o.text)).font(Night.font(13)).foregroundStyle(Night.pillActive).lineLimit(1)
            }
            Bars(levels: o.levels, count: 5, color: Night.wave)
            if let left = o.autoStopIn {
                Text("\(Int(left.rounded(.up)))").font(Night.font(11).monospacedDigit()).foregroundStyle(Night.innerMeta)
            }
            if o.fromAgent {
                stopAgent
            } else if o.handsFree {
                Button("Done") { m.dictate() }.buttonStyle(PrimaryButton())
            }
        case "transcribing", "cleaning":
            ProgressView().controlSize(.small).tint(Night.pillIdle)
            Text(o.text.isEmpty ? (o.phase == "cleaning" ? "Tidying…" : "Writing…") : tail(o.text))
                .font(Night.font(13)).foregroundStyle(Night.pillActive).lineLimit(1)
            if o.fromAgent { stopAgent }
        case "done":
            Image(systemName: "checkmark").font(.system(size: 9, weight: .bold)).foregroundStyle(Night.ready)
                .frame(width: 16, height: 16).background(Circle().fill(Night.ready.opacity(0.15)))
            Text(o.text.isEmpty ? "Pasted" : tail(o.text, 48)).font(Night.font(13)).foregroundStyle(Night.pillActive).lineLimit(1)
        case "copied":
            Image(systemName: "doc.on.clipboard").font(.system(size: 11)).foregroundStyle(Night.pillActive)
            Text("Copied: press ⌘V to paste").font(Night.font(13)).foregroundStyle(Night.pillActive)
        case "failed":
            Circle().fill(Night.live).frame(width: 6, height: 6)
            Text(o.text.isEmpty ? "Something went wrong" : o.text).font(Night.font(13)).foregroundStyle(Night.pillActive).lineLimit(1)
        default:
            Text(o.text).font(Night.font(13)).foregroundStyle(Night.pillActive).lineLimit(1)
        }
    }

    private var stopAgent: some View {
        Button("Stop") { m.agentStop() }.buttonStyle(PrimaryButton())
    }

    private var agentCard: some View {
        let o = m.overlay
        return VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 10) {
                Mark(size: 13).frame(width: 32, height: 32).background(RoundedRectangle(cornerRadius: 10).fill(Night.page))
                Text(heading(o)).font(Night.font(13)).foregroundStyle(Night.head)
                Spacer(minLength: 8)
                if o.phase == "asking" || o.phase == "thinking" {
                    Bars(levels: o.levels.isEmpty ? [0.2, 0.5, 0.3, 0.6, 0.25] : o.levels, count: 5, color: Night.listenBars)
                }
            }
            if !o.text.isEmpty {
                Text(o.text).font(Night.font(12)).foregroundStyle(Night.agentReply)
                    .lineLimit(6).fixedSize(horizontal: false, vertical: true)
            }
            HStack {
                Text(o.phase == "asking" ? "Say yes or no" : "Say “stop” or press Esc").font(Night.font(10)).foregroundStyle(Night.innerMeta)
                Spacer()
                stopAgent
            }
        }
        .padding(16)
        .frame(width: 400, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: 18).fill(Night.pillBg))
        .overlay(RoundedRectangle(cornerRadius: 18).stroke(Night.pillRim, lineWidth: 3))
        .shadow(color: .black.opacity(0.45), radius: 10, y: 6)
    }

    private func heading(_ o: OverlayState) -> String {
        switch o.phase {
        case "thinking": return "Thinking…"
        case "acting": return "Working on it"
        case "asking": return "Waiting for your answer"
        default: return "whisp"
        }
    }

    private func tail(_ s: String, _ max: Int = 56) -> String {
        s.count <= max ? s : "…" + s.suffix(max - 1)
    }
}

extension Night {
    static let agentReply = Color(hex: 0x969299)
}

/// Live captions of a call being recorded: drag it anywhere, "–" shrinks it, "×" hides it until
/// the next call.
struct CaptionsView: View {
    @EnvironmentObject var m: AppModel
    var onHide: () -> Void
    @State private var small = false

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 8) {
                Badge(text: "Live", kind: .live)
                Text(m.captions?.title.isEmpty == false ? m.captions!.title : "Recording")
                    .font(Night.font(12)).foregroundStyle(Night.head).lineLimit(1)
                Spacer()
                Text(clock(m.captions?.seconds ?? 0)).font(Night.font(10).monospacedDigit()).foregroundStyle(Night.innerMeta)
                Button { small.toggle() } label: { Image(systemName: "minus").font(.system(size: 9)) }
                    .buttonStyle(.plain).foregroundStyle(Night.innerMeta)
                Button(action: onHide) { Image(systemName: "xmark").font(.system(size: 9)) }
                    .buttonStyle(.plain).foregroundStyle(Night.innerMeta)
            }
            if !small {
                ForEach(Array(m.captionLines.enumerated()), id: \.offset) { _, line in
                    CaptionLine(line: line)
                }
                if m.captionLines.isEmpty {
                    Text(m.meeting?.room == true ? "Listening to the room…" : "Listening to the call…").font(Night.font(11)).foregroundStyle(Night.bubbleText)
                }
                Text("Hidden while you share your screen").font(Night.font(10)).foregroundStyle(Night.innerMeta)
            }
        }
        .padding(16)
        .frame(width: 380, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: 18).fill(Night.pillBg))
        .overlay(RoundedRectangle(cornerRadius: 18).stroke(Night.pillRim, lineWidth: 3))
        .shadow(color: .black.opacity(0.45), radius: 10, y: 6)
        .padding(8)
        .fixedSize()
    }

    private func clock(_ s: Double) -> String {
        let t = Int(s)
        return t >= 3600 ? String(format: "%d:%02d:%02d", t / 3600, t / 60 % 60, t % 60) : String(format: "%d:%02d", t / 60, t % 60)
    }
}

/// "Name: words" with the name's chip.
struct CaptionLine: View {
    var line: String
    var body: some View {
        let parts = line.split(separator: ":", maxSplits: 1).map(String.init)
        let (who, words) = parts.count == 2 && parts[0].count <= 40 ? (parts[0], parts[1].trimmingCharacters(in: .whitespaces)) : ("", line)
        HStack(alignment: .top, spacing: 8) {
            NameChip(name: who.isEmpty ? "·" : who)
            (Text(who.isEmpty ? "" : who + ": ").foregroundStyle(Night.innerTitle) + Text(words).foregroundStyle(Night.bubbleText))
                .font(Night.font(11)).lineSpacing(3)
                .fixedSize(horizontal: false, vertical: true)
        }
    }
}
