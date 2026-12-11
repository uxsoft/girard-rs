import GirardKit
import SwiftUI
import UIKit

@main
struct GirardApp: App {
    @UIApplicationDelegateAdaptor(AppDelegate.self) private var delegate
    @Environment(\.scenePhase) private var scenePhase

    private var app: AppModel { delegate.app }

    init() {
        let badge = UITabBarItem.appearance()
        badge.badgeColor = UIColor(hex: 0xFFA500)
        badge.setBadgeTextAttributes([.foregroundColor: UIColor(hex: 0x1A1100)], for: .normal)
    }

    var body: some Scene {
        WindowGroup {
            RootView()
                .environment(app)
                .tint(Theme.accentText)
                .onOpenURL { app.open($0) }
                .onChange(of: scenePhase, initial: true) { _, phase in
                    switch phase {
                    case .active: Task { await app.setForeground(true) }
                    case .background: Task { await app.setForeground(false) }
                    default: break
                    }
                }
        }
    }
}
