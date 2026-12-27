import GirardKit
import SwiftUI
import UIKit

/// One file: Markdown laid out, web pages in WebKit, pictures and text.
struct FilePreview: View {
    @State private var model: PreviewModel
    private let files: FilesModel
    /// Bumped when the agent changed something.
    private let revision: Int
    private let open: (FilesRoute) -> Void
    private let close: () -> Void

    init(
        files: FilesModel, ref: FileRef, revision: Int, open: @escaping (FilesRoute) -> Void, close: @escaping () -> Void
    ) {
        _model = State(initialValue: PreviewModel(files: files, ref: ref))
        self.files = files
        self.revision = revision
        self.open = open
        self.close = close
    }

    var body: some View {
        VStack(spacing: 0) {
            FilesHeader(title: model.name, subtitle: model.folder, close: close) {
                if let url = model.shared?.url {
                    ShareLink(item: url) {
                        Image(systemName: "square.and.arrow.up")
                            .font(.body)
                            .foregroundStyle(Theme.foreground)
                            .frame(width: 44, height: 44)
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel("Share")
                }
            }
            Divider().overlay(Theme.border)
            if let failure = model.failure, model.content != nil {
                Text(failure)
                    .font(.footnote)
                    .foregroundStyle(Theme.warning)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, 16)
                    .padding(.vertical, 8)
            }
            content
        }
        .frame(maxHeight: .infinity, alignment: .top)
        .background(Theme.surface)
        .task(id: "\(revision)\n\(files.host.status.isConnected)") { await model.load() }
    }

    @ViewBuilder private var content: some View {
        if let content = model.content, let file = model.file {
            switch content {
            case .markdown(let blocks):
                ScrollView {
                    MarkdownView(blocks: blocks)
                        .padding(.horizontal, 16)
                        .padding(.vertical, 16)
                }
                .environment(\.markdownLinks, links(in: FileRef.folder(file.path)))
            case .web:
                WebPreview(source: .file(file.path), version: model.version, read: read) { path in
                    open(.file(FileRef(path: path)))
                }
                .ignoresSafeArea(edges: .bottom)
            case .image(let data):
                PicturePreview(data: data, name: file.name)
            case .text(let lines):
                TextPreview(lines: lines, line: model.ref.line)
            case .other:
                ContentUnavailableView {
                    Label(file.name, systemImage: "doc")
                } description: {
                    Text(
                        "\(Int64(file.data.count).formatted(.byteCount(style: .file))). Share it to open it in another app.")
                }
            }
        } else if let failure = model.failure {
            ContentUnavailableView {
                Label("Can’t show this file", systemImage: "doc.questionmark")
            } description: {
                Text(failure)
            } actions: {
                Button("Try again") { Task { await model.load() } }
            }
        } else {
            ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }

    private func read(_ path: String) async throws -> RemoteFile {
        // The page itself was just read.
        if let file = model.file, file.path == path { return file }
        return try await files.read(path, exact: true)
    }

    private func links(in folder: String) -> MarkdownLinks {
        MarkdownLinks(
            folder: folder, opensFiles: true, opensServers: files.host.hasServers,
            open: { target in
                switch target {
                case .file(let ref): open(.file(ref))
                case .server(let port, let path): open(.server(port: port, path: path))
                case .web: break
                }
            },
            read: { try? await files.read($0.path, exact: true).data })
    }
}

/// Text with line numbers, scrolling both ways.
private struct TextPreview: View {
    let lines: [String]
    /// The line to start at, from 1.
    let line: Int?
    @Environment(\.dynamicTypeSize) private var typeSize

    /// Past this a line is cut, so a minified file still scrolls.
    private static let longest = 2000

    var body: some View {
        let character = Self.characterWidth
        let gutter = CGFloat(String(lines.count).count) * character + 20
        let columns = min(lines.map { Self.columns($0) }.max() ?? 0, Self.longest + 1)
        GeometryReader { screen in
            ScrollViewReader { scroll in
                ScrollView([.horizontal, .vertical]) {
                    LazyVStack(alignment: .leading, spacing: 0) {
                        ForEach(lines.indices, id: \.self) { ix in
                            HStack(alignment: .firstTextBaseline, spacing: 0) {
                                Text(String(ix + 1))
                                    .foregroundStyle(Theme.faint)
                                    .frame(width: gutter - 12, alignment: .trailing)
                                    .padding(.trailing, 12)
                                    .accessibilityHidden(true)
                                Text(Self.shown(lines[ix]))
                                    .foregroundStyle(Theme.foreground)
                                    .fixedSize()
                                    .textSelection(.enabled)
                            }
                            .padding(.vertical, 1)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .background(ix + 1 == line ? Theme.accentSoft : .clear)
                            .id(ix)
                        }
                    }
                    .font(.monoSmall)
                    .padding(.vertical, 10)
                    .frame(width: max(screen.size.width, gutter + CGFloat(columns) * character + 24), alignment: .leading)
                    .frame(minHeight: screen.size.height, alignment: .top)
                }
                .defaultScrollAnchor(.topLeading)
                .onAppear {
                    if let line, lines.indices.contains(line - 1) {
                        scroll.scrollTo(line - 1, anchor: UnitPoint(x: 0, y: 0.3))
                    }
                }
            }
        }
    }

    private static func shown(_ line: String) -> String {
        let line = line.count > longest ? line.prefix(longest) + "…" : line[...]
        return line.isEmpty ? " " : line.replacingOccurrences(of: "\t", with: "    ")
    }

    /// Wide characters, such as Chinese, take two columns.
    private static func columns(_ line: String) -> Int {
        line.unicodeScalars.reduce(0) { $0 + ($1 == "\t" ? 4 : $1.value >= 0x1100 ? 2 : 1) }
    }

    private static var characterWidth: CGFloat {
        let size = UIFont.preferredFont(forTextStyle: .caption1).pointSize
        let font = UIFont.monospacedSystemFont(ofSize: size, weight: .regular)
        return ("0" as NSString).size(withAttributes: [.font: font]).width
    }
}

/// A picture that fits the screen; pinch or double-tap to look closer.
private struct PicturePreview: UIViewRepresentable {
    let data: Data
    let name: String

    func makeUIView(context: Context) -> ZoomingImageView {
        ZoomingImageView()
    }

    func updateUIView(_ view: ZoomingImageView, context: Context) {
        view.show(data, name: name)
    }
}

final class ZoomingImageView: UIScrollView, UIScrollViewDelegate {
    private let picture = UIImageView()
    private var data: Data?
    private var fitted = CGSize.zero

    init() {
        super.init(frame: .zero)
        delegate = self
        picture.contentMode = .scaleAspectFit
        picture.isAccessibilityElement = true
        picture.accessibilityTraits = .image
        addSubview(picture)
        maximumZoomScale = 8
        showsHorizontalScrollIndicator = false
        showsVerticalScrollIndicator = false
        let tap = UITapGestureRecognizer(target: self, action: #selector(toggle))
        tap.numberOfTapsRequired = 2
        addGestureRecognizer(tap)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("not from a storyboard") }

    func show(_ data: Data, name: String) {
        guard data != self.data else { return }
        self.data = data
        picture.image = UIImage(data: data)
        picture.accessibilityLabel = name
        fitted = .zero
        setNeedsLayout()
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        guard fitted != bounds.size else { return }
        fitted = bounds.size
        zoomScale = 1
        picture.frame = bounds
        contentSize = bounds.size
    }

    func viewForZooming(in scrollView: UIScrollView) -> UIView? { picture }

    @objc private func toggle() {
        setZoomScale(zoomScale > 1 ? 1 : 3, animated: true)
    }
}
