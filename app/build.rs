//! Windows: embed the app icon and version details in the executable, so
//! Explorer, the Start menu and the taskbar show them.

fn main() {
    println!("cargo:rerun-if-changed=icons/icon.ico");
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("icons/icon.ico");
        res.set("ProductName", "Rusty Pointsmith");
        res.set("FileDescription", "Rusty Pointsmith");
        res.set(
            "LegalCopyright",
            "Copyright (c) 2026 Ian Horn. MIT OR Apache-2.0",
        );
        if let Err(e) = res.compile() {
            // A missing resource compiler only costs the icon; don't fail the build.
            println!("cargo:warning=could not embed the Windows icon: {e}");
        }
    }
}
