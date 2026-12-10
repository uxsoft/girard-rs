import GirardKit
import SwiftUI

/// Pairing until there's a computer, then the tabs; the lock over both.
struct RootView: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        @Bindable var app = app
        ZStack {
            if app.needsPairing {
                PairingFlowView(model: app.pairing, closable: false)
                    .onAppear {
                        if app.pairing == nil {
                            app.startPairing()
                        }
                    }
            } else {
                MainTabs()
                    .fullScreenCover(isPresented: pairingShown) {
                        PairingFlowView(model: app.pairing, closable: true)
                    }
                    .sheet(item: cardShown) { card in
                        CardSheet(model: card)
                    }
            }
            if app.lock.isLocked {
                LockView()
                    .transition(.opacity)
            }
        }
        .animation(.easeOut(duration: 0.18), value: app.lock.isLocked)
        .alert(
            "Couldn’t answer",
            isPresented: Binding(
                get: { app.cardError != nil && !app.lock.isLocked }, set: { if !$0 { app.cardError = nil } })
        ) {
            Button("OK", role: .cancel) {}
        } message: {
            Text(app.cardError ?? "")
        }
    }

    // Sheets and covers sit above the lock in the window, so they step
    // aside while it's locked and come back once unlocked.

    private var cardShown: Binding<CardModel?> {
        Binding(
            get: { app.lock.isLocked ? nil : app.card },
            set: { card in
                if !app.lock.isLocked {
                    app.card = card
                }
            })
    }

    private var pairingShown: Binding<Bool> {
        Binding(
            get: { app.pairing != nil && !app.needsPairing && !app.lock.isLocked },
            set: { shown in
                if !shown && !app.lock.isLocked {
                    app.endPairing()
                }
            })
    }
}

struct MainTabs: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        @Bindable var app = app
        TabView(selection: $app.tab) {
            Tab("Needs you", systemImage: "scope", value: AppTab.needsYou) {
                NeedsYouView()
            }
            .badge(app.hub.badgeCount)
            Tab("Projects", systemImage: "folder", value: AppTab.projects) {
                ProjectsView()
            }
            Tab("Boards", systemImage: "rectangle.split.3x1", value: AppTab.boards) {
                BoardsPlaceholderView()
            }
            Tab("Settings", systemImage: "gearshape", value: AppTab.settings) {
                SettingsView()
            }
        }
    }
}

/// The Boards tab, until the board arrives.
struct BoardsPlaceholderView: View {
    var body: some View {
        NavigationStack {
            ContentUnavailableView(
                "Boards are on their way", systemImage: "rectangle.split.3x1",
                description: Text("The Kanban board of each project will show here."))
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .background(Theme.background)
                .navigationTitle("Boards")
        }
    }
}

/// Over everything while the lock is on.
struct LockView: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        VStack(spacing: 20) {
            Spacer()
            Image(systemName: "lock.fill")
                .font(.system(size: 44))
                .foregroundStyle(Theme.muted)
                .accessibilityHidden(true)
            Text("Girard is locked")
                .font(.title2.weight(.bold))
                .foregroundStyle(Theme.foreground)
            Spacer()
            Button("Unlock") {
                Task { await app.lock.unlock() }
            }
            .buttonStyle(PrimaryButtonStyle())
            .disabled(app.lock.isAuthenticating)
        }
        .padding(24)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(Theme.background)
        .task { await app.lock.unlock() }
    }
}
