import SwiftUI
import AppKit

/// The Night look: every color and size here comes from the approved design's tokens.
enum Night {
    static let page = Color(hex: 0x121014)
    static let panel = Color(hex: 0x1c191e)
    static let card = Color(hex: 0x242126)
    static let head = Color(hex: 0xf3f0f3)
    static let secondary = Color(hex: 0x929094)
    static let winFace = Color(hex: 0x252227)
    static let titlebar = Color(hex: 0x1b171c)
    static let winText = Color(hex: 0xa09ca2)
    static let activeTab = Color(hex: 0xb8b3ba)
    static let sideIcon = Color(hex: 0xb5b1b7)
    static let innerCard = Color(hex: 0x2b272d)
    static let innerTitle = Color(hex: 0xc9c5cc)
    static let innerMeta = Color(hex: 0x858188)
    static let bubble = Color(hex: 0x232024)
    static let bubbleText = Color(hex: 0x96939a)
    static let nameChip = Color(hex: 0x4b474d)
    static let ready = Color(hex: 0x42b883)
    static let live = Color(hex: 0xe05252)
    static let liveBg = Color(hex: 0x392024)
    static let pillBg = Color(hex: 0x2b272c)
    static let pillRim = Color(hex: 0x3b373d)
    static let pillIdle = Color(hex: 0x77727a)
    static let pillActive = Color(hex: 0xd3cfda)
    static let wave = Color(hex: 0xe0dce5)
    static let listenBars = Color(hex: 0x8a858d)
    static let btnLight = Color(hex: 0xf4f1f6)
    static let btnInk = Color(hex: 0x17161a)
    static let toggleDark = Color(hex: 0x2e2930)
    static let keycapBg = Color(hex: 0x302b32)
    static let keycapBorder = Color(hex: 0x454047)
    static let keycapInk = Color(hex: 0xc9c3cd)
    static let langBg = Color(hex: 0x2b272e)
    static let langInk = Color(hex: 0x8f8992)
    static let rule = Color(hex: 0x2a252d)

    static func font(_ size: CGFloat, _ weight: Font.Weight = .regular) -> Font {
        .system(size: size, weight: weight)
    }
}

extension Color {
    init(hex: UInt32, alpha: Double = 1) {
        self.init(.sRGB,
                  red: Double((hex >> 16) & 0xff) / 255,
                  green: Double((hex >> 8) & 0xff) / 255,
                  blue: Double(hex & 0xff) / 255,
                  opacity: alpha)
    }
}

/// The whisp mark: the thin ✕ of the wordmark.
/// The whisp mark: four rounded bars, a voice caught mid-word.
enum MarkShape {
    /// Bar heights as a share of the box, left to right.
    static let bars: [CGFloat] = [0.34, 0.78, 0.56, 0.26]

    static func path(in r: CGRect) -> Path {
        var p = Path()
        let n = CGFloat(bars.count)
        let w = r.width / (n * 2 - 1)
        for (i, h) in bars.enumerated() {
            let bh = max(w, r.height * h)
            let x = r.minX + CGFloat(i) * w * 2
            p.addRoundedRect(in: CGRect(x: x, y: r.midY - bh / 2, width: w, height: bh), cornerSize: CGSize(width: w / 2, height: w / 2))
        }
        return p
    }

    /// The menu bar's template image (macOS tints it for light and dark bars).
    static func menuBarImage() -> NSImage {
        let size = NSSize(width: 18, height: 18)
        let img = NSImage(size: size, flipped: true) { rect in
            let r = rect.insetBy(dx: 2.5, dy: 2)
            guard let ctx = NSGraphicsContext.current?.cgContext else { return false }
            ctx.addPath(path(in: r).cgPath)
            ctx.setFillColor(NSColor.black.cgColor)
            ctx.fillPath()
            return true
        }
        img.isTemplate = true
        return img
    }
}

struct Mark: View {
    var size: CGFloat = 14
    var color: Color = Night.head
    var body: some View {
        MarkShapeView().fill(color).frame(width: size, height: size)
    }
}

private struct MarkShapeView: Shape {
    func path(in rect: CGRect) -> Path { MarkShape.path(in: rect.insetBy(dx: rect.width * 0.08, dy: rect.height * 0.08)) }
}

struct PrimaryButton: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(Night.font(12))
            .foregroundStyle(Night.btnInk)
            .padding(.horizontal, 13).padding(.vertical, 7)
            .background(RoundedRectangle(cornerRadius: 8).fill(configuration.isPressed ? Color.white : Night.btnLight))
            .scaleEffect(configuration.isPressed ? 0.97 : 1)
    }
}

struct GhostButton: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(Night.font(11))
            .foregroundStyle(configuration.isPressed ? Night.head : Night.winText)
            .padding(.horizontal, 10).padding(.vertical, 5)
            .background(RoundedRectangle(cornerRadius: 8).fill(Night.toggleDark))
    }
}

