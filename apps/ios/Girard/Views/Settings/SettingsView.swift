import GirardKit
import SwiftUI
import UIKit

/// Computers, this iPhone's switches, and its key's fingerprint.
struct SettingsView: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        @Bindable var settings = app.settings
        NavigationStack {
            List {
                Section {
                    ForEach(app.hub.hosts) { host in
                        NavigationLink(value: host.id) {
                            ComputerRow(host: host)
                        }
                    }
                    Button {
                        app.startPairing()
                    } label: {
                        Label("Pair another computer", systemImage: "plus")
                            .foregroundStyle(Theme.accentText)
                            .frame(minHeight: 44)
                    }
                } header: {
                    SectionHeader(title: "Computers")
                }
                .listRowBackground(Theme.card)

                Section {
                    SwitchRow(
                        title: "Require Face ID", hint: "When opening Girard and before answering cards",
                        isOn: Binding(
                            get: { app.lock.isEnabled },
                            set: { on in Task { await app.setLockEnabled(on) } }))
                    .disabled(!app.lock.isAvailable && !app.lock.isEnabled)
                    if app.lock.isEnabled {
                        Picker("Lock", selection: $settings.lockAfter) {
                            ForEach(LockAfter.allCases) { Text($0.label).tag($0) }
                        }
                        .tint(Theme.muted)
                        .frame(minHeight: 44)
                    }
                    SwitchRow(
                        title: "Notify when something needs me", hint: "Permissions, questions, plans",
                        isOn: Binding(
                            get: { settings.notifyNeedsMe },
                            set: { on in Task { await app.push.setNeedsMe(on) } }))
                    SwitchRow(
                        title: "Notify when a turn finishes", hint: "Off by default",
                        isOn: Binding(
                            get: { settings.notifyFinished },
                            set: { on in Task { await app.push.setFinished(on) } }))
                    .disabled(!settings.notifyNeedsMe)
                } header: {
                    SectionHeader(title: "This iPhone")
                } footer: {
                    VStack(alignment: .leading, spacing: 6) {
                        if app.push.denied {
                            Button("Notifications are off for Girard in iOS Settings. Open Settings") {
                                if let url = URL(string: UIApplication.openNotificationSettingsURLString) {
                                    UIApplication.shared.open(url)
                                }
                            }
                            .font(.footnote)
                            .foregroundStyle(Theme.accentText)
                        }
                        Text("Notifications are end-to-end encrypted: the relay and Apple only see that something needs you.")
                            .font(.footnote)
                            .foregroundStyle(Theme.muted)
                    }
                }
                .listRowBackground(Theme.card)

                Section {
                    VStack(alignment: .leading, spacing: 6) {
                        Text("This iPhone’s key fingerprint")
                            .font(.caption)
                            .foregroundStyle(Theme.muted)
                        Text(fingerprint)
                            .font(.monoBody)
                            .foregroundStyle(Theme.foreground)
                            .textSelection(.enabled)
                            .accessibilityLabel(fingerprint.map { $0 == " " ? ", " : String($0) }.joined(separator: " "))
                    }
                    .padding(.vertical, 6)
                    .accessibilityElement(children: .combine)
                    .contextMenu {
                        Button("Copy", systemImage: "doc.on.doc") { UIPasteboard.general.string = fingerprint }
                    }
                } header: {
                    SectionHeader(title: "Security")
                } footer: {
                    Text("Your computer shows the same fingerprint under Settings › Remote access.")
                        .font(.footnote)
                        .foregroundStyle(Theme.muted)
                }
                .listRowBackground(Theme.card)
            }
            .scrollContentBackground(.hidden)
            .background(Theme.background)
            .navigationTitle("Settings")
            .navigationDestination(for: HostId.self) { id in
                if let host = app.hub.host(id) {
                    ComputerDetailView(host: host)
                }
            }
        }
    }

    private var fingerprint: String {
        app.hub.keys.map { Format.fingerprint($0.deviceId.rawValue) } ?? "Unavailable"
    }
}

