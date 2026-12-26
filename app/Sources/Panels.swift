import AppKit
import SwiftUI

/// A borderless panel that floats over every app without taking focus, and stays out of
/// screenshots and screen shares.
final class FloatingPanel: NSPanel {
    /// Called when a drag ends.
    var onDragged: (() -> Void)?
    private let draggable: Bool
    /// Where the mouse and the panel were when the button went down, and whether it is a drag yet.
    private var drag: (mouse: NSPoint, origin: NSPoint, moved: Bool)?
    var dragging: Bool { drag?.moved == true }

    init<V: View>(_ view: V, draggable: Bool) {
        self.draggable = draggable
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
        allowsToolTipsWhenApplicationIsInactive = true // whisp is hardly ever the active app
        isMovable = false // moved in sendEvent
        setAccessibilityTitle("whisp") // it has no title bar to read it from
        let host = PanelHost(rootView: view)
        host.sizingOptions = [.intrinsicContentSize]
        contentView = host
    }
    override var canBecomeKey: Bool { false }
    override var canBecomeMain: Bool { false }

    /// Drags the panel from anywhere on it, buttons included. AppKit's dragging by the background
    /// counts SwiftUI's buttons as background, and says nothing until the drag is over, so an
    /// update in the middle of one would put the panel back.
    override func sendEvent(_ event: NSEvent) {
        guard draggable else { return super.sendEvent(event) }
        switch event.type {
        case .leftMouseDown:
            drag = (NSEvent.mouseLocation, frame.origin, false)
            super.sendEvent(event)
        case .leftMouseDragged:
            guard let d = drag else { return super.sendEvent(event) }
            let now = NSEvent.mouseLocation
            let (dx, dy) = (now.x - d.mouse.x, now.y - d.mouse.y)
            // Less than this is a click with an unsteady hand.
            guard d.moved || abs(dx) > 3 || abs(dy) > 3 else { return }
            drag?.moved = true
            setFrameOrigin(NSPoint(x: d.origin.x + dx, y: d.origin.y + dy))
        case .leftMouseUp:
            let moved = dragging
            drag = nil
            guard moved else { return super.sendEvent(event) }
            // A drag that began on a button must not press it: let go far outside.
            if let away = NSEvent.mouseEvent(with: .leftMouseUp, location: NSPoint(x: -10_000, y: -10_000), modifierFlags: event.modifierFlags,
                                             timestamp: event.timestamp, windowNumber: windowNumber, context: nil,
                                             eventNumber: event.eventNumber, clickCount: event.clickCount, pressure: 0) {
                super.sendEvent(away)
            }
            onDragged?()
        default:
            super.sendEvent(event)
        }
    }
}

/// The panels never become the key window, and AppKit may keep the first click on such a window
/// from its views unless they ask for it.
private final class PanelHost<V: View>: NSHostingView<V> {
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
}

/// The pill (dictation and agent) and the captions widget.
final class Panels {
    static let shared = Panels()
    private var pill: FloatingPanel?
    private var captions: FloatingPanel?
    /// The captions' top left corner once dragged, kept for the next calls.
    private var captionsSpot: NSPoint? = UserDefaults.standard.string(forKey: "captionsSpot").map(NSPointFromString)
    /// How far into the call the captions were closed; they stay closed for the rest of it.
    private var closedAt: Double?

    func update(_ m: AppModel) {
        let showPill = m.overlay.phase != "hidden" && m.overlay.phase != "meeting"
        if showPill {
            if pill == nil { pill = FloatingPanel(PillView().environmentObject(m), draggable: false) }
            place(pill!, bottom: 64)
            pill!.orderFrontRegardless()
        } else {
            pill?.orderOut(nil)
        }
        // A call that is less far along than the one they were closed in is another call.
        if let at = closedAt, let now = m.captions?.seconds, now < at { closedAt = nil }
        if m.captions != nil && closedAt == nil {
            if captions == nil {
                let p = FloatingPanel(CaptionsView(onResize: { [weak self] in self?.placeCaptions() },
                                                   onClose: { [weak self] in self?.closeCaptions(m) }).environmentObject(m), draggable: true)
                p.onDragged = { [weak self] in self?.captionsDragged() }
                captions = p
            }
            placeCaptions()
            captions!.orderFrontRegardless()
        } else {
            captions?.orderOut(nil)
        }
    }

    /// The captions stay off until the next call.
    private func closeCaptions(_ m: AppModel) {
        closedAt = m.captions?.seconds ?? 0
        captions?.orderOut(nil)
    }

    private func captionsDragged() {
        guard let f = captions?.frame else { return }
        captionsSpot = NSPoint(x: f.minX, y: f.maxY)
        UserDefaults.standard.set(NSStringFromPoint(captionsSpot!), forKey: "captionsSpot")
        placeCaptions()
    }

