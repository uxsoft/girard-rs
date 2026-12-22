import GirardKit
import SwiftUI

/// A new ticket, or the changes to one that hasn't started: title,
/// description, pictures and, for a new one, Backlog or To Do.
struct TicketEditorSheet: View {
    enum Kind {
        case create
        /// Editing a ticket with these attachments, its pictures as fetched.
        case edit(attachments: [AttachmentInfo], pictures: [String: Data])
    }

    let kind: Kind
    let projectName: String?
    /// Sends the draft; returns why it didn't go through.
    let submit: @MainActor (TicketDraft) async -> String?
    @State private var draft: TicketDraft
    @State private var sending = false
    @State private var failure: String?
    @FocusState private var titleFocused: Bool
    @Environment(\.dismiss) private var dismiss

    init(kind: Kind, draft: TicketDraft, projectName: String?, submit: @escaping @MainActor (TicketDraft) async -> String?) {
        self.kind = kind
        self.projectName = projectName
        self.submit = submit
        _draft = State(initialValue: draft)
    }

    private var isCreate: Bool {
        if case .create = kind { return true }
        return false
    }

    private var kept: [AttachmentInfo] {
        guard case .edit(let attachments, _) = kind else { return [] }
        return attachments.filter { !draft.removed.contains($0.name) }
    }

    private var remaining: Int { draft.room(kept: kept.count) }

    private var photoLabel: String {
        if remaining > 0 { return "Add a picture" }
        return kept.count + draft.photos.count >= TicketDraft.maxAttachments
            ? "A ticket carries up to \(TicketDraft.maxAttachments) files"
            : "Up to \(PhotoPrep.maxImages) at a time"
    }

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    TextField("Title", text: $draft.title, axis: .vertical)
                        .font(.body.weight(.semibold))
                        .lineLimit(1...3)
                        .focused($titleFocused)
                        .accessibilityLabel("Title")
                    TextField("Description — what should the agent do?", text: $draft.description, axis: .vertical)
                        .lineLimit(4...12)
                        .accessibilityLabel("Description")
                } footer: {
                    Text("Markdown works in the description.")
                }
                Section("Pictures") {
                    if !kept.isEmpty || !draft.photos.isEmpty {
                        ScrollView(.horizontal, showsIndicators: false) {
                            HStack(spacing: 6) {
                                ForEach(kept, id: \.name) { attachment in
                                    if attachment.image {
                                        PhotoThumb(data: existingData(attachment.name)) {
                                            draft.removed.insert(attachment.name)
                                        }
                                    } else {
                                        FileChip(name: attachment.name) { draft.removed.insert(attachment.name) }
                                    }
                                }
                                ForEach(draft.photos) { photo in
                                    PhotoThumb(data: photo.upload.data) {
                                        draft.photos.removeAll { $0.id == photo.id }
                                    }
                                }
                            }
                        }
                    }
                    AddPhotoButton(remaining: remaining) { photo in
                        if remaining > 0 {
                            draft.photos.append(photo)
                        }
                    } label: {
                        Label(photoLabel, systemImage: "photo.badge.plus")
                    }
                }
                if isCreate {
                    Section {
                        Picker("Column", selection: $draft.stage) {
                            ForEach(TicketDraft.stages, id: \.self) { stage in
                                Text(BoardModel.label(stage)).tag(stage)
                            }
                        }
                        .pickerStyle(.segmented)
                        .listRowBackground(Color.clear)
                        .listRowInsets(EdgeInsets())
                    } header: {
                        Text("Add to")
                    } footer: {
                        Text(
                            draft.stage == .todo
                                ? "In To Do it starts as soon as there's room."
                                : "It waits in Backlog until you move it.")
                    }
                }
                if let failure {
                    Section {
                        Label(failure, systemImage: "exclamationmark.triangle")
                            .font(.footnote)
                            .foregroundStyle(Theme.danger)
                    }
                }
            }
            .scrollContentBackground(.hidden)
            .background(Theme.surface)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
                ToolbarItem(placement: .principal) {
                    VStack(spacing: 0) {
                        Text(isCreate ? "New ticket" : "Edit ticket").font(.callout.weight(.semibold))
                        if let projectName {
                            Text(projectName).font(.caption).foregroundStyle(Theme.muted)
                        }
                    }
                    .accessibilityElement(children: .combine)
                }
                ToolbarItem(placement: .confirmationAction) {
                    if sending {
                        ProgressView()
                    } else {
                        Button(isCreate ? "Add" : "Save") { send() }
                            .fontWeight(.semibold)
                            .disabled(!draft.isValid)
                    }
                }
            }
            .interactiveDismissDisabled(sending)
            .onAppear {
                if isCreate {
                    titleFocused = true
                }
            }
        }
        .presentationBackground(Theme.surface)
    }

    private func existingData(_ name: String) -> Data? {
        guard case .edit(_, let pictures) = kind else { return nil }
        return pictures[name]
    }

    private func send() {
        sending = true
        failure = nil
        Task {
            let error = await submit(draft)
            sending = false
            if let error {
                failure = error
            } else {
                dismiss()
            }
        }
    }
}

/// An attachment that isn't a picture.
struct FileChip: View {
    let name: String
    var remove: (() -> Void)?

    var body: some View {
        HStack(spacing: 4) {
            Image(systemName: "doc").accessibilityHidden(true)
            Text(name).lineLimit(1)
            if let remove {
                Button(action: remove) {
                    Image(systemName: "xmark").font(.caption2.weight(.bold))
                        .frame(width: 28, height: 28)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Remove \(name)")
            }
        }
        .font(.footnote)
        .foregroundStyle(Theme.foreground)
        .padding(.leading, 10)
        .padding(.trailing, remove == nil ? 10 : 2)
        .frame(height: 32)
        .background(Theme.secondary, in: Capsule())
    }
}
