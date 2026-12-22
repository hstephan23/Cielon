use std::path::{Path, PathBuf};
use std::process::Command;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("zgx-cli-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn cielon_in(dir: &Path) -> PathBuf {
    let link = dir.join(format!("cielon{}", std::env::consts::EXE_SUFFIX));
    std::fs::hard_link(env!("CARGO_BIN_EXE_cielon-zgx"), &link)
        .or_else(|_| std::fs::copy(env!("CARGO_BIN_EXE_cielon-zgx"), &link).map(|_| ()))
        .unwrap();
    link
}

#[test]
fn every_subcommand_s_help_is_the_shared_command_line_s() {
    let dir = scratch("help");
    let cielon = cielon_in(&dir);
    let version = env!("ZERON_APP_VERSION");
    for path in cielon_cli::subcommand_paths(version) {
        let out = Command::new(&cielon)
            .args(&path)
            .arg("--help")
            .env("CIELON_DATA_DIR", &dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "{path:?}: {out:?}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout)
                .trim_end()
                .replace("Usage: cielon.exe ", "Usage: cielon "),
            cielon_cli::help_for(version, &path).trim_end(),
            "cielon {} --help",
            path.join(" ")
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn version_is_cielon_and_this_build_s() {
    let out = Command::new(env!("CARGO_BIN_EXE_cielon-zgx")).arg("--version").output().unwrap();
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        format!("cielon {}", env!("ZERON_APP_VERSION"))
    );
}

#[cfg(unix)]
#[test]
fn the_engine_s_subcommands_run_in_the_helper_beside_the_app() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = scratch("helper");
    let cielon = cielon_in(&dir);
    let heard = dir.join("heard");
    let helper = dir.join(cielon_launch::ENGINE_EXECUTABLES[0]);
    std::fs::write(&helper, format!("#!/bin/sh\necho \"$@\" > '{}'\nexit 7\n", heard.display())).unwrap();
    std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).unwrap();
    let status = Command::new(&cielon).args(["plugin", "list"]).env("CIELON_DATA_DIR", &dir).status().unwrap();
    assert_eq!(status.code(), Some(7));
    assert_eq!(std::fs::read_to_string(&heard).unwrap().trim(), "plugin list");
    std::fs::remove_file(&helper).unwrap();
    let out = Command::new(&cielon).arg("status").env("CIELON_DATA_DIR", &dir).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("couldn't start the engine"), "{out:?}");
    let _ = std::fs::remove_dir_all(&dir);
}
