// swift-tools-version: 5.10
import PackageDescription

let package = Package(
    name: "VYP",
    platforms: [.macOS(.v14)],
    products: [
        .executable(name: "VYP", targets: ["VYP"])
    ],
    targets: [
        .target(
            name: "vyp_ffiFFI",
            path: "Sources/vyp_ffiFFI",
            publicHeadersPath: "include"
        ),
        .executableTarget(
            name: "VYP",
            dependencies: ["vyp_ffiFFI"],
            path: "Sources/VYP",
            linkerSettings: [
                .unsafeFlags([
                    "-L../../target/release",
                    "-lvyp_ffi",
                    "-Xlinker", "-rpath",
                    "-Xlinker", "@executable_path/../Frameworks",
                    "-Xlinker", "-rpath",
                    "-Xlinker", "@loader_path/../../target/release"
                ])
            ]
        )
    ]
)
