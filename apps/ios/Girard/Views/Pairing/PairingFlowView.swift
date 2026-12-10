import AVFoundation
import GirardKit
import SwiftUI
import UIKit

/// Pairing from start to end: scan or paste, the code, the answer.
struct PairingFlowView: View {
    let model: PairingModel?
    /// Whether the user may back out (pairing another computer).
    let closable: Bool
    @Environment(AppModel.self) private var app

    var body: some View {
        if let model {
            switch model.step {
            case .scanning:
                PairScanView(model: model, closable: closable)
            case .connecting, .confirm, .paired:
                PairConfirmView(model: model)
            case .failed(let failure):
                PairFailedView(failure: failure, closable: closable) {
                    model.retry()
                }
            }
        } else {
            Theme.cameraBackground.ignoresSafeArea()
        }
    }
}

/// "Pair with Girard": the viewfinder and "Paste a pairing link".
struct PairScanView: View {
    let model: PairingModel
    let closable: Bool
    @Environment(AppModel.self) private var app
    @State private var pasting = false
    @State private var camera = AVCaptureDevice.authorizationStatus(for: .video)

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                Spacer()
                if closable {
                    Button("Cancel") { app.endPairing() }
                        .foregroundStyle(Theme.accent)
                        .frame(minHeight: 44)
                }
            }
            .padding(.horizontal, 16)
            VStack(alignment: .leading, spacing: 8) {
                Text("Pair with Girard")
                    .font(.title.weight(.bold))
                    .foregroundStyle(.white)
                    .accessibilityAddTraits(.isHeader)
                Text("On your computer, open Settings › Remote access › Pair a device, then point the camera at the code.")
                    .font(.body)
                    .foregroundStyle(Theme.cameraText)
            }
            .padding(.horizontal, 24)
            .padding(.top, closable ? 8 : 40)
            Spacer()
            viewfinder
                .frame(maxWidth: .infinity)
            Spacer()
            VStack(spacing: 14) {
                Label("End-to-end encrypted. Your relay can’t read anything.", systemImage: "lock")
                    .font(.footnote)
                    .foregroundStyle(Theme.cameraText)
                    .multilineTextAlignment(.center)
                Button("Paste a pairing link") { pasting = true }
                    .font(.body)
                    .foregroundStyle(.white)
                    .frame(maxWidth: .infinity, minHeight: 50)
                    .background(Theme.cameraPanel, in: RoundedRectangle(cornerRadius: 12))
            }
            .padding(.horizontal, 24)
            .padding(.bottom, 24)
        }
        .background(Theme.cameraBackground.ignoresSafeArea())
        .environment(\.colorScheme, .dark)
        .sheet(isPresented: $pasting) {
            PasteLinkSheet { link in
                pasting = false
                model.submit(link)
            }
        }
        .task {
            if camera == .notDetermined, QRScanner.isAvailable {
                _ = await AVCaptureDevice.requestAccess(for: .video)
                camera = AVCaptureDevice.authorizationStatus(for: .video)
            }
        }
    }

    @ViewBuilder private var viewfinder: some View {
        let size: CGFloat = 260
        ZStack {
            if QRScanner.isAvailable && camera == .authorized {
                QRScanner { model.submit($0) }
                    .clipShape(RoundedRectangle(cornerRadius: 24))
                    .accessibilityLabel("Camera viewfinder")
            } else {
                RoundedRectangle(cornerRadius: 24)
                    .fill(Theme.cameraPanel)
                    .overlay {
                        VStack(spacing: 10) {
                            if camera == .denied || camera == .restricted {
                                Text("Girard needs the camera to scan the code.")
                                    .font(.footnote)
                                    .foregroundStyle(Theme.cameraText)
                                    .multilineTextAlignment(.center)
                                Button("Allow in Settings") {
                                    if let url = URL(string: UIApplication.openSettingsURLString) {
                                        UIApplication.shared.open(url)
                                    }
                                }
                                .foregroundStyle(Theme.accent)
                                .frame(minHeight: 44)
                            } else if !QRScanner.isAvailable {
                                Text("This device can’t scan codes. Paste the link instead.")
                                    .font(.footnote)
                                    .foregroundStyle(Theme.cameraText)
                                    .multilineTextAlignment(.center)
                            }
                        }
                        .padding(24)
                    }
                    .accessibilityElement(children: .contain)
                    .accessibilityLabel("Camera viewfinder")
            }
            ViewfinderCorners()
                .allowsHitTesting(false)
        }
        .frame(width: size, height: size)
    }
}

