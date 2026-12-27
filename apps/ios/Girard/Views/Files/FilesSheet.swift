import GirardKit
import SwiftUI

/// Where the Files sheet opens.
struct FilesPlace: Identifiable, Sendable {
    let id = UUID()
    /// The screens over the session's folder.
    var path: [FilesRoute] = []

    init(_ target: MarkdownTarget? = nil) {
        switch target {
        case .file(let ref): path = [.around(ref), .file(ref)]
        case .server(let port, let page): path = [.server(port: port, path: page)]
        case .web, nil: break
        }
    }
}

extension View {
    /// Lets the Markdown and tools in this view open the session's files and
    /// servers, in a sheet over it.
    func opensFiles(of sessionId: String, on host: HostModel, changes: ChangesModel? = nil, place: Binding<FilesPlace?>)
        -> some View
    {
        environment(
            \.markdownLinks,
            MarkdownLinks(
                opensFiles: host.hasFiles, opensServers: host.hasServers, open: { place.wrappedValue = FilesPlace($0) },
                read: { ref in
                    guard
                        case .file(_, _, let data)? = try? await host.request(
                            .fileRead(sessionId: sessionId, path: ref.path))
                    else { return nil }
                    return data
                })
        )
        .sheet(item: place) { place in
            FilesSheet(files: FilesModel(host: host, sessionId: sessionId), changes: changes, path: place.path)
        }
    }
}

/// The session's folder over its chat: its servers, folders and files, and
/// a preview of each.
struct FilesSheet: View {
    @State private var files: FilesModel
    @State private var path: [FilesRoute]
    /// Tells when the agent changed something.
    private let changes: ChangesModel?
    @Environment(\.dismiss) private var dismiss

    init(files: FilesModel, changes: ChangesModel? = nil, path: [FilesRoute] = []) {
        _files = State(initialValue: files)
        _path = State(initialValue: path)
        self.changes = changes
    }

    var body: some View {
        let revision = changes?.revision ?? 0
        NavigationStack(path: $path) {
            FolderView(files: files, folder: "", revision: revision, open: open, close: { dismiss() })
                .navigationDestination(for: FilesRoute.self) { route in
                    switch route {
                    case .folder(let folder):
                        FolderView(files: files, folder: folder, revision: revision, open: open, close: { dismiss() })
                    case .around(let ref):
                        FolderView(
                            files: files, folder: files.folder(of: ref), revision: revision, open: open,
                            close: { dismiss() })
                    case .file(let ref):
                        FilePreview(files: files, ref: ref, revision: revision, open: open, close: { dismiss() })
                    case .server(let port, let page):
                        ServerPreview(files: files, port: port, path: page, close: { dismiss() })
                    }
                }
        }
        .presentationDetents([.fraction(0.9)])
        .presentationDragIndicator(.visible)
        .presentationBackground(Theme.surface)
        .privacyCovered()
    }

    private func open(_ route: FilesRoute) {
        path.append(route)
    }
}

/// The round close button of a sheet.
struct SheetCloseButton: View {
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            Image(systemName: "xmark")
                .font(.footnote.weight(.bold))
                .foregroundStyle(Theme.muted)
                .frame(width: 30, height: 30)
                .background(Theme.secondary, in: Circle())
                .frame(width: 44, height: 44)
        }
        .buttonStyle(.plain)
        .accessibilityLabel("Close")
    }
}

/// A sheet's own top bar: Back, a name and where it is, and buttons.
struct FilesHeader<Buttons: View>: View {
    let title: String
    var subtitle: String?
    /// The first screen has a larger title and no Back.
    var root = false
    let close: () -> Void
    @ViewBuilder var buttons: Buttons
    @Environment(\.dismiss) private var back

