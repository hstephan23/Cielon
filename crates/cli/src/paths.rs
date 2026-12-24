use std::ffi::OsString;
#[cfg(feature = "selfhost")]
use std::path::Path;
use std::path::PathBuf;

pub const UNIX_DATA_FOLDER: &str = if cfg!(feature = "community") {
    ".cielon-community"
} else if cfg!(feature = "selfhost") {
    ".cielon"
} else {
    ".cielon-app"
};

#[cfg(windows)]
const DATA_FOLDER: &str = if cfg!(feature = "community") {
    "Cielon Community"
} else if cfg!(feature = "selfhost") {
    "Cielon Selfhost"
} else {
    "Cielon"
};
#[cfg(not(windows))]
const DATA_FOLDER: &str = UNIX_DATA_FOLDER;

#[cfg(all(feature = "selfhost", windows))]
const LEGACY_FOLDER: &str = "Zeron - TCD Edition";
#[cfg(all(feature = "selfhost", not(windows)))]
const LEGACY_FOLDER: &str = ".zeron-tcd";

pub fn data_dir() -> PathBuf {
    resolve_data_dir(|name| std::env::var_os(name))
}

pub fn resolve_data_dir(mut env: impl FnMut(&str) -> Option<OsString>) -> PathBuf {
    // Do not inherit an enclosing agent session's private profile or migrate it.
    if cfg!(feature = "community") {
        #[cfg(windows)]
        let root = env("LOCALAPPDATA")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                env("USERPROFILE")
                    .filter(|value| !value.is_empty())
                    .map(|home| PathBuf::from(home).join("AppData").join("Local"))
            })
            .expect("no user data directory; set LOCALAPPDATA or USERPROFILE");
        #[cfg(windows)]
        return root.join(DATA_FOLDER);
        #[cfg(not(windows))]
        let root = env("HOME").filter(|h| !h.is_empty()).expect("HOME not set");
        #[cfg(not(windows))]
        return PathBuf::from(root).join(".cielon-community");
    }
    let explicit = env("CIELON_DATA_DIR")
        .filter(|value| !value.is_empty())
        .or_else(|| {
            // Preserve custom paths on upgrades of the private edition only.
            if cfg!(feature = "selfhost") {
                env("ZERON_DATA_DIR").filter(|value| !value.is_empty())
            } else {
                None
            }
        })
        .map(PathBuf::from);
    #[cfg(windows)]
    let base = env("LOCALAPPDATA")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            env("USERPROFILE")
                .filter(|value| !value.is_empty())
                .map(|home| PathBuf::from(home).join("AppData").join("Local"))
        });
    #[cfg(not(windows))]
    let base = env("HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);

    if let Some(dir) = explicit {
        // An older self-hosted engine exports its default to every child process.
        #[cfg(feature = "selfhost")]
        if let Some(base) = base.as_deref()
            && dir == base.join(LEGACY_FOLDER)
        {
            return selfhost_dir(base, true);
        }
        return dir;
    }
    let base = base.expect("no user data directory; set CIELON_DATA_DIR");
    #[cfg(feature = "selfhost")]
    {
        selfhost_dir(&base, false)
    }
    #[cfg(not(feature = "selfhost"))]
    {
        base.join(DATA_FOLDER)
    }
}

#[cfg(feature = "selfhost")]
fn selfhost_dir(base: &Path, explicit_legacy: bool) -> PathBuf {
    let dir = base.join(DATA_FOLDER);
    let old = base.join(LEGACY_FOLDER);
    if !old.is_dir() {
        return dir;
    }
    // Never combine two profiles or replace a user-managed symlink.
    if dir.is_dir() {
        if explicit_legacy
            && !old
                .read_link()
                .is_ok_and(|link| link == Path::new(DATA_FOLDER))
        {
            return old;
        }
        return dir;
    }
    if old.is_symlink() || dir.symlink_metadata().is_ok() {
        return old;
    }
    if let Err(err) = migrate_profile(&old, &dir) {
        eprintln!(
            "Cielon: could not move {} to {} ({err}), using the existing profile",
            old.display(),
            dir.display()
        );
        return old;
    }
    dir
}

