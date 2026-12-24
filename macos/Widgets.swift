// Desktop and Notification Center widgets for macOS.
// They only read the snapshot saved by src/tray/macos/widgets.rs while the app
// runs. They never open a sensor or a device. Colors are validated for a dark
// surface, and text never relies on series color.
import SwiftUI
import WidgetKit

struct Sample: Codable {
    var at: Date
    var cpu: Double?
    var gpu: Double?
}
/// A pad reports the speed it was asked for. It has no tachometer.
struct Pad: Codable, Equatable {
    var title: String
    var rpm: Int?
}
struct Snapshot: Codable {
    var updated: Date
    var cpu: Double?
    var gpu: Double?
    var pad: Pad?
    /// Averages covering the last hour, oldest first.
    var history: [Sample]

    static let step: TimeInterval = 30
    static let staleAfter: TimeInterval = 600
    /// A sandboxed widget sees its container as home, so ask for the real one.
    static var file: URL {
        let home = getpwuid(getuid()).map { String(cString: $0.pointee.pw_dir) } ?? NSHomeDirectory()
        return URL(fileURLWithPath: home).appendingPathComponent("Library/Application Support/UnSynapsed-widget/state.json")
    }
    static func load() -> Snapshot? {
        guard let data = try? Data(contentsOf: file) else { return nil }
        let decoder = JSONDecoder()
        decoder.dateDecodingStrategy = .secondsSince1970
        return try? decoder.decode(Snapshot.self, from: data)
    }
}

enum Heat: Int {
    case normal, warm, hot
    init(_ celsius: Double?) {
        switch (celsius ?? 0).rounded() {
        case 95...: self = .hot
        case 80..<95: self = .warm
        default: self = .normal
        }
    }
    var symbol: String? {
        switch self {
        case .normal: nil
        case .warm: "thermometer.medium"
        case .hot: "flame.fill"
        }
    }
    var name: String? {
        switch self {
        case .normal: nil
        case .warm: "Warm"
        case .hot: "Hot"
        }
    }
    var color: Color {
        switch self {
        case .normal: Theme.muted
        case .warm: Theme.warning
        case .hot: Theme.critical
        }
    }
}

enum Theme {
    static func rgb(_ hex: UInt32) -> Color {
        Color(
            .sRGB, red: Double(hex >> 16 & 255) / 255, green: Double(hex >> 8 & 255) / 255,
            blue: Double(hex & 255) / 255)
    }
    static let cpu = rgb(0x4DB63F)
    static let gpu = rgb(0x4A9BF0)
    static let brand = rgb(0x4DE635)
    static let warning = rgb(0xFBB315)
    static let critical = rgb(0xFF6B62)
    static let ink = Color.white.opacity(0.95)
    static let muted = Color.white.opacity(0.62)
    static let line = Color.white.opacity(0.12)
    static let background = LinearGradient(
        colors: [rgb(0x1C211D), rgb(0x0F1210)], startPoint: .top, endPoint: .bottom)
}

func degrees(_ value: Double?) -> String {
    value.map { "\(Int($0.rounded()))°" } ?? "—"
}

/// The ribbon from assets/sidewinder.svg, with its quarter turn applied.
struct Mark: Shape {
    private static let ribbon: [(Double, Double)] = [
        (8, 54), (18, 43), (41, 43), (44, 40), (41, 37), (19, 37), (9, 27), (9, 20), (20, 9), (44, 9),
        (56, 21), (52, 25), (39, 25), (34, 20), (24, 20), (20, 24), (23, 27), (45, 27), (55, 37),
        (55, 43), (44, 54),
    ]
    private static let eye: [(Double, Double)] = [(40, 14), (45, 20), (49, 20), (43, 14)]
    func path(in r: CGRect) -> Path {
        let scale = min(r.width / 45, r.height / 48)
        var path = Path()
        for shape in [Self.ribbon, Self.eye] {
            path.addLines(shape.map { x, y in
                CGPoint(x: r.midX + (64 - y - 32.5) * scale, y: r.midY + (x - 32) * scale)
            })
            path.closeSubpath()
        }
        return path
    }
}

