// swift-tools-version: 6.0
// GirardKit: everything Girard for iOS does that isn't UI. Foundation and
// CryptoKit only; the contract is crates/remote_protocol.
import PackageDescription

let package = Package(
    name: "GirardKit",
    platforms: [.iOS(.v18), .macOS(.v15)],
    products: [
        .library(name: "GirardKit", targets: ["GirardKit"]),
        // In-memory hosts for the app's tests and its UI-test mode.
        .library(name: "GirardKitTesting", targets: ["GirardKitTesting"]),
    ],
    targets: [
        .target(name: "GirardKit"),
        .target(name: "GirardKitTesting", dependencies: ["GirardKit"]),
        .testTarget(name: "GirardKitTests", dependencies: ["GirardKit", "GirardKitTesting"]),
    ],
    swiftLanguageModes: [.v6]
)
