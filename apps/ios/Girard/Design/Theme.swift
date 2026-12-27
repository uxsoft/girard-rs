import SwiftUI
import UIKit

extension UIColor {
    convenience init(hex: UInt32, alpha: CGFloat = 1) {
        self.init(
            red: CGFloat((hex >> 16) & 0xFF) / 255, green: CGFloat((hex >> 8) & 0xFF) / 255,
            blue: CGFloat(hex & 0xFF) / 255, alpha: alpha)
    }

    /// A color that follows the appearance.
    convenience init(light: UInt32, dark: UInt32, alpha: CGFloat = 1) {
        self.init { traits in
            UIColor(hex: traits.userInterfaceStyle == .dark ? dark : light, alpha: alpha)
        }
    }
}

extension Color {
    init(light: UInt32, dark: UInt32, alpha: CGFloat = 1) {
        self.init(uiColor: UIColor(light: light, dark: dark, alpha: alpha))
    }
}

/// The design canvas's tokens, after DESIGN.md: neutrals carry the app,
/// orange marks only what is live or the one main action.
enum Theme {
    /// Grouped screens (Needs you, Projects, Settings).
    static let background = Color(light: 0xF4F4F4, dark: 0x000000)
    /// The transcript and sheets.
    static let surface = Color(light: 0xFFFFFF, dark: 0x000000)
    static let card = Color(light: 0xFFFFFF, dark: 0x1C1C1E)
    static let bar = Color(light: 0xF9F9F9, dark: 0x121212)
    static let foreground = Color(light: 0x0D0D0D, dark: 0xECECEC)
    static let muted = Color(light: 0x5D5D5D, dark: 0xA8A8A8)
    static let faint = Color(light: 0xB4B4B4, dark: 0x5D5D5D)
    static let border = Color(light: 0xE6E6E6, dark: 0x333333)
    static let code = Color(light: 0xF4F4F4, dark: 0x2A2A2A)
    static let bubble = Color(light: 0xF4F4F4, dark: 0x2A2A2A)
    static let field = Color(light: 0xE9E9E9, dark: 0x1C1C1E)
    static let secondary = Color(light: 0xF0F0F0, dark: 0x2F2F2F)
    static let switchOff = Color(light: 0xD4D4D4, dark: 0x4A4A4A)

    static let accent = Color(light: 0xFFA500, dark: 0xFFA500)
    static let onAccent = Color(light: 0x1A1100, dark: 0x1A1100)
    static let accentText = Color(light: 0x9A5800, dark: 0xFFB733)
    static let accentSoft = Color(light: 0xFFF2DB, dark: 0x3A2A0E)
    /// The border of something waiting: accent at 55%.
    static let ring = Color(light: 0xFFA500, dark: 0xFFA500, alpha: 0.55)
    static let primary = Color(light: 0xFFE6BA, dark: 0x45310C)
    static let primaryPressed = Color(light: 0xFFD085, dark: 0x614512)
    static let onPrimary = Color(light: 0x7A4500, dark: 0xFFC266)

    static let success = Color(light: 0x1A7F37, dark: 0x5BD38B)
    static let danger = Color(light: 0xB42318, dark: 0xFF6B5A)
    static let warning = Color(light: 0xC26A00, dark: 0xFFB733)
    /// Work in progress: blue, so the orange of what needs you stands out.
    static let progressText = Color(light: 0x1F5FAD, dark: 0x7DB3FF)
    static let progressSoft = Color(light: 0xE6EFFB, dark: 0x142A45)
    /// Behind a diff's added and removed lines.
    static let diffAdded = Color(light: 0xE3F5E9, dark: 0x11301D)
    static let diffRemoved = Color(light: 0xFCE8E6, dark: 0x3D1A17)
    /// Links and file names in text.
    static let link = Color(light: 0x1F5FAD, dark: 0x7DB3FF)

    /// The pairing screen is dark in both appearances.
    static let cameraBackground = Color(uiColor: UIColor(hex: 0x0D0D0D))
    static let cameraPanel = Color(uiColor: UIColor(hex: 0x262626))
    static let cameraText = Color(uiColor: UIColor(hex: 0xC4C4C4))
}

extension Font {
    static let monoBody = Font.system(.footnote, design: .monospaced)
    static let monoSmall = Font.system(.caption, design: .monospaced)
}
