fn main() {
    // The app's own commands are declared here, so each needs an explicit permission in a capability
    // (capabilities/main.json): nothing reaches the webview unless it is listed there.
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&["request", "connection_state", "take_pending_link"]),
    ))
    .unwrap_or_else(|error| panic!("tauri-build: {error:#}"));
}
