fn main() {
    // The GUI asks for administrator rights at launch: the repack codecs it runs create
    // Global\ shared memory, which needs them (the original installers run elevated too).
    let windows_msvc = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    // Every binary links the C runtime statically (.cargo/config.toml), so none needs the Visual C++
    // runtime. Cargo reads that file only inside this folder, and RUSTFLAGS replaces it.
    let features = std::env::var("CARGO_CFG_TARGET_FEATURE").unwrap_or_default();
    if windows_msvc && !features.split(',').any(|f| f == "crt-static") {
        println!(
            "cargo:warning=this build needs vcruntime140.dll: run cargo inside the arc-unpack folder (it reads \
             .cargo/config.toml only there), and if RUSTFLAGS is set, add -C target-feature=+crt-static to it"
        );
    }
    if windows_msvc {
        println!("cargo:rustc-link-arg-bin=arc-unpack-gui=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg-bin=arc-unpack-gui=/MANIFESTUAC:level='requireAdministrator' uiAccess='false'");
        // The window runs elevated, mostly from Downloads, and dwmapi, uxtheme, opengl32 and
        // uiautomationcore aren't KnownDLLs: a copy of one next to it would be loaded instead of
        // Windows' own. Its imports come from System32 only (LOAD_LIBRARY_SEARCH_SYSTEM32).
        println!("cargo:rustc-link-arg-bin=arc-unpack-gui=/DEPENDENTLOADFLAG:0x800");
        // The uninstaller asks for administrator rights itself, only when it needs them; its
        // dialogs need the current common controls.
        println!("cargo:rustc-link-arg-bin=arc-unpack-uninstall=/MANIFEST:EMBED");
        println!(
            "cargo:rustc-link-arg-bin=arc-unpack-uninstall=/MANIFESTDEPENDENCY:type='win32' name='Microsoft.Windows.Common-Controls' version='6.0.0.0' processorArchitecture='*' publicKeyToken='6595b64144ccf1df' language='*'"
        );
    }
    // The icon of both programs (assets/icon.ico, made from docs/logo.svg).
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_resource::compile_for("assets/app.rc", ["arc-unpack", "arc-unpack-gui", "arc-unpack-uninstall"], embed_resource::NONE).manifest_optional().expect("compile assets/app.rc");
        println!("cargo:rerun-if-changed=assets/app.rc");
        println!("cargo:rerun-if-changed=assets/icon.ico");
    }
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=ARC_UNPACK_EMBED_DIR");
}