/// A thin level against the range a laptop chip normally covers.
struct Meter: View {
    var value: Double?
    var color: Color
    var body: some View {
        GeometryReader { g in
            let part = min(max(((value ?? 20) - 20) / 90, 0), 1)
            ZStack(alignment: .leading) {
                Capsule().fill(Theme.line)
                if value != nil {
                    Capsule().fill(color).frame(width: max(g.size.height, g.size.width * part))
                }
            }
        }
        .frame(height: 5)
        .accessibilityHidden(true)
    }
}

struct Reading: View {
    var name: String
    var value: Double?
    var color: Color
    var size: CGFloat = 34
    var body: some View {
        let heat = Heat(value)
        VStack(alignment: .leading, spacing: 3) {
            HStack(spacing: 5) {
                Circle().fill(color).frame(width: 7, height: 7).widgetAccentable()
                Text(name).font(.system(size: 11, weight: .semibold)).foregroundStyle(Theme.muted)
                Spacer(minLength: 0)
                if let symbol = heat.symbol, let label = heat.name {
                    HStack(spacing: 3) {
                        Image(systemName: symbol).font(.system(size: 9, weight: .bold))
                        Text(label).font(.system(size: 10, weight: .semibold))
                    }
                    .foregroundStyle(heat.color)
                }
            }
            Text(degrees(value))
                .font(.system(size: size, weight: .semibold, design: .rounded))
                .monospacedDigit()
                .foregroundStyle(Theme.ink)
                .lineLimit(1)
                .minimumScaleFactor(0.7)
            Meter(value: value, color: color).widgetAccentable()
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(name)
        .accessibilityValue(value.map { "\(Int($0.rounded())) degrees Celsius" } ?? "Unavailable")
    }
}

/// Both chips on one scale. A gap in the samples stays a gap in the line.
struct History: View {
    var samples: [Sample]
    var end: Date
    var span: TimeInterval
    var gap: TimeInterval
    var from: String

