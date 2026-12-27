import GirardKit
import SwiftUI

/// "+310 −26", in green and red.
struct LineCountsView: View {
    let counts: LineCounts

    var body: some View {
        HStack(spacing: 6) {
            Text("+\(counts.added)").foregroundStyle(Theme.success)
            Text("−\(counts.removed)").foregroundStyle(Theme.danger)
        }
        .font(.monoSmall)
        .fixedSize()
        .accessibilityElement()
        .accessibilityLabel(counts.spoken)
    }
}

/// Neighbouring lines of one kind, drawn as one text so a long diff stays
/// a short list of views.
struct DiffRun: Identifiable, Equatable {
    let id: Int
    let kind: DiffLine.Kind
    var lines: [DiffLine]

    static func runs(_ lines: [DiffLine]) -> [DiffRun] {
        var out: [DiffRun] = []
        for line in lines {
            if out.last?.kind == line.kind {
                out[out.count - 1].lines.append(line)
            } else {
                out.append(DiffRun(id: out.count, kind: line.kind, lines: [line]))
            }
        }
        return out
    }

    /// The number a line goes by: where it is now, or where it was.
    static func number(_ line: DiffLine) -> UInt32? { line.new ?? line.old }

    /// For VoiceOver: "Added lines 233 to 234".
    var spoken: String {
        let what =
            switch kind {
            case .added: "Added"
            case .removed: "Removed"
            case .context, .unknown: "Unchanged"
            case .note: "Note"
            }
        guard kind != .note, let first = lines.first.flatMap(Self.number), let last = lines.last.flatMap(Self.number)
        else { return what }
        return first == last ? "\(what) line \(first)" : "\(what) lines \(first) to \(last)"
    }
}

/// One file's changed lines with their numbers and signs. Long lines
/// scroll sideways, all together.
struct DiffView: View {
    let diff: FileDiff
    /// Asks for the lines left out; nil once every line the phone gets is here.
    let showMore: (() -> Void)?
    @State private var width: CGFloat = 0

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(alignment: .firstTextBaseline, spacing: 10) {
                Text(path)
                    .font(.footnote)
                    .foregroundStyle(Theme.muted)
                    .lineLimit(2)
                    .truncationMode(.middle)
                Spacer(minLength: 0)
                LineCountsView(counts: LineCounts([diff.file]))
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 9)
            if diff.hunks.isEmpty {
                Text(note)
                    .font(.footnote)
                    .foregroundStyle(Theme.muted)
                    .padding(.horizontal, 16)
                    .padding(.vertical, 14)
                    .frame(maxWidth: .infinity, alignment: .leading)
            } else {
                ScrollView(.horizontal, showsIndicators: false) {
                    lines
                        .frame(minWidth: width, alignment: .leading)
                        // The rows' colors run past the longest line.
                        .clipped()
                }
                .onGeometryChange(for: CGFloat.self) {
                    $0.size.width
                } action: {
                    width = $0
                }
                if let note = diff.note {
                    footnote(note)
                }
            }
            if diff.hidden > 0 {
                let count = diff.hidden == 1 ? "1 more line" : "\(diff.hidden) more lines"
                if let showMore {
                    Button("Show \(count)", action: showMore)
                        .font(.subheadline.weight(.medium))
                        .foregroundStyle(Theme.accentText)
                        .frame(maxWidth: .infinity, minHeight: 44)
                } else {
                    footnote("\(count). Open this file on the computer to see the rest.")
                }
            }
        }
    }

    private var path: String {
        diff.file.oldPath.map { "\($0) → \(diff.file.path)" } ?? diff.file.path
    }

    private var note: String {
        if let note = diff.note { return note }
        if diff.file.binary { return "This file isn’t text." }
        return diff.file.status == .renamed ? "Renamed without other changes." : "No lines to show."
    }

    private func footnote(_ text: String) -> some View {
        Text(text)
            .font(.footnote)
            .foregroundStyle(Theme.muted)
            .padding(.horizontal, 16)
            .padding(.vertical, 10)
            .frame(maxWidth: .infinity, alignment: .leading)
    }

    private var lines: some View {
        let digits = digits
        return VStack(alignment: .leading, spacing: 0) {
            ForEach(Array(diff.hunks.enumerated()), id: \.offset) { _, hunk in
                if !hunk.header.isEmpty {
                    Text(hunk.header)
                        .font(.system(.caption2, design: .monospaced))
                        .foregroundStyle(Theme.muted)
                        .fixedSize()
                        .padding(.horizontal, 10)
                        .padding(.vertical, 4)
                        .background(alignment: .leading) { fill(Theme.bar) }
                        .accessibilityHidden(true)
                }
                ForEach(DiffRun.runs(hunk.lines)) { run in
                    Text(Self.text(run, digits: digits))
                        .font(.monoSmall)
                        .lineSpacing(4)
                        .fixedSize()
                        .padding(.horizontal, 10)
                        .padding(.vertical, 2)
                        .background(alignment: .leading) { fill(Self.background(run.kind)) }
                        .accessibilityLabel("\(run.spoken): \(run.lines.map(\.text).joined(separator: "\n"))")
                }
            }
        }
    }

    /// A color wide enough for any screen; the lines clip it.
    private func fill(_ color: Color) -> some View {
        color.frame(width: 20_000).accessibilityHidden(true)
    }

    private var digits: Int {
        let last = diff.hunks.flatMap(\.lines).compactMap(DiffRun.number).max() ?? 0
        return max(3, String(last).count)
    }

    private static func background(_ kind: DiffLine.Kind) -> Color {
        switch kind {
        case .added: Theme.diffAdded
        case .removed: Theme.diffRemoved
        case .context, .note, .unknown: .clear
        }
    }

    private static func text(_ run: DiffRun, digits: Int) -> AttributedString {
        let (sign, tint): (String, Color) =
            switch run.kind {
            case .added: ("+", Theme.success)
            case .removed: ("−", Theme.danger)
            case .context, .note, .unknown: (" ", Theme.muted)
            }
        var out = AttributedString()
        for (index, line) in run.lines.enumerated() {
            let number = DiffRun.number(line).map(String.init) ?? ""
            var gutter = AttributedString(
                (index == 0 ? "" : "\n") + String(repeating: " ", count: max(0, digits - number.count)) + number + " ")
            gutter.foregroundColor = Theme.muted
            var mark = AttributedString(sign + " ")
            mark.foregroundColor = tint
            var code = AttributedString(line.text.replacingOccurrences(of: "\t", with: "    "))
            code.foregroundColor = run.kind == .note ? Theme.muted : Theme.foreground
            out += gutter
            out += mark
            out += code
        }
        return out
    }
}

