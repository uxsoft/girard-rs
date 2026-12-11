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
                            .privacyCovered()
                    }
                    .sheet(item: cardShown) { card in
                        CardSheet(model: card)
                            .privacyCovered()
                    }
            }
            if app.lock.isLocked {
                LockView()
                    .transition(.opacity)
            }
        }
        .privacyCovered()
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
                BoardsView()
            }
            Tab("Settings", systemImage: "gearshape", value: AppTab.settings) {
                SettingsView()
            }
        }
    }
}

extension View {
    /// Hides this view while the lock is on and the app isn't in front, so
    /// the app switcher's snapshot shows nothing even before it locks.
    /// Sheets sit above the root, so each carries its own.
    func privacyCovered() -> some View {
        modifier(PrivacyCovered())
    }
}

private struct PrivacyCovered: ViewModifier {
    @Environment(AppModel.self) private var app
    @Environment(\.scenePhase) private var scenePhase

    /// While leaving for the background or the app switcher (inactive,
    /// then background), not while Girard's own Face ID or permission
    /// alert makes it inactive.
    private var covered: Bool {
        guard app.lock.isEnabled && !app.lock.isLocked else { return false }
        switch scenePhase {
        case .background: return true
        case .inactive: return !app.lock.isAuthenticating && !app.push.isAsking
        default: return false
        }
    }

    func body(content: Content) -> some View {
        content.overlay {
            if covered {
                PrivacyCover()
            }
        }
    }
}

/// What the app switcher shows of Girard while the lock is on.
struct PrivacyCover: View {
    var body: some View {
        VStack(spacing: 20) {
            Image(systemName: "lock.fill")
                .font(.system(size: 44))
                .foregroundStyle(Theme.muted)
                .accessibilityHidden(true)
            Text("Girard")
                .font(.title2.weight(.bold))
                .foregroundStyle(Theme.foreground)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(Theme.background)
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
