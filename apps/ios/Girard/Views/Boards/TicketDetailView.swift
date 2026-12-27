import GirardKit
import SwiftUI
import UIKit

/// A ticket on a computer, as navigation carries it.
struct TicketRef: Hashable {
    var hostId: HostId
    var ticketId: String
}

/// Resolves a ticket reference to its screen.
struct TicketDestination: View {
    let ref: TicketRef
    @Environment(AppModel.self) private var app

    var body: some View {
        if let host = app.hub.host(ref.hostId) {
            TicketDetailView(host: host, ticketId: ref.ticketId)
        } else {
            ContentUnavailableView("This computer was removed", systemImage: "desktopcomputer")
        }
    }
}

/// A ticket's details: title, column, description and pictures, with
/// Edit, Move and Delete for a device with full control.
struct TicketDetailView: View {
    @State private var model: TicketDetailModel
    @State private var editing = false
    @State private var moving = false
    @State private var confirmingDelete = false
    @State private var viewing: ViewedPicture?
    @State private var failure: String?
    @Environment(\.dismiss) private var dismiss

    init(host: HostModel, ticketId: String) {
        _model = State(initialValue: TicketDetailModel(host: host, ticketId: ticketId))
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                if let detail = model.detail {
                    header(detail)
                    description(detail)
                    if !detail.attachments.isEmpty {
                        attachments(detail)
                    }
                    if model.host.canWrite {
                        actions(detail)
                    }
                } else if model.deleted {
                    ContentUnavailableView("Ticket deleted", systemImage: "trash")
                } else if let error = model.loadError {
                    Banner(systemName: "exclamationmark.triangle", text: error, tint: Theme.warning)
                } else {
                    ProgressView().frame(maxWidth: .infinity).padding(.top, 40)
                }
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 14)
        }
        .background(Theme.surface)
        .refreshable { await model.load() }
        .navigationTitle("Ticket")
        .navigationBarTitleDisplayMode(.inline)
        .toolbarBackground(Theme.bar, for: .navigationBar)
        .toolbar {
            if model.canEdit {
                ToolbarItem(placement: .topBarTrailing) {
                    Button("Edit") { editing = true }
                }
            }
        }
        .task { await model.open() }
        .onDisappear { model.close() }
        .onChange(of: model.deleted) { _, deleted in
            if deleted {
                dismiss()
            }
        }
        .sheet(isPresented: $editing) {
            if let detail = model.detail {
                TicketEditorSheet(
                    kind: .edit(attachments: detail.attachments, pictures: model.pictures),
                    draft: TicketDraft(editing: detail), projectName: model.host.project(detail.ticket.projectId)?.name,
                    setup: TicketSetupModel(
                        host: model.host, projectId: detail.ticket.projectId, ticketId: detail.ticket.id)
                ) { draft in
                    await model.save(draft)
                }
            }
        }
        .confirmationDialog(
            Text("Move “\(model.ticket?.title ?? "")” to"), isPresented: $moving, titleVisibility: .visible
        ) {
            if let ticket = model.ticket {
                let board = self.board
                ForEach(board.moves(for: ticket)) { option in
                    Button(option.label, role: option.destructive ? .destructive : nil) {
                        Task {
                            if let message = await board.move(ticket, to: option.stage) {
                                failure = message
                            }
                            await model.load()
                        }
                    }
                }
            }
        }
        .confirmationDialog(
            "Delete this ticket?", isPresented: $confirmingDelete, titleVisibility: .visible
        ) {
            Button("Delete ticket", role: .destructive) {
                Task {
                    if let message = await model.delete() {
                        failure = message
                    }
                }
            }
        } message: {
            Text(deleteWarning)
        }
        .alert("Couldn't do that", isPresented: Binding(get: { failure != nil }, set: { if !$0 { failure = nil } })) {
            Button("OK", role: .cancel) {}
        } message: {
            Text(failure ?? "")
        }
        .fullScreenCover(item: $viewing) { picture in
            PictureViewer(name: picture.name, data: model.pictures[picture.name])
        }
    }

    /// Moves go through the board's rules.
    private var board: BoardModel {
        BoardModel(host: model.host, projectId: model.ticket?.projectId ?? "")
    }

    private var deleteWarning: String {
        guard let ticket = model.ticket else { return "" }
        var parts = ["It's removed from the board on \(model.host.name)"]
        if ticket.sessionId != nil {
            parts.append("its session is archived")
        }
        if let branch = ticket.branch {
            parts.append("its worktree and branch \(branch) are deleted")
        }
        return parts.joined(separator: ", ") + ". This can't be undone."
    }

    private func header(_ detail: TicketDetail) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                Text(BoardModel.label(detail.ticket.stage))
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(Theme.foreground)
                    .padding(.horizontal, 8)
                    .padding(.vertical, 3)
                    .background(Theme.secondary, in: Capsule())
                if let issue = detail.ticket.issue {
                    Text("#\(issue)").font(.caption).foregroundStyle(Theme.muted)
                }
                if let project = model.host.project(detail.ticket.projectId) {
                    Text(project.name).font(.caption).foregroundStyle(Theme.muted)
                }
                Spacer(minLength: 0)
            }
            Text(detail.ticket.title)
                .font(.title3.weight(.semibold))
                .foregroundStyle(Theme.foreground)
                .accessibilityAddTraits(.isHeader)
            if let agent = detail.ticket.agent {
                Label(agent, systemImage: "bolt")
                    .font(.footnote)
                    .foregroundStyle(Theme.muted)
                    .accessibilityLabel("\(agent) works on it")
            }
            if let error = detail.ticket.error {
                Label(error, systemImage: "exclamationmark.triangle")
                    .font(.footnote)
                    .foregroundStyle(Theme.danger)
            }
        }
        .padding(14)
        .frame(maxWidth: .infinity, alignment: .leading)
        .cardSurface()
    }

    @ViewBuilder private func description(_ detail: TicketDetail) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            FieldLabel(text: "Description")
            if detail.description.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                Text("No description").font(.subheadline).foregroundStyle(Theme.muted)
            } else {
                MarkdownView(detail.description)
            }
        }
    }

    private func attachments(_ detail: TicketDetail) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            FieldLabel(text: "Attachments")
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 8) {
                    ForEach(detail.attachments, id: \.name) { attachment in
                        if attachment.image {
                            Button {
                                viewing = ViewedPicture(name: attachment.name)
                            } label: {
                                PhotoThumb(data: model.pictures[attachment.name], size: 84)
                            }
                            .buttonStyle(.plain)
                            .accessibilityLabel(attachment.name)
                            .task { await model.picture(attachment.name) }
                        } else {
                            FileChip(name: attachment.name)
                        }
                    }
                }
            }
        }
    }

    @ViewBuilder private func actions(_ detail: TicketDetail) -> some View {
        VStack(spacing: 8) {
            if !board.moves(for: detail.ticket).isEmpty {
                Button {
                    moving = true
                } label: {
                    Label("Move to…", systemImage: "arrow.right.square")
                }
                .buttonStyle(SecondaryButtonStyle())
            }
            Button(role: .destructive) {
                confirmingDelete = true
            } label: {
                Label("Delete ticket", systemImage: "trash")
                    .foregroundStyle(model.canDelete ? Theme.danger : Theme.muted)
            }
            .buttonStyle(SecondaryButtonStyle())
            .disabled(!model.canDelete)
            if let block = detail.deleteBlock {
                Text(block)
                    .font(.footnote)
                    .foregroundStyle(Theme.muted)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        .padding(.top, 6)
    }
}

private struct ViewedPicture: Identifiable {
    let name: String
    var id: String { name }
}

/// One picture, full screen.
struct PictureViewer: View {
    let name: String
    let data: Data?
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            Group {
                if let data, let image = UIImage(data: data) {
                    Image(uiImage: image)
                        .resizable()
                        .scaledToFit()
                        .accessibilityLabel(name)
                } else {
                    ProgressView()
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .background(Color.black)
            .navigationTitle(name)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Close") { dismiss() }
                }
            }
        }
    }
}
