//! Restore missing bundled files for a managed Windows installation.
//!
//! A packaged `cielon.exe` needs its matching `beta\<version>` directory
//! for the scripts, plugins and engine. Only a Cielon install with an
//! explicit update feed can fetch a replacement. A staged trial must also
//! validate `CIELON_INSTALLED_AT` before using the installation directory.
//! Window launches can retry a failed repair. CLI calls report the failure.

use std::path::{Path, PathBuf};

use cielon_update::windows::{self, Completion};

use crate::about::APP_VERSION;

pub struct Failed(String);

impl std::fmt::Debug for Failed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::fmt::Display for Failed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Failed {}

/// Complete this installation if it needs it; returns once this process may
/// go on, yielding the verified `beta\<APP_VERSION>` directory when already
/// complete or freshly installed so startup derives both the engine helper and
/// bundled UI paths without walking/hashing the package a second time.
/// Exits instead when the newer `cielon.exe` the feed had by then ran
/// in its place; fails when the person gives up (or isn't asked: a command).
pub fn complete_if_needed(argv: &[String]) -> Result<Option<PathBuf>, Failed> {
    windows::set_packaged();
    // Answered without the folder: the old updater checks a staged copy so.
    if crate::is_metadata_cli_command(argv) {
        return Ok(None);
    }
    let Ok(exe) = std::env::current_exe() else {
        return Ok(None);
    };
    let Some(directory) = windows::install_directory_for(&exe, Some(APP_VERSION)) else {
        return Ok(None);
    };
    let version_dir = directory.join("beta").join(APP_VERSION);
    if cielon_update::windows_version_files_complete(&version_dir) {
        return Ok(Some(version_dir));
    }
    if !windows::is_managed(&directory.join("cielon.exe")) {
        return Ok(None);
    }
    // A window launch: nothing, a link, or the update's relaunch.
    let window = argv
        .get(1)
        .is_none_or(|arg| arg.starts_with("--") || arg.starts_with("cielon:") || arg.starts_with("zeron:"));
    // Signed editions must never fall back to unsigned repair downloads.
    if cfg!(any(feature = "selfhost", feature = "community")) {
        let message = format!(
            "Cielon {APP_VERSION} is missing its packaged files (beta\\{APP_VERSION}).\n\nReinstall Cielon using the installer to repair this installation."
        );
        if window {
            show_missing_files(&message);
        }
        return Err(Failed(message));
    }
    loop {
        match complete(&directory) {
            Ok(Completion::Complete | Completion::Installed) => return Ok(Some(version_dir)),
            Ok(Completion::Updated(version)) => {
                return Err(run_installed(&directory, &argv[1..], &version));
            }
            Err(error) => {
                if !window || !ask_to_retry(&error) {
                    return Err(Failed(format!("Cielon couldn't finish installing this update: {error}")));
                }
            }
        }
    }
}

fn complete(directory: &Path) -> Result<Completion, String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;
    runtime
        .block_on(windows::complete_install(cielon_cli::DEFAULT_EDGE_URL, directory, APP_VERSION))
        .map_err(|error| format!("{error:#}"))
}

fn run_installed(directory: &Path, args: &[String], version: &str) -> Failed {
    let installed = directory.join("cielon.exe");
    match std::process::Command::new(&installed).args(args).status() {
        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
        Err(error) => Failed(format!("Cielon {version} is installed, but couldn't start: {error}")),
    }
}

fn ask_to_retry(error: &str) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        IDRETRY, MB_ICONERROR, MB_RETRYCANCEL, MB_SETFOREGROUND, MessageBoxW,
    };
    let text = format!(
        "Cielon couldn't finish installing its update.\n\n{error}\n\nCheck your internet connection and choose Retry. Nothing was removed: if you cancel, Cielon tries again the next time it opens."
    );
    let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let (text, caption) = (wide(&text), wide("Cielon"));
    let answer = unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            caption.as_ptr(),
            MB_RETRYCANCEL | MB_ICONERROR | MB_SETFOREGROUND,
        )
    };
    answer == IDRETRY
}

/// Show a fatal missing-files dialog when a packaged Windows executable is
/// launched without its `beta\<version>\ui` folder (e.g. a standalone `.exe`
/// or `cielon.exe` run directly from inside an unextracted ZIP).
pub fn show_missing_files(message: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MessageBoxW,
    };
    let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let (text, caption) = (wide(message), wide("Cielon"));
    // SAFETY: both are NUL-terminated UTF-16 strings that outlive the call.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            caption.as_ptr(),
            MB_OK | MB_ICONERROR | MB_SETFOREGROUND,
        );
    }
}