/// The four orange corners around the viewfinder.
struct ViewfinderCorners: View {
    var body: some View {
        ZStack {
            ForEach(0..<4) { corner in
                CornerShape()
                    .stroke(Theme.accent, style: StrokeStyle(lineWidth: 4, lineCap: .round))
                    .frame(width: 44, height: 44)
                    .rotationEffect(.degrees(Double(corner) * 90))
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: alignment(corner))
            }
        }
        .accessibilityHidden(true)
    }

    private func alignment(_ corner: Int) -> Alignment {
        [.topLeading, .topTrailing, .bottomTrailing, .bottomLeading][corner]
    }
}

/// A top-left corner with a rounded bend.
struct CornerShape: Shape {
    func path(in rect: CGRect) -> Path {
        var path = Path()
        path.move(to: CGPoint(x: rect.minX + 2, y: rect.maxY))
        path.addLine(to: CGPoint(x: rect.minX + 2, y: rect.minY + 24))
        path.addQuadCurve(to: CGPoint(x: rect.minX + 24, y: rect.minY + 2), control: CGPoint(x: rect.minX + 2, y: rect.minY + 2))
        path.addLine(to: CGPoint(x: rect.maxX, y: rect.minY + 2))
        return path
    }
}

/// Paste or type a `girard-pair:` link.
struct PasteLinkSheet: View {
    let submit: (String) -> Void
    @State private var link = ""
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            VStack(alignment: .leading, spacing: 14) {
                Text("Copy the link under the QR code on your computer, then paste it here.")
                    .font(.subheadline)
                    .foregroundStyle(Theme.muted)
                TextField("girard-pair:v1?…", text: $link, axis: .vertical)
                    .font(.monoBody)
                    .lineLimit(2...6)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .padding(12)
                    .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(Theme.border))
                    .accessibilityLabel("Pairing link")
                    .accessibilityIdentifier("pairing-link")
                PasteButton(payloadType: String.self) { strings in
                    if let first = strings.first {
                        link = first
                    }
                }
                .tint(Theme.accentText)
                Spacer()
                Button("Pair") { submit(link) }
                    .buttonStyle(PrimaryButtonStyle())
                    .disabled(link.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
            .padding(20)
            .navigationTitle("Paste a pairing link")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
            }
        }
        .presentationDetents([.medium, .large])
    }
}

/// The six digits, while the desktop's user compares and approves.
struct PairConfirmView: View {
    @Bindable var model: PairingModel
    @Environment(AppModel.self) private var app

