fn main() {
    // Tauri shell is only built with the `tauri-shell` feature (desktop).
    // Native iOS/Android clients link the Rust lib directly and do not use Tauri.
    #[cfg(feature = "tauri-shell")]
    tauri_build::build();
    // Keep the build-dependency referenced on mobile so `unused_dependencies` stays quiet
    // without running Tauri's build logic.
    #[cfg(not(feature = "tauri-shell"))]
    let _ = tauri_build::build as fn();
}
