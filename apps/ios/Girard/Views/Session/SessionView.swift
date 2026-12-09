import GirardKit
import SwiftUI
import UIKit

/// Resolves a session reference to its screen.
struct SessionDestination: View {
    let ref: SessionRef
    @Environment(AppModel.self) private var app

    var body: some View {
        if let host = app.hub.host(ref.hostId) {
            SessionView(host: host, sessionId: ref.sessionId)
        } else {
            ContentUnavailableView("This computer was removed", systemImage: "desktopcomputer")
        }
    }
}

/// A live transcript with the composer.
struct SessionView: View {
    @Environment(AppModel.self) private var app
    @State private var model: TranscriptModel
    @State private var anchor: UInt32?

    init(host: HostModel, sessionId: String) {
        _model = State(initialValue: TranscriptModel(host: host, sessionId: sessionId))
    }

    init(model: TranscriptModel) {
        _model = State(initialValue: model)
    }

    var body: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 12) {
                if model.hasEarlier {
                    ProgressView()
                        .frame(maxWidth: .infinity)
                        .onAppear { loadEarlier() }
                        .accessibilityLabel("Loading earlier messages")
                }
                ForEach(model.rows) { row in
                    TranscriptRowView(row: row, transcript: model)
                        .id(row.ix)
                }
                if let error = model.error {
                    Banner(systemName: "exclamationmark.triangle", text: error, tint: Theme.warning)
                } else if !model.loaded {
                    ProgressView().frame(maxWidth: .infinity).padding(.top, 40)
                }
                ActivityRow(model: model)
            }
            .scrollTargetLayout()
            .padding(.horizontal, 16)
            .padding(.vertical, 14)
        }
        .scrollPosition(id: $anchor, anchor: .top)
        .defaultScrollAnchor(.bottom)
        .background(Theme.surface)
        .safeAreaInset(edge: .bottom, spacing: 0) {
            Composer(model: model)
        }
        .navigationBarTitleDisplayMode(.inline)
        .toolbarBackground(Theme.bar, for: .navigationBar)
        .toolbar {
            ToolbarItem(placement: .principal) {
                VStack(spacing: 0) {
                    Text(model.summary?.title ?? "Session")
                        .font(.callout.weight(.semibold))
                        .foregroundStyle(Theme.foreground)
                        .lineLimit(1)
                    Text(subtitle)
                        .font(.caption)
                        .foregroundStyle(Theme.muted)
                        .lineLimit(1)
                }
                .accessibilityElement(children: .combine)
                .accessibilityAddTraits(.isHeader)
            }
            ToolbarItem(placement: .topBarTrailing) {
                Menu {
                    Button("Copy title", systemImage: "doc.on.doc") {
                        UIPasteboard.general.string = model.summary?.title
                    }
                } label: {
                    Image(systemName: "ellipsis")
                        .frame(width: 44, height: 44)
                        .contentShape(Rectangle())
                }
                .accessibilityLabel("More")
            }
        }
        .task { await model.open() }
        .onDisappear {
            let model = model
            Task { await model.close() }
        }
    }

    private var subtitle: String {
        guard let session = model.summary else { return model.host.name }
        var parts: [String] = []
        if let project = model.host.project(session.projectId) {
            parts.append(project.name)
        }
        parts.append(Format.kind(session.kind))
        parts.append(Format.harness(session.harness))
        return parts.joined(separator: " · ")
    }

    private func loadEarlier() {
        let first = model.rows.first?.ix
        Task {
            await model.loadEarlier()
            // Keep the row that was on top where it was.
            anchor = first
        }
    }
}

/// What the session is doing at the bottom of the transcript.
struct ActivityRow: View {
    let model: TranscriptModel

    var body: some View {
        if model.isWorking || model.isWaiting {
            TimelineView(.periodic(from: .now, by: 1)) { context in
                HStack(spacing: 8) {
                    StatusMark(kind: model.isWorking ? .working : .needsYou)
                    Text(model.isWorking ? "Working" : "Waiting for you")
                        .font(.footnote)
                        .foregroundStyle(Theme.foreground)
                    if let since = model.workingSince, model.isWorking {
                        Text(Format.elapsed(context.date.timeIntervalSince(since)))
                            .font(.monoSmall)
                            .foregroundStyle(Theme.muted)
                            .accessibilityLabel(
                                Duration.seconds(context.date.timeIntervalSince(since)).formatted(
                                    .units(allowed: [.hours, .minutes, .seconds], width: .wide)))
                    }
                }
                .accessibilityElement(children: .combine)
            }
        }
    }
}

/// "Steer or reply…", Stop and Send; a note instead for a device that only watches.
struct Composer: View {
    @Bindable var model: TranscriptModel
    @FocusState private var focused: Bool

    var body: some View {
        VStack(spacing: 6) {
            if let error = model.sendError {
                Text(error)
                    .font(.footnote)
                    .foregroundStyle(Theme.danger)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            if model.canWrite {
                HStack(alignment: .bottom, spacing: 4) {
                    TextField("Steer or reply…", text: $model.draft, axis: .vertical)
                        .lineLimit(1...5)
                        .font(.body)
                        .focused($focused)
                        .padding(.horizontal, 14)
                        .padding(.vertical, 9)
                        .frame(minHeight: 40)
                        .background(Theme.card, in: RoundedRectangle(cornerRadius: 20))
                        .overlay(RoundedRectangle(cornerRadius: 20).strokeBorder(Theme.border))
                        .accessibilityLabel("Message")
                    if model.isWorking {
                        Button {
                            Task { await model.stop() }
                        } label: {
                            RoundedRectangle(cornerRadius: 3)
                                .fill(Theme.foreground)
                                .frame(width: 12, height: 12)
                                .frame(width: 40, height: 40)
                                .background(Theme.secondary, in: Circle())
                                .frame(width: 44, height: 44)
                        }
                        .accessibilityLabel("Stop")
                    }
                    Button {
                        Task { await model.send() }
                    } label: {
                        Image(systemName: "arrow.up")
                            .font(.system(size: 17, weight: .bold))
                            .foregroundStyle(Theme.onAccent)
                            .frame(width: 40, height: 40)
                            .background(model.canSend ? Theme.accent : Theme.secondary, in: Circle())
                            .frame(width: 44, height: 44)
                    }
                    .disabled(!model.canSend)
                    .accessibilityLabel("Send")
                }
            } else {
                Label("This iPhone can only watch \(model.host.name).", systemImage: "eye")
                    .font(.footnote)
                    .foregroundStyle(Theme.muted)
                    .frame(maxWidth: .infinity, minHeight: 44)
            }
        }
        .padding(.horizontal, 12)
        .padding(.top, 8)
        .padding(.bottom, 8)
        .background(Theme.bar)
        .overlay(alignment: .top) { Divider().overlay(Theme.border) }
    }
}
