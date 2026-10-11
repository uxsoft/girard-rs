//! Embeds the app icon in the Windows executable (resource 1, which GPUI uses
//! for the window and taskbar icon), and points Linux builds at Chromium's
//! libraries.

fn main() {
    println!("cargo:rerun-if-changed=resources/icon.ico");
    // The target's OS, not the host's, so cross-compiles get the icon too.
    // libcef.so sits next to the binary in target/<profile> (cef-dll-sys
    // copies it there), and in /usr/lib/wisp when installed.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        println!("cargo:rustc-link-arg=-Wl,-rpath,$ORIGIN:$ORIGIN/..:$ORIGIN/../lib/wisp");
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winresource::WindowsResource::new()
            .set_icon("resources/icon.ico")
            .compile()
            .expect("embedding the Windows icon");
    }
}