    var body: some View {
        HStack(spacing: 0) {
            if !root {
                Button {
                    back()
                } label: {
                    Image(systemName: "chevron.left")
                        .font(.body.weight(.semibold))
                        .foregroundStyle(Theme.foreground)
                        .frame(width: 44, height: 44)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Back")
            }
            VStack(alignment: .leading, spacing: 1) {
                Text(title)
                    .font(root ? .title3.weight(.bold) : .callout.weight(.semibold))
                    .foregroundStyle(Theme.foreground)
                    .lineLimit(1)
                    .truncationMode(.middle)
                if let subtitle {
                    Text(subtitle).font(.caption).foregroundStyle(Theme.muted).lineLimit(1).truncationMode(.head)
                }
            }
            .accessibilityElement(children: .combine)
            .accessibilityAddTraits(.isHeader)
            Spacer(minLength: 8)
            buttons
            SheetCloseButton(action: close)
        }
        .padding(.leading, root ? 16 : 4)
        .padding(.trailing, 8)
        .padding(.top, 16)
        .padding(.bottom, 4)
        .background(Theme.surface)
        .toolbar(.hidden, for: .navigationBar)
        .background(SwipeBack())
    }
}

/// Keeps swiping back from the left edge, which UIKit turns off with the
/// navigation bar.
private struct SwipeBack: UIViewControllerRepresentable {
    final class Controller: UIViewController, UIGestureRecognizerDelegate {
        override func viewDidAppear(_ animated: Bool) {
            super.viewDidAppear(animated)
            navigationController?.interactivePopGestureRecognizer?.delegate = self
        }

        func gestureRecognizerShouldBegin(_ gestureRecognizer: UIGestureRecognizer) -> Bool {
            (navigationController?.viewControllers.count ?? 0) > 1
        }
    }

    func makeUIViewController(context: Context) -> Controller { Controller() }
    func updateUIViewController(_ controller: Controller, context: Context) {}
}

/// One folder; the first also has the search and the servers.
struct FolderView: View {
    @Bindable var files: FilesModel
    let folder: String
    let revision: Int
    let open: (FilesRoute) -> Void
    let close: () -> Void
    @State private var askingPort = false
    @State private var port = ""
    @State private var badPort = false

    private var isRoot: Bool { folder.isEmpty }
    private var searching: Bool { isRoot && !files.trimmedQuery.isEmpty }

    var body: some View {
        VStack(spacing: 0) {
            FilesHeader(
                title: isRoot ? "Files" : FileRef.name(folder),
                subtitle: isRoot ? nil : FileRef.folder(folder).isEmpty ? files.root : FileRef.folder(folder),
                root: isRoot, close: close
            ) {}
            if isRoot {
                SearchField(text: $files.query)
                    .padding(.horizontal, 16)
                    .padding(.bottom, 6)
            } else {
                Divider().overlay(Theme.border)
            }
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 0) {
                    if searching {
                        results
                    } else {
                        if isRoot {
                            servers
                            Text(files.root)
                                .font(.footnote.weight(.semibold))
                                .foregroundStyle(Theme.muted)
                                .padding(.horizontal, 16)
                                .padding(.top, 14)
                                .padding(.bottom, 5)
                                .accessibilityAddTraits(.isHeader)
                        }
                        listing(files.folders[folder], failure: files.failures[folder], empty: "This folder is empty")
                    }
                }
                .padding(.bottom, 24)
            }
            .refreshable { await load() }
            .scrollDismissesKeyboard(.immediately)
        }
        .frame(maxHeight: .infinity, alignment: .top)
        .background(Theme.surface)
        .task(id: "\(folder)\n\(revision)\n\(files.host.status.isConnected)") { await load() }
        .task(id: isRoot ? files.query : "") {
            if isRoot { await files.search() }
        }
        .alert("Open a port", isPresented: $askingPort) {
            TextField("5173", text: $port).keyboardType(.numbersAndPunctuation).textInputAutocapitalization(.never)
            Button("Open") { openPort() }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text("The port of a web page served on \(files.host.name).")
        }
        .alert("That isn’t a port", isPresented: $badPort) {
            Button("OK", role: .cancel) {}
        } message: {
            Text("Enter a number from 1 to 65535, such as 5173.")
        }
    }

    private func load() async {
        await files.load(folder)
        if isRoot { await files.loadServers() }
    }

    private func openPort() {
        if let (number, page) = FilesText.port(port) {
            open(.server(port: number, path: page))
        } else {
            badPort = true
        }
    }

    @ViewBuilder private var servers: some View {
        if files.host.hasServers {
            ForEach(files.servers, id: \.port) { server in
                FilesRow(
                    symbol: "globe", tint: Theme.link, title: "localhost:\(String(server.port))",
                    detail: "\(server.process) · running on \(files.host.name)"
                ) { open(.server(port: server.port, path: "")) }
            }
            FilesRow(symbol: "network", title: "Open a port…", chevron: false) {
                port = ""
                askingPort = true
            }
        }
    }

    @ViewBuilder private var results: some View {
        if let failure = files.searchFailure {
            note(failure)
        } else if let found = files.found {
            if found.entries.isEmpty {
                note("No file’s name matches “\(files.trimmedQuery)”.")
            }
            ForEach(found.entries, id: \.path) { entry in
                EntryRow(entry: entry, showFolder: true, open: open)
            }
        } else {
            loading
        }
    }

    @ViewBuilder private func listing(_ listing: FilesModel.Listing?, failure: String?, empty: String) -> some View {
        if let failure {
            note(failure)
        }
        if let listing {
            if listing.entries.isEmpty {
                note(empty)
            }
            ForEach(listing.entries, id: \.path) { entry in
                EntryRow(entry: entry, open: open)
            }
            if listing.more {
                note("There are more files here. Search to find them.")
            }
        } else if failure == nil {
            loading
        }
    }

    private var loading: some View {
        ProgressView().frame(maxWidth: .infinity).padding(.top, 40)
    }

    private func note(_ text: String) -> some View {
        Text(text)
            .font(.footnote)
            .foregroundStyle(Theme.muted)
            .padding(.horizontal, 16)
            .padding(.vertical, 14)
    }
}

