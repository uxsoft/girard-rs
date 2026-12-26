import GirardKit
import SwiftUI

/// Home: every card waiting on every computer, then what's working.
struct NeedsYouView: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        @Bindable var app = app
        NavigationStack(path: $app.needsYouPath) {
            ScrollView {
                VStack(alignment: .leading, spacing: 10) {
                    header
                    OfflineBanners()
                    if app.hub.attention.isEmpty {
                        EmptyNeedsYou(loaded: app.hub.hosts.contains(where: \.loaded))
                    } else {
                        ForEach(app.hub.attention) { item in
                            Button {
                                open(item)
                            } label: {
                                AttentionCard(item: item, showsHost: app.hub.showsHostNames)
                            }
                            .buttonStyle(.plain)
                        }
                    }
                    if !app.hub.working.isEmpty {
                        SectionHeader(title: "Working").padding(.top, 14)
                        WorkingList(items: app.hub.working, showsHost: app.hub.showsHostNames) { app.needsYouPath.append($0) }
                    }
                }
                .padding(.horizontal, 16)
                .padding(.bottom, 24)
            }
            .background(Theme.background)
            .refreshable {
                for host in app.hub.hosts where host.status.isConnected {
                    await host.refresh()
                }
            }
            .toolbar(.hidden, for: .navigationBar)
            .navigationDestination(for: SessionRef.self) { ref in
                SessionDestination(ref: ref)
            }
        }
    }

    private var header: some View {
        VStack(alignment: .leading, spacing: 4) {
            if let summary = app.hub.summary {
                HostStatusLine(name: summary.name, status: summary.status)
            } else {
                Text("\(app.hub.connectedCount) of \(app.hub.hosts.count) computers connected")
                    .font(.footnote)
                    .foregroundStyle(Theme.muted)
            }
            Text("Needs you")
                .font(.largeTitle.weight(.bold))
                .foregroundStyle(Theme.foreground)
                .accessibilityAddTraits(.isHeader)
        }
        .padding(.horizontal, 4)
        .padding(.top, 16)
        .padding(.bottom, 4)
    }

    private func open(_ item: AttentionItem) {
        if item.isAnswerable, let requestId = item.item.requestId {
            app.openCard(host: item.host, sessionId: item.item.sessionId, requestId: requestId)
        } else {
            app.needsYouPath.append(item.ref)
        }
    }
}

/// One waiting card: kind, project, age, title and what it asks.
struct AttentionCard: View {
    let item: AttentionItem
    let showsHost: Bool

    var body: some View {
        TimelineView(.periodic(from: .now, by: 30)) { context in
            VStack(alignment: .leading, spacing: 8) {
                HStack(spacing: 8) {
                    KindBadge(text: Format.attention(item.item.kind))
                    Text(place)
                        .font(.footnote)
                        .foregroundStyle(Theme.muted)
                        .lineLimit(1)
                    Spacer(minLength: 4)
                    Text(Format.age(sinceMs: item.item.since, now: context.date))
                        .font(.footnote)
                        .foregroundStyle(Theme.muted)
                }
                Text(item.item.title)
                    .font(.callout.weight(.semibold))
                    .foregroundStyle(Theme.foreground)
                    .multilineTextAlignment(.leading)
                if !item.item.text.isEmpty {
                    Text(item.item.text)
                        .font(.monoBody)
                        .foregroundStyle(Theme.muted)
                        .lineLimit(1)
                        .truncationMode(.tail)
                        .padding(.horizontal, 8)
                        .padding(.vertical, 6)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(Theme.code, in: RoundedRectangle(cornerRadius: 7))
                }
            }
            .padding(14)
            .frame(maxWidth: .infinity, alignment: .leading)
            .cardSurface(waiting: true)
            .contentShape(RoundedRectangle(cornerRadius: 14))
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(
                "\(Format.attention(item.item.kind)), \(place), \(Format.spokenAge(sinceMs: item.item.since, now: context.date)). \(item.item.title). \(item.item.text)"
            )
            .accessibilityHint(item.isAnswerable ? "Opens the card to answer it" : "Opens the session")
            .accessibilityAddTraits(.isButton)
        }
    }