    var body: some View {
        VStack(spacing: 28) {
            HStack(spacing: 0) {
                Image(systemName: "desktopcomputer")
                    .font(.system(size: 24))
                    .foregroundStyle(Theme.foreground)
                    .frame(width: 56, height: 56)
                    .background(Theme.code, in: RoundedRectangle(cornerRadius: 14))
                Rectangle().fill(Theme.accent).frame(width: 64, height: 2)
                Image(systemName: "iphone")
                    .font(.system(size: 24))
                    .foregroundStyle(Theme.accentText)
                    .frame(width: 56, height: 56)
                    .background(Theme.accentSoft, in: RoundedRectangle(cornerRadius: 14))
            }
            .accessibilityHidden(true)
            .padding(.top, 48)
            VStack(spacing: 8) {
                Text(title)
                    .font(.title2.weight(.bold))
                    .foregroundStyle(Theme.foreground)
                    .multilineTextAlignment(.center)
                    .accessibilityAddTraits(.isHeader)
                Text(message)
                    .font(.body)
                    .foregroundStyle(Theme.muted)
                    .multilineTextAlignment(.center)
            }
            code
            status
            Spacer()
            if !isPaired {
                VStack(alignment: .leading, spacing: 6) {
                    FieldLabel(text: "This iPhone’s name on the computer")
                    TextField("Name", text: $model.deviceName)
                        .font(.body)
                        .padding(.horizontal, 12)
                        .frame(minHeight: 44)
                        .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(Theme.border))
                        .accessibilityLabel("This iPhone’s name on the computer")
                        .accessibilityIdentifier("device-name")
                        .submitLabel(.done)
                }
                Button("Cancel") { model.cancel() }
                    .buttonStyle(SecondaryButtonStyle())
            } else {
                Button("Done") { app.endPairing() }
                    .buttonStyle(PrimaryButtonStyle())
            }
        }
        .padding(.horizontal, 24)
        .padding(.bottom, 24)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(Theme.surface)
    }

    private var isPaired: Bool {
        if case .paired = model.step { return true }
        return false
    }

    private var title: String {
        switch model.step {
        case .paired(let name): "Paired with \(name)"
        case .confirm: "Check the code on your computer"
        default: "Connecting…"
        }
    }

    private var message: String {
        switch model.step {
        case .paired: "You can watch and answer its sessions from here."
        case .confirm: "Allow this iPhone there if it shows the same six digits."
        default: "Reaching your computer through its relay."
        }
    }

    @ViewBuilder private var code: some View {
        switch model.step {
        case .confirm(let code):
            Text(Format.code(code))
                .font(.system(size: 40, weight: .medium, design: .monospaced))
                .kerning(3)
                .foregroundStyle(Theme.foreground)
                .accessibilityLabel("Confirmation code \(code.map(String.init).joined(separator: " "))")
                .accessibilityIdentifier("pairing-code")
        case .paired:
            Image(systemName: "checkmark.circle.fill")
                .font(.system(size: 44))
                .foregroundStyle(Theme.success)
                .accessibilityHidden(true)
        default:
            Text("··· ···")
                .font(.system(size: 40, weight: .medium, design: .monospaced))
                .foregroundStyle(Theme.faint)
                .accessibilityHidden(true)
        }
    }

    @ViewBuilder private var status: some View {
        if case .confirm = model.step {
            HStack(spacing: 8) {
                Spinner(size: 14)
                Text("Waiting for approval").font(.subheadline).foregroundStyle(Theme.muted)
            }
            .accessibilityElement(children: .combine)
        }
    }
}

/// Why pairing stopped, and how to go on.
struct PairFailedView: View {
    let failure: PairingFailure
    let closable: Bool
    let retry: () -> Void
    @Environment(AppModel.self) private var app

    var body: some View {
        VStack(spacing: 16) {
            Spacer()
            Image(systemName: icon)
                .font(.system(size: 44))
                .foregroundStyle(failure == .declined ? Theme.muted : Theme.danger)
                .accessibilityHidden(true)
            Text(failure.title)
                .font(.title2.weight(.bold))
                .foregroundStyle(Theme.foreground)
                .multilineTextAlignment(.center)
                .accessibilityAddTraits(.isHeader)
                .accessibilityIdentifier("pairing-failure")
            Text(failure.message)
                .font(.body)
                .foregroundStyle(Theme.muted)
                .multilineTextAlignment(.center)
            Spacer()
            Button("Scan again", action: retry)
                .buttonStyle(PrimaryButtonStyle())
            if closable {
                Button("Cancel") { app.endPairing() }
                    .buttonStyle(SecondaryButtonStyle())
            }
        }
        .padding(24)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(Theme.surface)
    }

    private var icon: String {
        switch failure {
        case .expired: "clock.badge.exclamationmark"
        case .declined: "hand.raised"
        case .unreachable: "wifi.exclamationmark"
        case .wrongHost: "questionmark.diamond"
        case .insecureRelay: "lock.slash"
        case .invalidLink, .closed: "exclamationmark.triangle"
        case .notSaved: "key.slash"
        }
    }
}