private struct SearchField: View {
    @Binding var text: String

    var body: some View {
        HStack(spacing: 8) {
            Image(systemName: "magnifyingglass").foregroundStyle(Theme.muted).accessibilityHidden(true)
            TextField("Search files", text: $text)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .submitLabel(.search)
            if !text.isEmpty {
                Button {
                    text = ""
                } label: {
                    Image(systemName: "xmark.circle.fill")
                        .foregroundStyle(Theme.faint)
                        .frame(width: 44, height: 40)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Clear")
            }
        }
        .padding(.leading, 12)
        .padding(.trailing, text.isEmpty ? 12 : 0)
        .frame(minHeight: 40)
        .background(Theme.field, in: RoundedRectangle(cornerRadius: 11))
    }
}

/// A file or folder.
private struct EntryRow: View {
    let entry: FileEntry
    /// A search says where each file is.
    var showFolder = false
    let open: (FilesRoute) -> Void

    var body: some View {
        let folder = FileRef.folder(entry.path)
        FilesRow(
            symbol: FilesText.symbol(entry), title: entry.name,
            detail: entry.dir ? FilesText.changed(entry.changed) : showFolder && !folder.isEmpty ? folder : nil,
            badge: FilesText.badge(entry)
        ) {
            open(entry.dir ? .folder(entry.path) : .file(FileRef(path: entry.path)))
        }
    }
}

private struct FilesRow: View {
    let symbol: String
    var tint = Theme.muted
    let title: String
    var detail: String?
    var badge: String?
    var chevron = true
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            HStack(spacing: 12) {
                Image(systemName: symbol)
                    .font(.body)
                    .foregroundStyle(tint)
                    .frame(width: 24)
                    .accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 1) {
                    Text(title).font(.callout).foregroundStyle(Theme.foreground).lineLimit(1).truncationMode(.middle)
                    if let detail {
                        Text(detail).font(.caption).foregroundStyle(Theme.muted).lineLimit(1).truncationMode(.head)
                    }
                }
                Spacer(minLength: 0)
                if let badge {
                    Text(badge).font(.caption.weight(.semibold)).foregroundStyle(Theme.accentText)
                }
                if chevron {
                    Image(systemName: "chevron.right")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(Theme.faint)
                        .accessibilityHidden(true)
                }
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 6)
            .frame(minHeight: 50)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .overlay(alignment: .bottom) { Divider().overlay(Theme.border) }
    }
}