struct DangerButton: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(Night.font(11))
            .foregroundStyle(Night.live)
            .padding(.horizontal, 12).padding(.vertical, 5)
            .background(RoundedRectangle(cornerRadius: 8).fill(Night.liveBg))
            .opacity(configuration.isPressed ? 0.85 : 1)
    }
}

/// A rounded card on the window face.
struct CardBox<Content: View>: View {
    var padding: CGFloat = 18
    @ViewBuilder var content: Content
    var body: some View {
        content
            .padding(padding)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(RoundedRectangle(cornerRadius: 14).fill(Night.innerCard))
    }
}

struct Badge: View {
    enum Kind { case live, ready, plain }
    var text: String
    var kind: Kind = .plain
    var body: some View {
        HStack(spacing: 5) {
            if kind != .plain {
                Circle().fill(kind == .live ? Night.live : Night.ready).frame(width: 5, height: 5)
            }
            Text(text).font(Night.font(9))
        }
        .padding(.horizontal, 7).padding(.vertical, 2)
        .foregroundStyle(kind == .live ? Night.live : kind == .ready ? Night.ready : Night.langInk)
        .background(RoundedRectangle(cornerRadius: 6).fill(
            kind == .live ? Night.liveBg : kind == .ready ? Night.ready.opacity(0.12) : Night.langBg))
    }
}

struct Keycap: View {
    var text: String
    var body: some View {
        Text(text)
            .font(Night.font(11))
            .foregroundStyle(Night.keycapInk)
            .padding(.horizontal, 6).frame(minWidth: 22, minHeight: 20)
            .background(RoundedRectangle(cornerRadius: 5).fill(Night.keycapBg))
            .overlay(RoundedRectangle(cornerRadius: 5).stroke(Night.keycapBorder, lineWidth: 1))
    }
}

struct NameChip: View {
    var name: String
    var body: some View {
        Text(String(name.trimmingCharacters(in: .whitespaces).prefix(1)).uppercased())
            .font(Night.font(11)).foregroundStyle(Night.head)
            .frame(width: 25, height: 25)
            .background(RoundedRectangle(cornerRadius: 6).fill(Night.nameChip))
    }
}

/// Lays its views out left to right, in as many rows as the width needs. Never wider than offered.
struct Flow: Layout {
    var spacing: CGFloat = 6

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        arrange(subviews, width: proposal.width ?? .infinity).size
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        for (view, frame) in zip(subviews, arrange(subviews, width: bounds.width).frames) {
            view.place(at: CGPoint(x: bounds.minX + frame.minX, y: bounds.minY + frame.minY), proposal: ProposedViewSize(frame.size))
        }
    }

    private func arrange(_ views: Subviews, width: CGFloat) -> (frames: [CGRect], size: CGSize) {
        var frames: [CGRect] = []
        var x: CGFloat = 0, y: CGFloat = 0, row: CGFloat = 0, widest: CGFloat = 0
        for view in views {
            var size = view.sizeThatFits(.unspecified)
            size.width = min(size.width, width)
            // Half a point of slack: the width offered back can be rounded.
            if x > 0, x + size.width > width + 0.5 {
                x = 0
                y += row + spacing
                row = 0
            }
            frames.append(CGRect(origin: CGPoint(x: x, y: y), size: size))
            x += size.width + spacing
            widest = max(widest, x - spacing)
            row = max(row, size.height)
        }
        return (frames, CGSize(width: widest, height: y + row))
    }
}

/// Segmented control in the Night style.
struct Seg<T: Hashable>: View {
    var options: [(T, String)]
    @Binding var selection: T
    var body: some View {
        HStack(spacing: 2) {
            ForEach(options.indices, id: \.self) { i in
                let (v, label) = options[i]
                Button { selection = v } label: {
                    Text(label).font(Night.font(11))
                        .foregroundStyle(selection == v ? Night.head : Night.innerMeta)
                        .padding(.horizontal, 12).padding(.vertical, 5)
                        .background(RoundedRectangle(cornerRadius: 6).fill(selection == v ? Night.innerCard : .clear))
                        .contentShape(Rectangle())
                }.buttonStyle(.plain)
            }
        }
        .padding(3)
        .background(RoundedRectangle(cornerRadius: 8).fill(Night.bubble))
    }
}

/// Level bars, newest on the right.
struct Bars: View {
    var levels: [Double]
    var count = 5
    var color: Color = Night.wave
    var body: some View {
        let tail = Array(levels.suffix(count))
        let padded = Array(repeating: 0.0, count: max(0, count - tail.count)) + tail
        HStack(alignment: .center, spacing: 2.5) {
            ForEach(padded.indices, id: \.self) { i in
                Capsule().fill(color).frame(width: 2.5, height: 4 + 12 * CGFloat(min(1, max(0, padded[i]))))
            }
        }
        .frame(height: 16)
        .animation(.easeOut(duration: 0.12), value: padded)
    }
}
