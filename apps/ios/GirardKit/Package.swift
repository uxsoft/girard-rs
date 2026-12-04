// swift-tools-version: 6.0
// GirardKit: everything Girard for iOS does that isn't UI. Foundation and
// CryptoKit only; the contract is crates/remote_protocol.
import PackageDescription

let package = Package(
    name: "GirardKit",
    platforms: [.iOS(.v18), .macOS(.v15)],
    products: [
        .library(name: "GirardKit", targets: ["GirardKit"])
    ],
    targets: [
        .target(name: "GirardKit"),
        .testTarget(name: "GirardKitTests", dependencies: ["GirardKit"]),
    ],
    swiftLanguageModes: [.v6]
)
