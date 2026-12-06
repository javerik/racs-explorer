//! Embed the application icon in Windows executables. Linux builds do not need
//! a resource compiler, and the MinGW cross build uses x86_64-w64-mingw32-windres.

fn main() {
    println!("cargo:rerun-if-changed=../assets/logo/racs-explorer-icon.ico");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let mut res = winresource::WindowsResource::new();
    res.set_icon("../assets/logo/racs-explorer-icon.ico");
    res.compile()
        .expect("failed to compile the Windows icon resource");
}