struct ComputerRow: View {
    let host: HostModel

    var body: some View {
        HStack(spacing: 12) {
            Circle().fill(dot).frame(width: 8, height: 8).accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 1) {
                Text(host.name).font(.body).foregroundStyle(Theme.foreground)
                Text(meta).font(.caption).foregroundStyle(Theme.muted)
            }
        }
        .frame(minHeight: 48)
        .accessibilityElement(children: .combine)
    }

    private var dot: Color {
        switch host.status {
        case .connected: Theme.success
        case .offline: Theme.danger
        default: Theme.faint
        }
    }

    private var meta: String {
        var parts = [Format.platform(host.platform), Format.role(host.role)]
        if case .offline = host.status, let since = host.offlineSince {
            parts.append("offline since \(Format.time(since))")
        } else {
            parts.append(host.status.label)
        }
        return parts.joined(separator: " · ")
    }
}

/// A switch with a hint under its title; orange when on.
struct SwitchRow: View {
    let title: String
    let hint: String
    @Binding var isOn: Bool

    var body: some View {
        Toggle(isOn: $isOn) {
            VStack(alignment: .leading, spacing: 1) {
                Text(title).font(.body).foregroundStyle(Theme.foreground)
                Text(hint).font(.caption).foregroundStyle(Theme.muted)
            }
        }
        .tint(Theme.accent)
        .frame(minHeight: 52)
    }
}

/// One computer: its state, this iPhone's name there, and Forget.
struct ComputerDetailView: View {
    let host: HostModel
    @Environment(AppModel.self) private var app
    @Environment(\.dismiss) private var dismiss
    @State private var name = ""
    @State private var renameError: String?
    @State private var renamed = false
    @State private var confirmingForget = false

    var body: some View {
        List {
            Section {
                LabeledContent("Status") {
                    HostStatusLine(name: host.name, status: host.status)
                }
                LabeledContent("This iPhone may", value: Format.role(host.role))
                LabeledContent("System", value: Format.platform(host.platform))
                LabeledContent("Paired", value: host.host.pairedAt.formatted(date: .abbreviated, time: .omitted))
            }
            .listRowBackground(Theme.card)

            Section {
                TextField("Name", text: $name)
                    .submitLabel(.done)
                    .onSubmit(rename)
                    .frame(minHeight: 44)
                Button("Rename", action: rename)
                    .disabled(!host.status.isConnected || name.trimmingCharacters(in: .whitespaces).isEmpty)
                    .frame(minHeight: 44)
            } header: {
                SectionHeader(title: "This iPhone’s name there")
            } footer: {
                if let renameError {
                    Text(renameError).foregroundStyle(Theme.danger)
                } else if renamed {
                    Text("Renamed.").foregroundStyle(Theme.success)
                } else if !host.status.isConnected {
                    Text("Connect to rename.")
                }
            }
            .listRowBackground(Theme.card)

            Section {
                Button("Forget this computer", role: .destructive) { confirmingForget = true }
                    .frame(minHeight: 44)
            } footer: {
                Text("To take away this iPhone’s access, remove it on the computer in Settings › Remote access.")
            }
            .listRowBackground(Theme.card)
        }
        .scrollContentBackground(.hidden)
        .background(Theme.background)
        .navigationTitle(host.name)
        .onAppear {
            name = app.settings.deviceName(on: host.id) ?? app.deps.defaultDeviceName
        }
        .confirmationDialog(
            "Forget \(host.name)?", isPresented: $confirmingForget, titleVisibility: .visible
        ) {
            Button("Forget", role: .destructive) {
                Task {
                    try? await app.hub.forget(host.id)
                    dismiss()
                }
            }
        } message: {
            Text("This iPhone stops connecting to it. Pair again to get it back.")
        }
    }

    private func rename() {
        renameError = nil
        renamed = false
        Task {
            do {
                try await app.rename(on: host, to: name)
                renamed = true
            } catch {
                renameError = TranscriptModel.message(error, host: host.name)
            }
        }
    }
}
