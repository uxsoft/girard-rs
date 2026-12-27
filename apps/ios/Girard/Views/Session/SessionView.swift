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
    @State private var controls: SessionControls
    @State private var anchor: UInt32?
    @State private var showingTicket: String?
    @State private var changes: ChangesModel
    /// The changes, or one edit, shown over the chat.
    @State private var showingDiff: DiffModel?
    @State private var showingTasks = false
    @State private var files: FilesPlace?

    init(host: HostModel, sessionId: String) {
        self.init(model: TranscriptModel(host: host, sessionId: sessionId))
    }

    init(model: TranscriptModel) {
        _model = State(initialValue: model)
        _controls = State(initialValue: SessionControls(host: model.host, sessionId: model.sessionId))
        _changes = State(initialValue: ChangesModel(host: model.host, sessionId: model.sessionId))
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
                    TranscriptRowView(row: row, transcript: model) { ix, files in
                        showingDiff = DiffModel(host: model.host, sessionId: model.sessionId, ix: ix, paths: files)
                    }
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
            VStack(spacing: 0) {
                ChangesStrip(changes: changes) { showingDiff = DiffModel(changes: changes) }
                Composer(model: model)
            }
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
            if let tasks = model.summary?.tasks {
                ToolbarItem(placement: .topBarTrailing) {
                    TasksButton(progress: tasks) { showingTasks = true }
                }
            }
            if model.host.hasFiles {
                ToolbarItem(placement: .topBarTrailing) {
                    Button {
                        files = FilesPlace()
                    } label: {
                        Image(systemName: "folder").frame(width: 44, height: 44).contentShape(Rectangle())
                    }
                    .accessibilityLabel("Files")
                }
            }
            ToolbarItem(placement: .topBarTrailing) {
                Menu {
                    SessionControlsMenu(controls: controls)
                    if let ticketId = model.summary?.ticketId {
                        Button("Ticket details", systemImage: "doc.text") { showingTicket = ticketId }
                    }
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
        .task(id: model.host.hasWork) {
            if model.host.hasWork {
                await changes.open()
            }
        }
        .opensFiles(of: model.sessionId, on: model.host, changes: changes, place: $files)
        .sheet(item: $showingDiff) { ChangesSheet(model: $0) }
        .sheet(isPresented: $showingTasks) {
            TasksSheet(model: TasksModel(host: model.host, sessionId: model.sessionId))
        }
        .task(id: "\(model.summary?.model ?? "")|\(model.summary?.mode ?? "")|\(model.host.generation)") {
            await controls.load()
        }
        .sheet(item: Binding(get: { showingTicket.map(TicketSheetId.init) }, set: { showingTicket = $0?.id })) { ticket in
            NavigationStack {
                TicketDetailView(host: model.host, ticketId: ticket.id)
                    .toolbar {
                        ToolbarItem(placement: .cancellationAction) {
                            Button("Close") { showingTicket = nil }
                        }
                    }
            }
            .presentationBackground(Theme.surface)
        }
        .onDisappear {
            let model = model
            changes.close()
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
        if let model = session.model, !model.isEmpty {
            parts.append(model)
        }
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
                if !model.photos.isEmpty {
                    PickedPhotosRow(photos: $model.photos)
                }
                HStack(alignment: .bottom, spacing: 4) {
                    AddPhotoButton(remaining: PhotoPrep.maxImages - model.photos.count) { photo in
                        if model.canAddPhoto {
                            model.photos.append(photo)
                        }
                    } label: {
                        Image(systemName: "camera")
                            .font(.system(size: 17))
                            .foregroundStyle(model.canAddPhoto ? Theme.foreground : Theme.muted)
                            .frame(width: 40, height: 40)
                            .frame(width: 44, height: 44)
                    }
                    .accessibilityLabel("Add a picture")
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

private struct TicketSheetId: Identifiable {
    let id: String
}

/// The ⋯ menu's Model and Mode sections: the session's choices, each
/// checked, disabled with the reason when the computer keeps them fixed.
struct SessionControlsMenu: View {
    let controls: SessionControls

    var body: some View {
        if let options = controls.options {
            if !options.models.isEmpty {
                Section("Model") {
                    if let locked = options.modelLocked {
                        Text(locked)
                    }
                    Menu(currentModel(options), systemImage: "cpu") {
                        ForEach(controls.providers, id: \.name) { provider in
                            Section(provider.name) {
                                ForEach(provider.models, id: \.self) { model in
                                    Button {
                                        Task { await controls.choose(model: model.ref) }
                                    } label: {
                                        if options.model == model.ref {
                                            Label(model.name, systemImage: "checkmark")
                                        } else {
                                            Text(model.name)
                                        }
                                    }
                                }
                            }
                        }
                    }
                    .disabled(options.modelLocked != nil || !controls.canChange)
                }
            }
            if !options.modes.isEmpty {
                Section("Mode") {
                    if let locked = options.modeLocked {
                        Text(locked)
                    }
                    ForEach(options.modes, id: \.self) { mode in
                        Button {
                            Task { await controls.choose(mode: mode.id) }
                        } label: {
                            if options.mode == mode.id {
                                Label(mode.label, systemImage: "checkmark")
                            } else {
                                Text(mode.label)
                            }
                            if !mode.description.isEmpty {
                                Text(mode.description)
                            }
                        }
                        .disabled(options.modeLocked != nil || !controls.canChange)
                    }
                }
            }
        } else if let error = controls.error {
            Text(error)
        }
    }

    private func currentModel(_ options: SessionOptions) -> String {
        guard let current = options.model else { return "Default model" }
        return options.models.first { $0.ref == current }?.name ?? current.id
    }
}
