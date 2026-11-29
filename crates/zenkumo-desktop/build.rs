//! Puts the app's icon into the Windows .exe, as resource 1: Explorer and
//! the taskbar show it, and GPUI loads it for its windows.

fn main() {
    println!("cargo::rerun-if-changed=packaging/icons/zenkumo-desktop.ico");
    #[cfg(target_os = "windows")]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winresource::WindowsResource::new()
            .set_icon_with_id("packaging/icons/zenkumo-desktop.ico", "1")
            .compile()
            .expect("put the icon into the .exe");
    }
}
