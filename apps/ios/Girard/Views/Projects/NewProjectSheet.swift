import GirardKit
import SwiftUI

/// A new project, empty or cloned from GitHub, on one of the computers.
struct NewProjectSheet: View {
    @Environment(AppModel.self) private var app
    @Environment(\.dismiss) private var dismiss
    @State private var model: NewProjectModel
    /// Opens the finished project.
    let open: (ProjectRef) -> Void

    init(host: HostModel, way: NewProjectModel.Way = .create, open: @escaping (ProjectRef) -> Void) {
        let model = NewProjectModel(host: host)
        model.way = way
        _model = State(initialValue: model)
        self.open = open
    }

    var body: some View {
        NavigationStack {
            Group {
                if let job = model.job {
                    ProjectJobView(model: model, job: job) { finish($0) }
                } else if model.options != nil {
                    form
                } else if let error = model.loadError {
                    ContentUnavailableView {
                        Label("Couldn’t load", systemImage: "exclamationmark.triangle")
                    } description: {
                        Text(error)
                    } actions: {
                        Button("Try again") { Task { await model.open() } }
                    }
                } else {
                    ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity)
                }
            }
            .background(Theme.surface)
            .navigationTitle("New project")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button(model.isRunning ? "Hide" : "Close") { dismiss() }
                }
                if model.job == nil && model.options != nil && model.way == .create {
                    ToolbarItem(placement: .confirmationAction) {
                        if model.starting {
                            ProgressView()
                        } else {
                            Button("Create") { Task { await model.create() } }
                                .fontWeight(.semibold)
                                .disabled(!model.canCreate)
                        }
                    }
                }
            }
        }
        .presentationBackground(Theme.surface)
        .task(id: model.host.id) { await model.open() }
        .onDisappear { model.close() }
        .onChange(of: model.job) { _, job in
            // With nothing to say about it, straight to the project.
            if case .done(let projectId, nil)? = job?.state {
                finish(projectId)
            }
        }
    }

    private func finish(_ projectId: String) {
        dismiss()
        open(ProjectRef(hostId: model.host.id, projectId: projectId))
    }

    private var form: some View {
        @Bindable var model = model
        return Form {
            Section {
                if app.hub.projectHosts.count > 1 {
                    Picker("Computer", selection: computer) {
                        ForEach(app.hub.projectHosts) { host in
                            Text(host.name).tag(host.id)
                        }
                    }
                }
                Picker("Start from", selection: $model.way) {
                    Text("New").tag(NewProjectModel.Way.create)
                    Text("Clone from GitHub").tag(NewProjectModel.Way.clone)
                }
                .pickerStyle(.segmented)
                .listRowSeparator(.hidden)
            }
            switch model.way {
            case .create: create
            case .clone: clone
            }
            if let failure = model.failure {
                Section {
                    Label(failure, systemImage: "exclamationmark.triangle")
                        .font(.footnote)
                        .foregroundStyle(Theme.danger)
                }
            }
        }
        .scrollContentBackground(.hidden)
        .task(id: search) {
            if model.way == .clone {
                await model.findRepos()
            }
        }
    }

    /// Changes when the repositories have to be looked up again.
    private var search: [String] {
        [model.host.id.rawValue, model.way == .clone ? "clone" : "", model.account ?? "", model.query]
    }

    /// Another computer starts over: its folders and accounts are its own.
    private var computer: Binding<HostId> {
        Binding(
            get: { model.host.id },
            set: { id in
                guard id != model.host.id, let host = app.hub.host(id) else { return }
                model.close()
                let next = NewProjectModel(host: host)
                next.way = model.way
                next.name = model.name
                model = next
            })
    }

    // MARK: New

    @ViewBuilder private var create: some View {
        @Bindable var model = model
        let options = model.options
        Section {
            TextField("Name", text: $model.name)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .accessibilityIdentifier("project-name")
        } footer: {
            Text("A folder in \(options?.folder ?? "") on \(model.host.name). Letters, digits, dots, dashes and underscores.")
        }
        Section {
            Toggle("GitHub repository", isOn: $model.github)
                .tint(Theme.accent)
                .disabled(options?.owners.isEmpty != false)
            if model.github {
                Picker("Owner", selection: $model.owner) {
                    ForEach(options?.owners ?? []) { owner in
                        Text(owner.label).tag(Optional(owner.id))
                    }
                }
                Toggle("Private", isOn: $model.isPrivate).tint(Theme.accent)
            }
        } footer: {
            if let notice = options?.notice {
                Text(notice)
            }
        }
    }

    // MARK: Clone

    @ViewBuilder private var clone: some View {
        @Bindable var model = model
        let accounts = model.options?.accounts ?? []
        if accounts.isEmpty {
            Section {
                Text(model.options?.notice ?? "No GitHub account is connected on \(model.host.name).")
                    .foregroundStyle(Theme.muted)
            }
        } else {
            Section {
                if accounts.count > 1 {
                    Picker("Account", selection: Binding(get: { model.account }, set: { if let to = $0 { model.pick(account: to) } })) {
                        ForEach(accounts, id: \.self) { Text($0).tag(Optional($0)) }
                    }
                }
                TextField("Search repositories", text: $model.query)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .submitLabel(.search)
            }
            Section {
                if let error = model.repoError {
                    Text(error).font(.footnote).foregroundStyle(Theme.danger)
                } else if let repos = model.repos {
                    ForEach(repos) { repo in
                        Button {
                            Task { await model.clone(repo) }
                        } label: {
                            RepoRow(repo: repo)
                        }
                        .buttonStyle(.plain)
                        .disabled(model.starting)
                    }
                    if repos.isEmpty {
                        Text("No repositories match").foregroundStyle(Theme.muted)
                    }
                } else {
                    ProgressView().frame(maxWidth: .infinity)
                }
            } footer: {
                Text(
                    model.more
                        ? "Search to see more. Cloned into \(model.options?.folder ?? "") on \(model.host.name)."
                        : "Cloned into \(model.options?.folder ?? "") on \(model.host.name).")
            }
        }
    }
}