/// The shown file of `model`: its lines, or why there are none.
struct DiffPane: View {
    let model: DiffModel

    var body: some View {
        if let diff = model.diff {
            DiffView(diff: diff, showMore: model.canShowMore ? { Task { await model.showMore() } } : nil)
        } else if let failure = model.failure {
            Label(failure, systemImage: "exclamationmark.triangle")
                .font(.footnote)
                .foregroundStyle(Theme.muted)
                .padding(16)
        } else {
            ProgressView().frame(maxWidth: .infinity).padding(.vertical, 40)
        }
    }
}

/// A chip per changed file; the shown one is dark.
struct DiffFileChips: View {
    let model: DiffModel

    var body: some View {
        let paths = model.paths
        let names = ChangesText.names(paths)
        ScrollViewReader { proxy in
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 8) {
                    ForEach(Array(zip(paths, names)), id: \.0) { path, name in
                        chip(path, name).id(path)
                    }
                }
                .padding(.horizontal, 16)
            }
            .onChange(of: model.selected) { _, path in
                withAnimation { proxy.scrollTo(path, anchor: .center) }
            }
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Files")
    }

    private func chip(_ path: String, _ name: String) -> some View {
        let selected = path == model.selected
        return Button {
            Task { await model.select(path) }
        } label: {
            Text(name)
                .font(.subheadline.weight(.medium))
                .lineLimit(1)
                .foregroundStyle(selected ? Theme.surface : Theme.foreground)
                .padding(.horizontal, 13)
                .frame(minHeight: 36)
                .background(selected ? Theme.foreground : Theme.secondary, in: Capsule())
                .frame(minHeight: 44)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel(path)
        .accessibilityAddTraits(selected ? [.isSelected] : [])
    }
}