    private var top: Double {
        let peak = samples.flatMap { [$0.cpu, $0.gpu] }.compactMap { $0 }.max() ?? 0
        return peak > 98 ? 110 : 100
    }
    var body: some View {
        VStack(spacing: 3) {
            Canvas { ctx, size in
                let right = 26.0
                let plot = CGRect(x: 0, y: 5, width: size.width - right, height: size.height - 10)
                let y = { (c: Double) in plot.maxY - plot.height * min(max((c - 20) / (top - 20), 0), 1) }
                for c in stride(from: 20.0, through: top, by: 40) {
                    var line = Path()
                    line.move(to: CGPoint(x: 0, y: y(c)))
                    line.addLine(to: CGPoint(x: plot.maxX, y: y(c)))
                    ctx.stroke(line, with: .color(Theme.line), lineWidth: 1)
                    ctx.draw(
                        Text("\(Int(c))°").font(.system(size: 9)).foregroundStyle(Theme.muted),
                        at: CGPoint(x: size.width, y: y(c)), anchor: .trailing)
                }
                var ends: [(CGPoint, Color)] = []
                for (key, color) in [(\Sample.gpu, Theme.gpu), (\Sample.cpu, Theme.cpu)] {
                    var line = Path()
                    var last: (CGPoint, Date)?
                    for s in samples {
                        let age = end.timeIntervalSince(s.at)
                        guard let c = s[keyPath: key], age <= span, age >= -gap else { continue }
                        let at = CGPoint(x: plot.maxX * (1 - max(age, 0) / span), y: y(c))
                        if let last, s.at.timeIntervalSince(last.1) <= gap {
                            line.addLine(to: at)
                        } else {
                            line.move(to: at)
                        }
                        last = (at, s.at)
                    }
                    ctx.stroke(
                        line, with: .color(color),
                        style: StrokeStyle(lineWidth: 2, lineCap: .round, lineJoin: .round))
                    if let (at, when) = last, end.timeIntervalSince(when) <= gap {
                        ends.append((at, color))
                    }
                }
                for (at, color) in ends {
                    let dot = CGRect(x: at.x - 3.5, y: at.y - 3.5, width: 7, height: 7)
                    ctx.fill(Path(ellipseIn: dot.insetBy(dx: -1.5, dy: -1.5)), with: .color(Theme.rgb(0x141715)))
                    ctx.fill(Path(ellipseIn: dot), with: .color(color))
                }
            }
            HStack {
                Text(from)
                Spacer()
                Text("Now").padding(.trailing, 26)
            }
            .font(.system(size: 9)).foregroundStyle(Theme.muted)
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("CPU and GPU temperature history")
    }
}

/// The tick gauge from the Performance page.
struct PadGauge: View {
    var pad: Pad?
    var body: some View {
        ZStack {
            Canvas { ctx, size in
                let r: Double = min(size.width, size.height * 1.12) / 2 - 1
                let part = Double(pad?.rpm ?? 0) / 2700
                func point(_ angle: Double, _ radius: Double) -> CGPoint {
                    CGPoint(x: size.width / 2 + cos(angle) * radius, y: r + 1 + sin(angle) * radius)
                }
                for i in 0...44 {
                    let t = Double(i) / 44
                    let angle: Double = (145 + 250 * t) * .pi / 180
                    var tick = Path()
                    tick.move(to: point(angle, r * 0.86))
                    tick.addLine(to: point(angle, r))
                    let lit = pad?.rpm != nil && t <= part
                    ctx.stroke(
                        tick, with: .color(lit ? Theme.brand : Theme.line),
                        style: StrokeStyle(lineWidth: 2.4, lineCap: .round))
                }
            }
            .widgetAccentable()
            VStack(spacing: 0) {
                Text(pad?.rpm.map { $0.formatted() } ?? "—")
                    .font(.system(size: 27, weight: .semibold, design: .rounded))
                    .monospacedDigit().foregroundStyle(Theme.ink)
                Text("RPM target").font(.system(size: 10, weight: .medium)).foregroundStyle(Theme.muted)
            }
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("Cooling pad target")
        .accessibilityValue(pad?.rpm.map { "\($0) RPM" } ?? "Unavailable")
    }
}

struct PadRow: View {
    var pad: Pad?
    var body: some View {
        HStack(spacing: 8) {
            Image(systemName: "fan.fill").font(.system(size: 13)).foregroundStyle(Theme.muted)
            VStack(alignment: .leading, spacing: 1) {
                Text("Cooling pad").font(.system(size: 12, weight: .semibold)).foregroundStyle(Theme.ink)
                Text(pad?.title ?? "No reading").font(.system(size: 10)).foregroundStyle(Theme.muted)
            }
            Spacer()
            if let rpm = pad?.rpm {
                VStack(alignment: .trailing, spacing: 1) {
                    Text("\(rpm.formatted()) RPM").font(.system(size: 13, weight: .semibold, design: .rounded))
                        .monospacedDigit().foregroundStyle(Theme.ink)
                    Text("Target").font(.system(size: 10)).foregroundStyle(Theme.muted)
                }
            }
        }
        .accessibilityElement(children: .combine)
    }
}

struct Entry: TimelineEntry {
    var date: Date
    var state: Snapshot?
    var stale: Bool { state.map { date.timeIntervalSince($0.updated) >= Snapshot.staleAfter } ?? true }

    static var sample: Entry {
        let now = Date()
        let history = (0...120).map { i -> Sample in
            let x = Double(i)
            return Sample(
                at: now.addingTimeInterval((x - 120) * Snapshot.step),
                cpu: 58 + 9 * sin(x / 13) + 4 * sin(x / 4), gpu: 51 + 7 * sin(x / 15 + 0.6))
        }
        return Entry(
            date: now,
            state: Snapshot(
                updated: now, cpu: 58, gpu: 52, pad: Pad(title: "Medium", rpm: 2200), history: history))
    }
}

struct Provider: TimelineProvider {
    func placeholder(in context: Context) -> Entry { .sample }
    func getSnapshot(in context: Context, completion: @escaping (Entry) -> Void) {
        let state = Snapshot.load()
        completion(context.isPreview && state == nil ? .sample : Entry(date: .now, state: state))
    }
    func getTimeline(in context: Context, completion: @escaping (Timeline<Entry>) -> Void) {
        let now = Date()
        let state = Snapshot.load()
        var entries = [Entry(date: now, state: state)]
        // Mark old numbers as old even if the app quits and nothing refreshes.
        if let expiry = state?.updated.addingTimeInterval(Snapshot.staleAfter), expiry > now {
            entries.append(Entry(date: expiry, state: state))
        }
        completion(Timeline(entries: entries, policy: .after(now.addingTimeInterval(Snapshot.step))))
    }
}

struct Footer: View {
    var entry: Entry
    var body: some View {
        HStack(spacing: 4) {
            if let state = entry.state {
                if entry.stale { Image(systemName: "pause.circle") }
                Text(entry.stale ? "Last seen" : "Updated")
                Text(state.updated, style: .time)
            } else {
                Text("Open UnSynapsed to start")
            }
        }
        .font(.system(size: 10)).foregroundStyle(Theme.muted).lineLimit(1)
    }
}
struct Title: View {
    var text: String
    var body: some View {
        HStack(spacing: 6) {
            Mark().fill(Theme.brand, style: FillStyle(eoFill: true)).frame(width: 12, height: 13).widgetAccentable()
            Text(text).font(.system(size: 12, weight: .semibold)).foregroundStyle(Theme.ink)
        }
    }
}

struct TemperatureView: View {
    @Environment(\.widgetFamily) private var family
    var entry: Entry
    private var cpu: Double? { entry.stale ? nil : entry.state?.cpu }
    private var gpu: Double? { entry.stale ? nil : entry.state?.gpu }

