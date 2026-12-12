fn main() {
    ensure_sidecar();
    // The app's own commands are declared here, so each needs an explicit permission in a capability
    // (capabilities/main.json): nothing reaches the webview unless it is listed there.
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&[
            "request",
            "connection_state",
            "take_pending_link",
            "open_url",
            "app_version",
            "check_update",
        ]),
    ))
    .unwrap_or_else(|error| panic!("tauri-build: {error:#}"));
}

/// `bundle.externalBin` ("binaries/smurg") makes tauri-build copy `binaries/smurg-<target triple>` next to the
/// app's binary, and it fails when that file is missing. `tauri build` puts the real smurg there first
/// (beforeBuildCommand runs scripts/stage-smurg.sh). For every other build (`cargo build`, `cargo test`,
/// `tauri dev` on a fresh checkout) a placeholder is written: a script that says what it is and fails, so the
/// shell's version check refuses it and keeps looking ($SMURG_BIN, PATH). An existing file is never replaced.
fn ensure_sidecar() {
    let Ok(target) = std::env::var("TARGET") else {
        return;
    };
    let extension = if target.contains("windows") { ".exe" } else { "" };
    let path = std::path::Path::new("binaries").join(format!("smurg-{target}{extension}"));
    if path.exists() {
        return;
    }
    let placeholder = "#!/bin/sh\n\
        echo 'smurg-desktop: placeholder for the bundled smurg; apps/desktop/src-tauri/scripts/stage-smurg.sh puts the real one here' >&2\n\
        exit 1\n";
    let written = std::fs::create_dir_all("binaries").and_then(|()| std::fs::write(&path, placeholder));
    if let Err(error) = written {
        panic!("cannot write the sidecar placeholder {}: {error}", path.display());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(error) = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)) {
            panic!("cannot make {} executable: {error}", path.display());
        }
    }
}