    /// Fits the captions to what they show: where they were dragged, else at the bottom right.
    private func placeCaptions() {
        guard let p = captions, !p.dragging else { return }
        p.layoutIfNeeded()
        let size = p.contentView?.fittingSize ?? p.frame.size
        // The dragged spot counts only while the screen it is on is connected.
        let spot = captionsSpot.flatMap { s in
            NSScreen.screens.first { $0.frame.contains(NSPoint(x: s.x + size.width / 2, y: s.y - 20)) }.map { (s, $0.visibleFrame) }
        }
        var origin: NSPoint
        if let (s, area) = spot {
            // Growing by a line near the bottom moves them up rather than off the screen.
            origin = NSPoint(x: s.x, y: max(s.y - size.height, area.minY))
        } else {
            guard let area = NSScreen.main?.visibleFrame else { return }
            origin = NSPoint(x: area.maxX - size.width - 24, y: area.minY + 24)
        }
        let frame = NSRect(origin: origin, size: size)
        if p.frame != frame { p.setFrame(frame, display: true) }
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
            if m.overlay.fromAgent {
                mark // the agent's pill has its buttons at the end
            } else {
                Button { m.dictate() } label: { mark }.buttonStyle(.plain)
                    .accessibilityLabel(m.dictating ? "Finish dictation" : "Dictate")
            }
            content
        }
        .padding(.leading, 9).padding(.trailing, 14).padding(.vertical, 9)
        .background(RoundedRectangle(cornerRadius: 18).fill(Night.pillBg))
        .overlay(RoundedRectangle(cornerRadius: 18).stroke(Night.pillRim, lineWidth: 3))
        .shadow(color: .black.opacity(0.45), radius: 10, y: 6)
        .animation(.easeOut(duration: 0.15), value: m.overlay.phase)
    }

    private var mark: some View {
        Mark(size: 13).frame(width: 32, height: 32).background(RoundedRectangle(cornerRadius: 10).fill(Night.page))
            .accessibilityHidden(true)
    }

    @ViewBuilder private var content: some View {
        let o = m.overlay
        switch o.phase {
        case "listening":
            VStack(alignment: .leading, spacing: 3) {
                if o.text.isEmpty {
                    Text(o.handsFree && !o.fromAgent ? "Listening… tap to finish" : "Listening…").font(Night.font(13)).foregroundStyle(Night.pillIdle)
                } else {
                    Text(tail(o.text)).font(Night.font(13)).foregroundStyle(Night.pillActive).lineLimit(1)
                }
                if !o.hint.isEmpty {
                    Text(o.hint).font(Night.font(11)).foregroundStyle(Night.innerTitle).lineLimit(1)
                }
            }
            Bars(levels: o.levels, count: 5, color: Night.wave).accessibilityHidden(true)
            if let left = o.autoStopIn {
                Text("\(Int(left.rounded(.up)))").font(Night.font(11).monospacedDigit()).foregroundStyle(Night.innerMeta)
                    .accessibilityLabel("Finishes in \(Int(left.rounded(.up))) seconds")
            }
            // While the key is held, letting go of it is what sends.
            if o.fromAgent && o.handsFree {
                Button("Send") { m.agentSend() }.buttonStyle(PrimaryButton()).help("Send what you said now")
                SignButton(sign: "xmark", help: "Don't send") { m.agentDiscard() }
            } else if o.handsFree {
                Button("Done") { m.dictate() }.buttonStyle(PrimaryButton())
            }
        case "transcribing", "cleaning":
            ProgressView().controlSize(.small).tint(Night.pillIdle).accessibilityHidden(true)
            Text(o.text.isEmpty ? finishing(o) : tail(o.text))
                .font(Night.font(13)).foregroundStyle(Night.pillActive).lineLimit(1)
            if o.fromAgent { SignButton(sign: "xmark", help: "Stop") { m.agentStop() } }
        case "done":
            Image(systemName: "checkmark").font(.system(size: 9, weight: .bold)).foregroundStyle(Night.ready)
                .frame(width: 16, height: 16).background(Circle().fill(Night.ready.opacity(0.15))).accessibilityHidden(true)
            Text(o.text.isEmpty ? "Pasted" : tail(o.text, 48)).font(Night.font(13)).foregroundStyle(Night.pillActive).lineLimit(1)
        case "copied":
            Image(systemName: "doc.on.clipboard").font(.system(size: 11)).foregroundStyle(Night.pillActive).accessibilityHidden(true)
            Text("Copied: press ⌘V to paste").font(Night.font(13)).foregroundStyle(Night.pillActive)
        case "failed":
            Circle().fill(Night.live).frame(width: 6, height: 6).accessibilityHidden(true)
            Text(o.text.isEmpty ? "Something went wrong" : o.text).font(Night.font(13)).foregroundStyle(Night.pillActive).lineLimit(1)
        default:
            Text(o.text).font(Night.font(13)).foregroundStyle(Night.pillActive).lineLimit(1)
        }
    }

    /// At the right end is always what does least, since the card changes under the mouse: a
    /// click meant for Stop must not say yes, nor start again what it stopped.
    @ViewBuilder private func cardButtons(_ o: OverlayState) -> some View {
        switch o.phase {
        case "asking":
            Button("Yes") { m.agentAnswer(true) }.buttonStyle(PrimaryButton()).accessibilityHint(o.text)
            Button("No") { m.agentAnswer(false) }.buttonStyle(QuietButton()).accessibilityHint(o.text)
        case "stopped":
            SignButton(sign: "xmark", help: "Leave it") { m.agentDiscard() }
        default:
            Button("Stop") { m.agentStop() }.buttonStyle(PrimaryButton())
        }
    }

    private var agentCard: some View {
        let o = m.overlay
        return VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 10) {
                mark
                Text(heading(o)).font(Night.font(13)).foregroundStyle(Night.head)
                Spacer(minLength: 8)
                if o.phase == "thinking" || (o.phase == "asking" && o.handsFree) { // listening for the answer
                    Bars(levels: o.levels.isEmpty ? [0.2, 0.5, 0.3, 0.6, 0.25] : o.levels, count: 5, color: Night.listenBars).accessibilityHidden(true)
                }
            }
            if !o.text.isEmpty {
                Text(o.text).font(Night.font(12)).foregroundStyle(Night.agentReply)
                    .lineLimit(6).fixedSize(horizontal: false, vertical: true)
            }
            if !o.next.isEmpty {
                Text(o.next).font(Night.font(11)).foregroundStyle(Night.winText).lineLimit(1)
            }
            HStack(spacing: 8) {
                if o.phase == "stopped" {
                    Button("Carry on") { m.agentCarryOn() }.buttonStyle(PrimaryButton()).accessibilityHint(o.text)
                }
                Text(o.hint).font(Night.font(10)).foregroundStyle(Night.winText).lineLimit(2)
                Spacer(minLength: 8)
                cardButtons(o)
            }
        }
        .padding(16)
        .frame(width: 400, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: 18).fill(Night.pillBg))
        .overlay(RoundedRectangle(cornerRadius: 18).stroke(Night.pillRim, lineWidth: 3))
        .shadow(color: .black.opacity(0.45), radius: 10, y: 6)
    }

    /// Between the end of what was said and what comes of it.
    private func finishing(_ o: OverlayState) -> String {
        if o.fromAgent { return "Thinking…" }
        return o.phase == "cleaning" ? "Tidying…" : "Writing…"
    }

    private func heading(_ o: OverlayState) -> String {
        switch o.phase {
        case "thinking": return "Thinking…"
        case "acting": return "Working on it"
        case "asking": return "Waiting for your answer"
        case "stopped": return "Stopped"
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

/// As easy to hit as the bright button beside it, without asking to be.
private struct QuietButton: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(Night.font(12))
            .foregroundStyle(Night.head)
            .padding(.horizontal, 13).padding(.vertical, 7)
            .background(RoundedRectangle(cornerRadius: 8).fill(configuration.isPressed ? Night.nameChip : Night.keycapBg))
            .overlay(RoundedRectangle(cornerRadius: 8).stroke(Night.keycapBorder, lineWidth: 1))
    }
}

