// swift-tools-version: 6.2
import PackageDescription

let package = Package(
    name: "Rivulet",
    defaultLocalization: "en",
    platforms: [.macOS("27.0"), .iOS("27.0")],
    products: [
        .executable(name: "Rivulet", targets: ["Rivulet"]),
        // What the iOS app (apps/ios) shares with this one.
        .library(name: "RivuletKit", targets: ["RivuletKit", "RivuletControl"]),
        // What the iOS network extension links: the notifications alone, without the full
        // protocol, as the extension's memory is tight.
        .library(name: "RivuletNotify", targets: ["RivuletNotify"]),
        .library(name: "RivuletViews", targets: ["RivuletViews"]),
    ],
    targets: [
        // The generated protocol types the attention items need, and `JSONValue`.
        .target(name: "RivuletControlBase", resources: [.process("Resources")]),
        // The control protocol: generated types, JSON-RPC client, kernel connections. No UI.
        // Re-exports RivuletControlBase.
        .target(name: "RivuletControl", dependencies: ["RivuletControlBase"]),
        // The attention items' words and the system notifications they become, with the
        // formatting and reason phrases they use. Re-exported by RivuletKit.
        .target(name: "RivuletNotify", dependencies: ["RivuletControlBase"]),
        // The apps' data and logic on top of it, for macOS and iOS: the kernel store, page
        // models, formatting, sample data. No views; macOS-only parts are `#if os(macOS)`.
        .target(name: "RivuletKit", dependencies: ["RivuletControl", "RivuletNotify"]),
        // SwiftUI views both apps show: the theme, latency labels, and the node editor with
        // fields generated from the configuration schema. Platform differences are `#if os`.
        .target(name: "RivuletViews", dependencies: ["RivuletKit"]),
        // The macOS views and app, independent of how it is launched.
        .target(name: "RivuletUI", dependencies: ["RivuletViews"]),
        // The menu bar app itself; `scripts/build-app.sh` wraps it into Rivulet.app.
        .executableTarget(name: "Rivulet", dependencies: ["RivuletUI"]),
        // Writes the Schema.gen.swift files of RivuletControl and RivuletControlBase from the
        // control schema.
        .executableTarget(name: "rivulet-schema-gen"),
        // Renders the popover and pages with sample data into PNG files.
        .executableTarget(name: "rivulet-screenshots", dependencies: ["RivuletUI"]),
        .testTarget(
            name: "RivuletControlTests", dependencies: ["RivuletControl"],
            resources: [.copy("Fixtures")]),
        .testTarget(name: "RivuletUITests", dependencies: ["RivuletUI", "RivuletKit", "RivuletNotify"]),
    ],
    swiftLanguageModes: [.v6]
)
