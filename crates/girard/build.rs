//! Embeds the app icon in the Windows executable (resource 1, which GPUI uses
//! for the window and taskbar icon) and the manifest Chromium expects, and
//! points Linux builds at Chromium's libraries.

fn main() {
    println!("cargo:rerun-if-changed=resources/icon.ico");
    println!("cargo:rerun-if-changed=resources/girard.exe.manifest");
    // The macOS development bundle takes Chromium from the CEF_PATH the
    // binary was built with (`option_env!` in app_bundle.rs).
    println!("cargo:rerun-if-env-changed=CEF_PATH");
    // libcef.so sits next to the binary: in target/<profile> (cef-dll-sys
    // copies it there; tests run from target/<profile>/deps) and in
    // <prefix>/lib/girard when installed.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        println!("cargo:rustc-link-arg=-Wl,-rpath,$ORIGIN:$ORIGIN/..");
        // gpui_web's `mallinfo` (mallinfo_shim.rs) must replace glibc's for
        // libcef.so: glibc's wraps negative past a 2 GiB heap and Chromium's
        // memory dumps then crash the app (SIGILL in 'MemoryInfra'). Every
        // target: the browser UI tests host Chromium in the test binary.
        println!("cargo:rustc-link-arg=-Wl,--export-dynamic-symbol=mallinfo");
    }
    // The target's OS, not the host's, so cross-compiles get the icon too.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winresource::WindowsResource::new()
            .set_icon("resources/icon.ico")
            // Chromium checks which Windows versions the app declares.
            .set_manifest_file("resources/girard.exe.manifest")
            .compile()
            .expect("embedding the Windows icon");
    }
}