    private var place: String {
        let project = item.project?.name ?? "No project"
        return showsHost ? "\(project) · \(item.host.name)" : project
    }
}

/// The working sessions, in one card.
struct WorkingList: View {
    let items: [WorkingItem]
    let showsHost: Bool
    let open: (SessionRef) -> Void

    var body: some View {
        VStack(spacing: 0) {
            ForEach(Array(items.enumerated()), id: \.element.id) { index, item in
                if index > 0 {
                    Divider().overlay(Theme.border).padding(.leading, 40)
                }
                Button {
                    open(item.ref)
                } label: {
                    WorkingRow(item: item, showsHost: showsHost)
                }
                .buttonStyle(.plain)
            }
        }
        .cardSurface()
    }
}

struct WorkingRow: View {
    let item: WorkingItem
    let showsHost: Bool

    var body: some View {
        TimelineView(.periodic(from: .now, by: 30)) { context in
            HStack(spacing: 12) {
                if let tasks = item.session.tasks {
                    ProgressRing(progress: tasks, size: 16)
                } else {
                    Spinner(size: 14)
                }
                VStack(alignment: .leading, spacing: 1) {
                    Text(item.session.title)
                        .font(.subheadline)
                        .foregroundStyle(Theme.foreground)
                        .lineLimit(1)
                    if let step = item.session.tasks?.step {
                        Text(step)
                            .font(.caption.weight(.medium))
                            .foregroundStyle(Theme.foreground)
                            .lineLimit(1)
                    }
                    Text(meta(now: context.date))
                        .font(.caption)
                        .foregroundStyle(Theme.muted)
                        .lineLimit(1)
                }
                Spacer(minLength: 0)
            }
            .padding(.horizontal, 14)
            .padding(.vertical, item.session.tasks?.step == nil ? 0 : 6)
            .frame(minHeight: 52)
            .contentShape(Rectangle())
            .accessibilityElement(children: .combine)
            .accessibilityLabel(label(now: context.date))
        }
    }

    private func label(now: Date) -> String {
        var label = "Working: \(item.session.title), \(meta(now: now))"
        if let tasks = item.session.tasks {
            label += ", " + tasks.label + (tasks.step.map { ": \($0)" } ?? "")
        }
        return label
    }

    private func meta(now: Date) -> String {
        let minutes = Int(now.timeIntervalSince(item.since) / 60)
        var parts = [item.host.project(item.session.projectId)?.name ?? Format.kind(item.session.kind)]
        if showsHost {
            parts.append(item.host.name)
        }
        parts.append(Format.harness(item.session.harness))
        parts.append(minutes < 1 ? "just started" : "\(minutes) min")
        return parts.joined(separator: " · ")
    }
}

struct EmptyNeedsYou: View {
    let loaded: Bool

    var body: some View {
        VStack(spacing: 8) {
            Image(systemName: "checkmark.circle")
                .font(.system(size: 34))
                .foregroundStyle(Theme.faint)
                .accessibilityHidden(true)
            Text(loaded ? "Nothing needs you" : "Connecting…")
                .font(.headline)
                .foregroundStyle(Theme.foreground)
            if loaded {
                Text("Permissions, questions and plans show up here as agents ask.")
                    .font(.subheadline)
                    .foregroundStyle(Theme.muted)
                    .multilineTextAlignment(.center)
            }
        }
        .frame(maxWidth: .infinity)
        .padding(.vertical, 40)
    }
}

/// A note for each computer that can't be reached or can only be watched.
struct OfflineBanners: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        ForEach(app.hub.hosts) { host in
            switch host.status {
            case .offline(let reason):
                Banner(
                    systemName: "wifi.slash",
                    text: "\(host.name) is offline\(host.offlineSince.map { " since \(Format.time($0))" } ?? ""). \(reason)",
                    tint: Theme.danger)
            case .reconnecting:
                Banner(systemName: "arrow.triangle.2.circlepath", text: "Reconnecting to \(host.name)…")
            default:
                if host.needsUpdate {
                    Banner(
                        systemName: "arrow.up.circle",
                        text: "\(host.name) runs an older Girard; update it for everything to work.")
                }
            }
        }
    }
}