struct RepoRow: View {
    let repo: RepoSummary

    var body: some View {
        HStack(spacing: 10) {
            VStack(alignment: .leading, spacing: 1) {
                Text(repo.name).font(.body).foregroundStyle(Theme.foreground)
                if let description = repo.description, !description.isEmpty {
                    Text(description).font(.caption).foregroundStyle(Theme.muted).lineLimit(1)
                }
            }
            Spacer(minLength: 4)
            if repo.private {
                Image(systemName: "lock").font(.footnote).foregroundStyle(Theme.muted).accessibilityLabel("Private")
            }
            if let pushed = repo.pushedAt {
                Text(Format.age(sinceMs: pushed, now: Date())).font(.footnote).foregroundStyle(Theme.muted)
            }
        }
        .frame(minHeight: 44)
        .contentShape(Rectangle())
        .accessibilityElement(children: .combine)
        .accessibilityHint("Clones it")
    }
}

/// A project on its way: what it's doing, or how it ended.
struct ProjectJobView: View {
    let model: NewProjectModel
    let job: ProjectJob
    let open: (String) -> Void

    var body: some View {
        VStack(spacing: 14) {
            Spacer()
            switch job.state {
            case .running(let step):
                Spinner(size: 36)
                title(job.name)
                Text(step)
                    .font(.monoSmall)
                    .foregroundStyle(Theme.muted)
                    .lineLimit(2)
                    .multilineTextAlignment(.center)
                    .accessibilityIdentifier("project-step")
                Text("It goes on if you close this.").font(.footnote).foregroundStyle(Theme.muted)
                if let failure = model.failure {
                    Text(failure).font(.footnote).foregroundStyle(Theme.danger)
                }
                Spacer()
                Button(model.cancelling ? "Cancelling…" : "Cancel") { Task { await model.cancel() } }
                    .buttonStyle(SecondaryButtonStyle())
                    .disabled(model.cancelling)
            case .failed(let message):
                symbol("exclamationmark.triangle", Theme.danger)
                title("\(job.name) wasn’t created")
                detail(message)
                Spacer()
                Button("Back") { model.again() }.buttonStyle(PrimaryButtonStyle())
            case .done(let projectId, let warning):
                symbol("checkmark.circle", Theme.success)
                title("\(job.name) is ready")
                if let warning {
                    detail(warning)
                }
                Spacer()
                Button("Open the project") { open(projectId) }.buttonStyle(PrimaryButtonStyle())
            case .unknown:
                Spinner(size: 36)
                title(job.name)
                Spacer()
            }
        }
        .padding(24)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private func symbol(_ name: String, _ color: Color) -> some View {
        Image(systemName: name).font(.system(size: 40)).foregroundStyle(color).accessibilityHidden(true)
    }

    private func title(_ text: String) -> some View {
        Text(text).font(.title3.weight(.semibold)).foregroundStyle(Theme.foreground).multilineTextAlignment(.center)
    }

    private func detail(_ text: String) -> some View {
        ScrollView {
            Text(text)
                .font(.subheadline)
                .foregroundStyle(Theme.muted)
                .multilineTextAlignment(.center)
                .textSelection(.enabled)
        }
        .frame(maxHeight: 220)
        .scrollBounceBehavior(.basedOnSize)
    }
}
