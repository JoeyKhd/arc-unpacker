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
        // So do the helpers, run as administrator from folders any program of the user's can
        // write to: cls-host and unarc-host from arc-unpack's cache in %LOCALAPPDATA%, the tool
        // stand-in from the install's temporary folder, the uninstaller from the game folder
        // (beside the game's own DLLs, and the version.dll or winmm.dll a mod loader puts there).
        // Today they import KnownDLLs (kernel32, user32, shell32, advapi32), API sets, comctl32 v6
        // (the uninstaller's manifest, side by side) and bcryptprimitives (loaded before them: a
        // copy beside the tool isn't taken even without the flag), none of which a copy in their
        // folder replaces; the flag keeps it so for imports to come. It sets "the default load
        // flags used when the operating system resolves the statically linked imports of a
        // module" (learn.microsoft.com, /DEPENDENTLOADFLAG): the program's own imports only. The
        // codec DLLs cls-host and unarc-host load by full path take theirs from System32 or the
        // codec's own folder, never the host's (helpers::load_codec).
        // (tests/load_flags.rs checks both.)
        for bin in ["cls-host", "unarc-host", "arc-unpack-tool", "arc-unpack-uninstall"] {
            println!("cargo:rustc-link-arg-bin={bin}=/DEPENDENTLOADFLAG:0x800");
        }
        // The uninstaller asks for administrator rights itself, only when it needs them; its
        // dialogs need the current common controls.
        println!("cargo:rustc-link-arg-bin=arc-unpack-uninstall=/MANIFEST:EMBED");
        println!(
            "cargo:rustc-link-arg-bin=arc-unpack-uninstall=/MANIFESTDEPENDENCY:type='win32' name='Microsoft.Windows.Common-Controls' version='6.0.0.0' processorArchitecture='*' publicKeyToken='6595b64144ccf1df' language='*'"
        );
    }
    // FreeArc's lzma method and FitGirl's lzma2 (xz) are decoded by the LZMA SDK's own decoders
    // (third_party/lzma-sdk-25.01, through src/lzma_sdk.c). The x64 Windows build takes their
    // assembly decode loop (LzmaDecOpt.asm, assembled by ml64); every other target, such as the
    // i686 cls-host and unarc-host builds of this same library, the C loop. The static C runtime
    // follows crt-static, like the Rust code.
    let sdk = "third_party/lzma-sdk-25.01";
    let mut lzma = cc::Build::new();
    lzma.file("src/lzma_sdk.c").include(format!("{sdk}/C")).warnings(false);
    if std::env::var("TARGET").as_deref() == Ok("x86_64-pc-windows-msvc") {
        lzma.define("Z7_LZMA_DEC_OPT", None).file(format!("{sdk}/Asm/x86/LzmaDecOpt.asm")).include(format!("{sdk}/Asm/x86"));
    }
    lzma.compile("arcu_lzma_sdk");
    println!("cargo:rerun-if-changed=src/lzma_sdk.c");
    println!("cargo:rerun-if-changed={sdk}");
    // FitGirl's x5 steps (hpatchz 2.5.3) are patched by HDiffPatch 2.5.3's own patch.c
    // (third_party/hdiffpatch-2.5.3, MIT; src/hpatch.rs).
    let hdp = "third_party/hdiffpatch-2.5.3";
    cc::Build::new().file(format!("{hdp}/patch.c")).include(hdp).warnings(false).compile("arcu_hpatch");
    println!("cargo:rerun-if-changed={hdp}");
    // The icon of both programs (assets/icon.ico, made from docs/logo.svg).
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_resource::compile_for("assets/app.rc", ["arc-unpack", "arc-unpack-gui", "arc-unpack-uninstall"], embed_resource::NONE).manifest_optional().expect("compile assets/app.rc");
        println!("cargo:rerun-if-changed=assets/app.rc");
        println!("cargo:rerun-if-changed=assets/icon.ico");
    }
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=ARC_UNPACK_EMBED_DIR");
}
