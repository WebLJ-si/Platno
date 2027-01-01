fn main() {
    let manifest = tauri_build::AppManifest::new().commands(&[
        "connect",
        "player_open",
        "player_close",
        "player_set_paused",
        "player_seek",
        "player_set_volume",
        "player_set_speed",
        "player_set_audio",
        "player_set_subtitle",
        "player_toggle_fullscreen",
    ]);
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(manifest)).unwrap();

    #[cfg(target_os = "macos")]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rerun-if-changed=src/platform/macos.m");
        cc::Build::new()
            .file("src/platform/macos.m")
            .flag("-fobjc-arc")
            .compile("platno_macos_gl");
        println!("cargo:rustc-link-lib=framework=Cocoa");
        println!("cargo:rustc-link-lib=framework=QuartzCore");
        println!("cargo:rustc-link-lib=framework=OpenGL");
        println!("cargo:rustc-link-lib=framework=CoreFoundation");
    }
}