    private var chart: some View {
        History(
            samples: entry.state?.history ?? [], end: entry.date, span: 3600,
            gap: Snapshot.step * 3, from: "1 hour ago")
    }
    var body: some View {
        switch family {
        case .systemMedium:
            HStack(spacing: 18) {
                VStack(alignment: .leading, spacing: 8) {
                    Reading(name: "CPU", value: cpu, color: Theme.cpu, size: 28)
                    Reading(name: "GPU", value: gpu, color: Theme.gpu, size: 28)
                }
                .frame(width: 104)
                VStack(alignment: .leading, spacing: 6) {
                    HStack {
                        Title(text: "Temperatures")
                        Spacer()
                    }
                    chart
                    Footer(entry: entry)
                }
            }
        case .systemLarge:
            VStack(alignment: .leading, spacing: 12) {
                HStack {
                    Title(text: "Temperatures")
                    Spacer()
                    Footer(entry: entry)
                }
                HStack(spacing: 20) {
                    Reading(name: "CPU", value: cpu, color: Theme.cpu, size: 40)
                    Reading(name: "GPU", value: gpu, color: Theme.gpu, size: 40)
                }
                chart
                Rectangle().fill(Theme.line).frame(height: 1)
                PadRow(pad: entry.stale ? nil : entry.state?.pad)
            }
        default:
            VStack(alignment: .leading, spacing: 8) {
                Reading(name: "CPU", value: cpu, color: Theme.cpu, size: 32)
                Reading(name: "GPU", value: gpu, color: Theme.gpu, size: 32)
                Spacer(minLength: 0)
                Footer(entry: entry)
            }
        }
    }
}

struct PadView: View {
    var entry: Entry
    var body: some View {
        let pad = entry.stale ? nil : entry.state?.pad
        VStack(spacing: 4) {
            Title(text: "Cooling Pad").frame(maxWidth: .infinity, alignment: .leading)
            PadGauge(pad: pad)
            Text(pad?.title ?? "No reading").font(.system(size: 11, weight: .medium))
                .foregroundStyle(Theme.ink).lineLimit(1).minimumScaleFactor(0.8)
        }
    }
}

struct TemperatureWidget: Widget {
    var body: some WidgetConfiguration {
        StaticConfiguration(kind: "temperatures", provider: Provider()) { entry in
            TemperatureView(entry: entry).containerBackground(Theme.background, for: .widget)
        }
        .configurationDisplayName("Temperatures")
        .description("CPU and GPU temperatures with the last hour.")
        .supportedFamilies([.systemSmall, .systemMedium, .systemLarge])
    }
}
struct PadWidget: Widget {
    var body: some WidgetConfiguration {
        StaticConfiguration(kind: "cooling-pad", provider: Provider()) { entry in
            PadView(entry: entry).containerBackground(Theme.background, for: .widget)
        }
        .configurationDisplayName("Cooling Pad")
        .description("The fan speed your cooling pad was asked for.")
        .supportedFamilies([.systemSmall])
    }
}
@main
struct UnSynapsedWidgets: WidgetBundle {
    var body: some Widget {
        TemperatureWidget()
        PadWidget()
    }
}