#[cfg(all(feature = "selfhost", any(target_os = "macos", target_os = "linux")))]
fn migrate_profile(old: &Path, dir: &Path) -> std::io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let from = CString::new(old.as_os_str().as_bytes())?;
    let to = CString::new(dir.as_os_str().as_bytes())?;
    // Reserve the new name without replacing anything. The swap moves this relative
    // link to the old name in the same operation that moves the directory, so
    // running engines and absolute paths in saved chats keep resolving throughout.
    std::os::unix::fs::symlink(DATA_FOLDER, dir)?;
    #[cfg(target_os = "macos")]
    let result = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_SWAP) };
    #[cfg(target_os = "linux")]
    let result = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_EXCHANGE as libc::c_uint,
        )
    };
    if result != 0 {
        let err = std::io::Error::last_os_error();
        if dir
            .read_link()
            .is_ok_and(|link| link == Path::new(DATA_FOLDER))
        {
            let _ = std::fs::remove_file(dir);
        }
        return Err(err);
    }
    Ok(())
}

#[cfg(all(
    feature = "selfhost",
    not(any(target_os = "macos", target_os = "linux"))
))]
fn migrate_profile(old: &Path, dir: &Path) -> std::io::Result<()> {
    if cielon_launch::data_dir_held(old) || cielon_launch::any_profile_held(old).is_some() {
        return Err(std::io::Error::other(
            "the previous engine is still running",
        ));
    }
    std::fs::rename(old, dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resolve(vars: &[(&str, &str)]) -> PathBuf {
        resolve_data_dir(|name| {
            vars.iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.into())
        })
    }

    #[cfg(feature = "community")]
    #[test]
    fn community_ignores_inherited_paths_and_ports() {
        #[cfg(windows)]
        let (dir, expected) = (
            resolve(&[
                ("LOCALAPPDATA", r"C:\Local"),
                ("CIELON_DATA_DIR", r"C:\Local\Cielon Selfhost"),
            ]),
            PathBuf::from(r"C:\Local\Cielon Community"),
        );
        #[cfg(not(windows))]
        let (dir, expected) = (
            resolve(&[("HOME", "/example"), ("CIELON_DATA_DIR", "/example/.cielon")]),
            PathBuf::from("/example/.cielon-community"),
        );
        assert_eq!(dir, expected);
        for other in ["27664", "27654", "27871"] {
            assert_eq!(crate::ipc_port_from(Some(other)), 27674);
        }
        assert!(crate::workos_client_id_from_env(&None).is_none());
    }

    #[cfg(all(not(windows), not(feature = "community"), not(feature = "selfhost")))]
    #[test]
    fn standard_profile_never_imports_other_installs() {
        let home = tempfile::tempdir().unwrap();
        for name in [".zeron", ".comet-native", ".cielon", ".cielon-community"] {
            std::fs::create_dir(home.path().join(name)).unwrap();
            let dir = resolve(&[
                ("HOME", home.path().to_str().unwrap()),
                ("ZERON_DATA_DIR", "foreign"),
            ]);
            assert_eq!(dir, home.path().join(".cielon-app"));
            assert!(home.path().join(name).exists());
            assert!(!dir.exists());
        }
    }

    #[cfg(not(feature = "community"))]
    #[test]
    fn explicit_data_dir_needs_no_home() {
        assert_eq!(
            resolve(&[("CIELON_DATA_DIR", "custom data")]),
            PathBuf::from("custom data")
        );
    }

    #[test]
    fn empty_data_dir_env_falls_back_to_user_profile() {
        #[cfg(windows)]
        let (dir, expected) = (
            resolve(&[
                ("CIELON_DATA_DIR", ""),
                ("ZERON_DATA_DIR", ""),
                ("LOCALAPPDATA", r"C:\Local"),
            ]),
            PathBuf::from(r"C:\Local").join(DATA_FOLDER),
        );
        #[cfg(not(windows))]
        let (dir, expected) = (
            resolve(&[
                ("CIELON_DATA_DIR", ""),
                ("ZERON_DATA_DIR", ""),
                ("HOME", "/example"),
            ]),
            PathBuf::from("/example").join(if cfg!(feature = "community") {
                ".cielon-community"
            } else {
                DATA_FOLDER
            }),
        );
        assert_eq!(dir, expected);
    }

    #[cfg(all(not(windows), not(feature = "community")))]
    #[test]
    #[should_panic(expected = "no user data directory")]
    fn empty_home_and_data_dir_does_not_resolve_relative_to_cwd() {
        let _ = resolve(&[("CIELON_DATA_DIR", ""), ("ZERON_DATA_DIR", ""), ("HOME", "")]);
    }

    #[cfg(all(feature = "selfhost", any(target_os = "macos", target_os = "linux")))]
    #[test]
    fn selfhost_migrates_legacy_profile_atomically() {
        use std::os::unix::fs::MetadataExt;
        let home = tempfile::tempdir().unwrap();
        let old = home.path().join(LEGACY_FOLDER);
        let dir = home.path().join(DATA_FOLDER);
        std::fs::create_dir(&old).unwrap();
        std::fs::write(old.join("session.json"), "fixture").unwrap();
        let inode = old.metadata().unwrap().ino();
        let lock = std::fs::File::create(old.join("engine.lock")).unwrap();
        lock.lock().unwrap();
        let vars = |k: &str| match k {
            "HOME" => Some(home.path().into()),
            "ZERON_DATA_DIR" => Some(old.clone().into_os_string()),
            _ => None,
        };
        assert_eq!(resolve_data_dir(vars), dir);
        assert_eq!(resolve_data_dir(vars), dir);
        assert_eq!(dir.metadata().unwrap().ino(), inode);
        assert_eq!(old.read_link().unwrap(), Path::new(DATA_FOLDER));
        assert!(cielon_launch::data_dir_held(&dir));
        assert!(cielon_launch::data_dir_held(&old));
        assert_eq!(std::fs::read(dir.join("session.json")).unwrap(), b"fixture");
    }

    #[cfg(feature = "selfhost")]
    #[test]
    fn separate_profiles_are_never_merged_or_replaced() {
        let home = tempfile::tempdir().unwrap();
        let old = home.path().join(LEGACY_FOLDER);
        let dir = home.path().join(DATA_FOLDER);
        std::fs::create_dir(&old).unwrap();
        std::fs::write(old.join("device-id"), "old").unwrap();
        std::fs::create_dir(&dir).unwrap();
        assert_eq!(selfhost_dir(home.path(), false), dir);
        assert_eq!(selfhost_dir(home.path(), true), old);
        assert!(!dir.join("device-id").exists());
        assert!(old.join("device-id").is_file());
    }

    #[cfg(windows)]
    #[test]
    fn explorer_launch_without_home_uses_local_app_data() {
        assert_eq!(
            resolve(&[("LOCALAPPDATA", r"C:\Users\Test User\AppData\Local")]),
            PathBuf::from(r"C:\Users\Test User\AppData\Local").join(DATA_FOLDER),
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_profile_fallback_handles_unicode_and_apostrophes() {
        assert_eq!(
            resolve(&[("USERPROFILE", r"C:\Users\O'Brien 日本語")]),
            PathBuf::from(r"C:\Users\O'Brien 日本語\AppData\Local").join(DATA_FOLDER),
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_default_does_not_depend_on_shell_home() {
        assert_eq!(
            resolve(&[("HOME", r"D:\msys-home"), ("LOCALAPPDATA", r"C:\Local")]),
            PathBuf::from(r"C:\Local").join(DATA_FOLDER),
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_edition_uses_expected_data_folder() {
        if cfg!(feature = "community") {
            assert_eq!(DATA_FOLDER, "Cielon Community");
        } else if cfg!(feature = "selfhost") {
            assert_eq!(DATA_FOLDER, "Cielon Selfhost");
        } else {
            assert_eq!(DATA_FOLDER, "Cielon");
        }
    }

    #[test]
    fn unix_data_folder_matches_edition() {
        if cfg!(feature = "community") {
            assert_eq!(UNIX_DATA_FOLDER, ".cielon-community");
        } else if cfg!(feature = "selfhost") {
            assert_eq!(UNIX_DATA_FOLDER, ".cielon");
        } else {
            assert_eq!(UNIX_DATA_FOLDER, ".cielon-app");
        }
    }
}
