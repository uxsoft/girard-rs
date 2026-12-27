import GirardKit
import SwiftUI

/// A project on a computer; `projectId` nil is the sessions outside any.
struct ProjectRef: Hashable {
    var hostId: HostId
    var projectId: String?
}

/// Every project on every computer.
struct ProjectsView: View {
    @Environment(AppModel.self) private var app
    @State private var path = NavigationPath()
    /// The computer the New project sheet starts on.
    @State private var creatingOn: HostModel?

    var body: some View {
        NavigationStack(path: $path) {
            List {
                OfflineBanners()
                    .listRowBackground(Color.clear)
                    .listRowInsets(EdgeInsets(top: 4, leading: 0, bottom: 4, trailing: 0))
                ForEach(app.hub.hosts) { host in
                    Section {
                        ForEach(host.projects, id: \.id) { project in
                            NavigationLink(value: ProjectRef(hostId: host.id, projectId: project.id)) {
                                ProjectRow(
                                    name: project.name, host: host, projectId: project.id,
                                    openOrchestrator: orchestrator(of: project, on: host))
                            }
                        }
                        if host.sessions.values.contains(where: { $0.projectId == nil }) {
                            NavigationLink(value: ProjectRef(hostId: host.id, projectId: nil)) {
                                ProjectRow(name: "Other sessions", host: host, projectId: nil)
                            }
                        }
                        if host.projects.isEmpty && !host.loaded {
                            Text(host.status.isConnected ? "Loading…" : "Not connected")
                                .foregroundStyle(Theme.muted)
                        }
                    } header: {
                        if app.hub.showsHostNames {
                            HostStatusLine(name: host.name, status: host.status)
                                .textCase(nil)
                        }
                    }
                    .listRowBackground(Theme.card)
                }
            }
            .scrollContentBackground(.hidden)
            .background(Theme.background)
            .navigationTitle("Projects")
            .toolbar {
                // Hidden where no computer would take it: only watched,
                // offline, or older than 1.6.
                if let host = app.hub.projectHosts.first {
                    ToolbarItem(placement: .primaryAction) {
                        Button {
                            creatingOn = host
                        } label: {
                            Image(systemName: "plus")
                        }
                        .accessibilityLabel("New project")
                    }
                }
            }
            .sheet(item: $creatingOn) { host in
                NewProjectSheet(host: host) { path.append($0) }
            }
            .navigationDestination(for: ProjectRef.self) { ref in
                if let host = app.hub.host(ref.hostId) {
                    SessionsView(host: host, projectId: ref.projectId)
                }
            }
            .navigationDestination(for: SessionRef.self) { ref in
                SessionDestination(ref: ref)
            }
            .refreshable {
                for host in app.hub.hosts where host.status.isConnected {
                    await host.refresh()
                }
            }
        }
    }
}

extension ProjectsView {
    /// Opens the project's Orchestrator session, if the computer lists one.
    func orchestrator(of project: ProjectSummary, on host: HostModel) -> (() -> Void)? {
        guard let id = project.orchestratorSessionId, host.sessions[id] != nil else { return nil }
        let ref = SessionRef(hostId: host.id, sessionId: id)
        return { path.append(ref) }
    }
}

struct ProjectRow: View {
    let name: String
    let host: HostModel
    let projectId: String?
    /// Opens the project's Orchestrator, when it has one.
    var openOrchestrator: (() -> Void)? = nil

    var body: some View {
        let sessions = host.sessions(in: projectId)
        let waiting = sessions.filter { SessionGroup.of($0) == .needsYou }.count
        let working = sessions.filter { $0.status == .working }.count
        HStack(spacing: 12) {
            Image(systemName: "folder")
                .foregroundStyle(Theme.muted)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 1) {
                Text(name).font(.body).foregroundStyle(Theme.foreground)
                Text(summary(sessions: sessions.count, working: working))
                    .font(.caption)
                    .foregroundStyle(Theme.muted)
            }
            Spacer(minLength: 0)
            if let open = openOrchestrator {
                Button(action: open) {
                    Label("Orchestrator", systemImage: "bubble.left")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(Theme.foreground)
                        .padding(.horizontal, 10)
                        .frame(height: 28)
                        .background(Theme.secondary, in: Capsule())
                        .frame(minHeight: 44)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.borderless)
                .accessibilityLabel("Open \(name)’s Orchestrator")
            }
            if waiting > 0 {
                Text("\(waiting)")
                    .font(.caption.weight(.bold))
                    .foregroundStyle(Theme.onAccent)
                    .padding(.horizontal, 7)
                    .frame(minWidth: 22, minHeight: 22)
                    .background(Theme.accent, in: Capsule())
                    .accessibilityLabel("\(waiting) need you")
            }
        }
        .frame(minHeight: 44)
    }

    private func summary(sessions: Int, working: Int) -> String {
        let count = sessions == 1 ? "1 session" : "\(sessions) sessions"
        return working > 0 ? "\(count) · \(working) working" : count
    }
}

/// A project's sessions, grouped like the desktop sidebar.
struct SessionsView: View {
    let host: HostModel
    let projectId: String?
    @State private var query = ""

    var body: some View {
        let groups = SessionGroup.group(host.sessions(in: projectId), matching: query)
        List {
            ForEach(groups) { group in
                Section {
                    ForEach(group.sessions, id: \.id) { session in
                        NavigationLink(value: SessionRef(hostId: host.id, sessionId: session.id)) {
                            SessionRow(session: session)
                        }
                    }
                } header: {
                    SectionHeader(
                        title: group.group.rawValue,
                        color: group.group == .needsYou ? Theme.foreground : Theme.muted)
                }
                .listRowBackground(Theme.card)
            }
            if groups.isEmpty {
                Text(query.isEmpty ? "No sessions yet" : "No sessions match “\(query)”")
                    .foregroundStyle(Theme.muted)
                    .listRowBackground(Color.clear)
            }
        }
        .scrollContentBackground(.hidden)
        .background(Theme.background)
        .navigationTitle(host.project(projectId)?.name ?? "Other sessions")
        .navigationBarTitleDisplayMode(.large)
        .searchable(text: $query, placement: .navigationBarDrawer(displayMode: .always), prompt: "Search sessions")
    }
}

struct SessionRow: View {
    let session: SessionSummary

    var body: some View {
        TimelineView(.periodic(from: .now, by: 60)) { context in
            HStack(spacing: 12) {
                let tasks = session.status == .working ? session.tasks : nil
                if let tasks {
                    ProgressRing(progress: tasks, size: 16)
                } else {
                    StatusMark(kind: StatusMark.Kind(session))
                }
                VStack(alignment: .leading, spacing: 1) {
                    Text(session.title)
                        .font(.subheadline)
                        .foregroundStyle(Theme.foreground)
                        .lineLimit(1)
                    if let step = tasks?.step {
                        Text(step)
                            .font(.caption.weight(.medium))
                            .foregroundStyle(Theme.foreground)
                            .lineLimit(1)
                    }
                    Text(SessionGroup.meta(session))
                        .font(.caption)
                        .foregroundStyle(Theme.muted)
                        .lineLimit(1)
                }
                Spacer(minLength: 4)
                Text(Format.age(sinceMs: session.updatedAt, now: context.date))
                    .font(.footnote)
                    .foregroundStyle(Theme.muted)
            }
            .frame(minHeight: 44)
            .accessibilityElement(children: .combine)
        }
    }
}