/// A small sign to press on a panel. Its name shows under the mouse, and VoiceOver reads it.
private struct SignButton: View {
    var sign: String
    var help: String
    var action: () -> Void

    var body: some View {
        Button(action: action) {
            Image(systemName: sign).font(.system(size: 10, weight: .medium))
                .frame(width: 24, height: 24)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain).foregroundStyle(Night.innerMeta).help(help).accessibilityLabel(help)
    }
}

/// Live captions of a call being recorded: drag it anywhere, "–" shrinks it to its title (and "+"
/// brings the words back), "×" closes it until the next call.
struct CaptionsView: View {
    @EnvironmentObject var m: AppModel
    var onResize: () -> Void
    var onClose: () -> Void
    @AppStorage("captionsSmall") private var small = false

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 8) {
                Badge(text: "Live", kind: .live)
                Text(m.captions?.title.isEmpty == false ? m.captions!.title : "Recording")
                    .font(Night.font(12)).foregroundStyle(Night.head).lineLimit(1)
                Spacer()
                Text(clock(m.captions?.seconds ?? 0)).font(Night.font(10).monospacedDigit()).foregroundStyle(Night.innerMeta)
                HStack(spacing: 0) {
                    SignButton(sign: small ? "plus" : "minus", help: small ? "Show the captions" : "Shrink") {
                        small.toggle()
                        DispatchQueue.main.async(execute: onResize) // once SwiftUI has the new size
                    }
                    SignButton(sign: "xmark", help: "Close until the next call", action: onClose)
                }
                .padding(.vertical, -4).padding(.trailing, -7) // the room around the signs is for the mouse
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
