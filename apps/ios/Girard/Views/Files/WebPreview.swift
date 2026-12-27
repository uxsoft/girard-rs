import SwiftUI
import UIKit
import WebKit

/// A web page in WebKit, keeping nothing afterwards. A page of the
/// session's folder gets its files over the encrypted connection; one of a
/// local server comes from this phone's own port.
struct WebPreview: UIViewRepresentable {
    enum Source: Equatable {
        case file(String)
        case server(URL)

        var url: URL {
            switch self {
            case .file(let path): PageAddress.url(path)
            case .server(let url): url
            }
        }
    }

    let source: Source
    /// Loads the page again when it changes.
    let version: Int
    /// Reads a file of the session's folder.
    var read: @MainActor (String) async throws -> RemoteFile = { _ in throw URLError(.unsupportedURL) }
    /// Shows another file of the folder that a link leads to.
    var openFile: @MainActor (String) -> Void = { _ in }

    func makeCoordinator() -> Coordinator { Coordinator() }

    func makeUIView(context: Context) -> WKWebView {
        let configuration = WKWebViewConfiguration()
        configuration.websiteDataStore = .nonPersistent()
        configuration.setURLSchemeHandler(context.coordinator, forURLScheme: PageAddress.scheme)
        configuration.preferences.javaScriptCanOpenWindowsAutomatically = false
        let view = WKWebView(frame: .zero, configuration: configuration)
        view.navigationDelegate = context.coordinator
        view.allowsBackForwardNavigationGestures = false
        view.isOpaque = true
        return view
    }

    func updateUIView(_ view: WKWebView, context: Context) {
        let coordinator = context.coordinator
        coordinator.preview = self
        if coordinator.shown != source {
            coordinator.shown = source
            coordinator.version = version
            view.load(URLRequest(url: source.url))
        } else if coordinator.version != version {
            coordinator.version = version
            // Keeps the scroll position; a page that never loaded has none.
            if view.url == nil {
                view.load(URLRequest(url: source.url))
            } else {
                view.reload()
            }
        }
    }

    static func dismantleUIView(_ view: WKWebView, coordinator: Coordinator) {
        view.stopLoading()
        coordinator.cancel()
    }

    @MainActor final class Coordinator: NSObject, WKNavigationDelegate, WKURLSchemeHandler {
        var preview: WebPreview?
        var shown: Source?
        var version = 0
        private var requests: [ObjectIdentifier: Task<Void, Never>] = [:]

        func cancel() {
            for task in requests.values {
                task.cancel()
            }
            requests = [:]
        }

        // MARK: Files

        func webView(_ webView: WKWebView, start task: any WKURLSchemeTask) {
            let id = ObjectIdentifier(task)
            requests[id] = Task {
                let answer = await self.answer(task.request.url)
                // WebKit stopped asking.
                guard !Task.isCancelled, requests.removeValue(forKey: id) != nil else { return }
                guard let (response, data) = answer else {
                    task.didFailWithError(URLError(.cannotDecodeRawData))
                    return
                }
                task.didReceive(response)
                task.didReceive(data)
                task.didFinish()
            }
        }

        func webView(_ webView: WKWebView, stop task: any WKURLSchemeTask) {
            requests.removeValue(forKey: ObjectIdentifier(task))?.cancel()
        }

        private func answer(_ url: URL?) async -> (URLResponse, Data)? {
            guard let url, let read = preview?.read else { return nil }
            var status = 200
            var file = RemoteFile(path: "", mime: "text/plain", data: Data())
            do {
                guard let path = PageAddress.path(url) else { throw URLError(.badURL) }
                file = try await read(path)
            } catch {
                status = 404
                file.data = Data("This file isn’t there.".utf8)
            }
            return HTTPURLResponse(
                url: url, statusCode: status, httpVersion: "HTTP/1.1", headerFields: PageAddress.headers(for: file)
            ).map { ($0, file.data) }
        }

        // MARK: Links

        func webView(
            _ webView: WKWebView, decidePolicyFor action: WKNavigationAction
        ) async -> WKNavigationActionPolicy {
            guard let url = action.request.url, let source = preview?.source else { return .cancel }
            // Frames inside the page are its own business.
            if let frame = action.targetFrame, !frame.isMainFrame { return .allow }
            let tapped = action.navigationType == .linkActivated
            switch source {
            case .file(let shown):
                if let path = PageAddress.path(url) {
                    if path == shown { return action.targetFrame == nil ? .cancel : .allow }
                    if tapped { preview?.openFile(path) }
                    return .cancel
                }
            case .server(let page):
                // Its other pages, and those of its neighbours.
                if url.scheme == "http", url.host == page.host { return .allow }
            }
            if url.absoluteString == "about:blank" { return .allow }
            // Only a tap leaves for another app, and only for the web.
            if tapped, ["http", "https", "mailto"].contains(url.scheme?.lowercased()) {
                await UIApplication.shared.open(url)
            }
            return .cancel
        }
    }
}

/// A page of a server on the computer. The port here is open only while it
/// is on screen.
struct ServerPreview: View {
    @State private var model: ServerModel
    private let close: () -> Void
    @Environment(\.scenePhase) private var phase

    init(files: FilesModel, port: UInt16, path: String, close: @escaping () -> Void) {
        _model = State(
            initialValue: ServerModel(
                host: files.host, sessionId: files.sessionId, port: port, path: path, others: files.servers.map(\.port)))
        self.close = close
    }

    var body: some View {
        VStack(spacing: 0) {
            FilesHeader(title: "localhost:\(String(model.port))", subtitle: model.host.name, close: close) {
                Button {
                    Task { await model.reload() }
                } label: {
                    Image(systemName: "arrow.clockwise")
                        .font(.body)
                        .foregroundStyle(Theme.foreground)
                        .frame(width: 44, height: 44)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Reload")
            }
            Divider().overlay(Theme.border)
            switch model.state {
            case .opening:
                ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity)
            case .open(let url):
                WebPreview(source: .server(url), version: model.reloads).ignoresSafeArea(edges: .bottom)
            case .failed(let reason):
                ContentUnavailableView {
                    Label("Can’t open the page", systemImage: "network.slash")
                } description: {
                    Text(reason)
                } actions: {
                    Button("Try again") { Task { await model.start() } }
                }
            }
        }
        .frame(maxHeight: .infinity, alignment: .top)
        .background(Theme.surface)
        // Again when the app is back in front, or the computer is.
        .task(id: Reach(away: phase == .background, connected: model.host.status.isConnected)) {
            if phase == .background {
                model.stop()
            } else if model.host.status.isConnected {
                await model.start()
            }
        }
        .onDisappear { model.stop() }
    }

    private struct Reach: Equatable {
        let away: Bool
        let connected: Bool
    }
}
