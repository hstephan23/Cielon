use std::ffi::OsString;
use std::path::PathBuf;

pub fn data_dir() -> PathBuf {
    resolve_data_dir(|name| std::env::var_os(name))
}

pub fn resolve_data_dir(mut env: impl FnMut(&str) -> Option<OsString>) -> PathBuf {
    // Do not inherit an enclosing agent session's private profile or migrate it.
    if cfg!(feature = "community") {
        let root = env("HOME").filter(|h| !h.is_empty()).expect("HOME not set");
        return PathBuf::from(root).join(".cielon-community");
    }
    if let Some(dir) = env("CIELON_DATA_DIR") {
        return PathBuf::from(dir);
    }
    #[cfg(windows)]
    {
        let local = env("LOCALAPPDATA")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                env("USERPROFILE")
                    .filter(|value| !value.is_empty())
                    .map(|home| PathBuf::from(home).join("AppData").join("Local"))
            })
            .expect("LOCALAPPDATA and USERPROFILE not set; set CIELON_DATA_DIR");
        local.join("Cielon")
    }
    #[cfg(not(windows))]
    {
        let home = PathBuf::from(env("HOME").expect("HOME not set"));
        // Never migrate or share another app's profile, even if it is the only one present.
        home.join(".cielon-app")
    }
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
        let dir = resolve(&[("HOME", "/example"), ("CIELON_DATA_DIR", "/example/.cielon")]);
        assert_eq!(dir, PathBuf::from("/example/.cielon-community"));
        for other in ["27664", "27654", "27871"] {
            assert_eq!(crate::ipc_port_from(Some(other)), 27674);
        }
        assert!(crate::workos_client_id_from_env(&None).is_none());
    }

    #[cfg(all(not(windows), not(feature = "community")))]
    #[test]
    fn standard_profile_never_imports_other_installs() {
        let home = tempfile::tempdir().unwrap();
        for name in [".zeron", ".comet-native", ".cielon", ".cielon-community"] {
            std::fs::create_dir(home.path().join(name)).unwrap();
            let dir = resolve(&[("HOME", home.path().to_str().unwrap()), ("ZERON_DATA_DIR", "foreign")]);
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

    #[cfg(windows)]
    #[test]
    fn explorer_launch_without_home_uses_local_app_data() {
        assert_eq!(
            resolve(&[("LOCALAPPDATA", r"C:\Users\Test User\AppData\Local")]),
            PathBuf::from(r"C:\Users\Test User\AppData\Local\Cielon"),
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_profile_fallback_handles_unicode_and_apostrophes() {
        assert_eq!(
            resolve(&[("USERPROFILE", r"C:\Users\O'Brien 日本語")]),
            PathBuf::from(r"C:\Users\O'Brien 日本語\AppData\Local\Cielon"),
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_default_does_not_depend_on_shell_home() {
        assert_eq!(
            resolve(&[("HOME", r"D:\msys-home"), ("LOCALAPPDATA", r"C:\Local")]),
            PathBuf::from(r"C:\Local\Cielon"),
        );
    }
}
