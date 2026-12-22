use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, bail};

use cielon_update::LAUNCHD_LABEL;
const SYSTEMD_UNIT: &str = "cielon.service";

const CAPTURED_ENV: &[&str] = &[
    "PATH",
    "CIELON_DATA_DIR",
    "CIELON_EDGE_URL",
    "CIELON_EDGE_TOKEN",
    "CIELON_ORG_ID",
    "CIELON_WORKOS_CLIENT_ID",
    "CIELON_WORKOS_API_BASE",
    "CIELON_IPC_PORT",
    "CIELON_CALLBACK_PORT",
    "CIELON_HARNESS",
    "CIELON_DEVICE_NAME",
    "ZERON_HARNESS",
    "ZERON_DEVICE_NAME",
    "RUST_LOG",
];

pub fn install(data_dir: &Path) -> anyhow::Result<()> {
    let exe = std::env::current_exe().context("resolving the cielon executable path")?;
    let env = captured_env();
    if cfg!(target_os = "macos") {
        let plist = launchd_plist_path()?;
        let contents = render_launchd_plist(&exe, &env, &data_dir.join("daemon.log"))?;
        std::fs::create_dir_all(plist.parent().expect("LaunchAgents parent"))?;
        std::fs::create_dir_all(data_dir)?;
        let _ = run_quiet("launchctl", &["bootout", &launchd_service_target()?]);
        write_private_file(&plist, &contents)?;
        run(
            "launchctl",
            &["bootstrap", &launchd_domain()?, &plist.to_string_lossy()],
        )?;
        println!(
            "Installed and started {LAUNCHD_LABEL} ({}).",
            plist.display()
        );
    } else if cfg!(target_os = "linux") {
        let unit = systemd_unit_path()?;
        let contents = render_systemd_unit(&exe, &env)?;
        std::fs::create_dir_all(unit.parent().expect("systemd user dir"))?;
        write_private_file(&unit, &contents)?;
        run("systemctl", &["--user", "daemon-reload"])?;
        run("systemctl", &["--user", "enable", "--now", SYSTEMD_UNIT])?;
        println!("Installed and started {SYSTEMD_UNIT} ({}).", unit.display());
        println!(
            "For start-at-boot without an active login session (VPS): loginctl enable-linger $USER"
        );
    } else {
        bail!("cielon daemon is only supported on macOS (launchd) and Linux (systemd)");
    }
    println!(
        "Without a saved account the engine stays local-only; sign-in and restart are optional for sync."
    );
    println!(
        "Logs: {}",
        if cfg!(target_os = "macos") {
            format!("{}", data_dir.join("daemon.log").display())
        } else {
            format!("journalctl --user -u {SYSTEMD_UNIT}")
        }
    );
    Ok(())
}

pub fn uninstall() -> anyhow::Result<()> {
    if cfg!(target_os = "macos") {
        let _ = run_quiet("launchctl", &["bootout", &launchd_service_target()?]);
        let plist = launchd_plist_path()?;
        match std::fs::remove_file(&plist) {
            Ok(()) => println!("Removed {}.", plist.display()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                println!("Not installed.")
            }
            Err(err) => return Err(err.into()),
        }
    } else if cfg!(target_os = "linux") {
        let _ = run_quiet("systemctl", &["--user", "disable", "--now", SYSTEMD_UNIT]);
        let unit = systemd_unit_path()?;
        match std::fs::remove_file(&unit) {
            Ok(()) => {
                run("systemctl", &["--user", "daemon-reload"])?;
                println!("Removed {}.", unit.display());
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                println!("Not installed.")
            }
            Err(err) => return Err(err.into()),
        }
    } else {
        bail!("cielon daemon is only supported on macOS (launchd) and Linux (systemd)");
    }
    Ok(())
}

pub fn start() -> anyhow::Result<()> {
    if cfg!(target_os = "macos") {
        let plist = launchd_plist_path()?;
        if !plist.exists() {
            bail!("not installed — run `cielon daemon install` first");
        }
        let _ = run_quiet(
            "launchctl",
            &["bootstrap", &launchd_domain()?, &plist.to_string_lossy()],
        );
        run("launchctl", &["kickstart", &launchd_service_target()?])?;
    } else if cfg!(target_os = "linux") {
        run("systemctl", &["--user", "start", SYSTEMD_UNIT])?;
    } else {
        bail!("cielon daemon is only supported on macOS (launchd) and Linux (systemd)");
    }
    println!("Started.");
    Ok(())
}

pub fn stop() -> anyhow::Result<()> {
    if cfg!(target_os = "macos") {
        run("launchctl", &["bootout", &launchd_service_target()?])?;
    } else if cfg!(target_os = "linux") {
        run("systemctl", &["--user", "stop", SYSTEMD_UNIT])?;
    } else {
        bail!("cielon daemon is only supported on macOS (launchd) and Linux (systemd)");
    }
    println!("Stopped.");
    Ok(())
}

pub fn restart() -> anyhow::Result<()> {
    if cfg!(target_os = "macos") {
        if run_quiet(
            "launchctl",
            &["kickstart", "-k", &launchd_service_target()?],
        )
        .is_err()
        {
            return start();
        }
        println!("Restarted.");
        Ok(())
    } else if cfg!(target_os = "linux") {
        run("systemctl", &["--user", "restart", SYSTEMD_UNIT])?;
        println!("Restarted.");
        Ok(())
    } else {
        bail!("cielon daemon is only supported on macOS (launchd) and Linux (systemd)");
    }
}

pub fn status() -> anyhow::Result<()> {
    if cfg!(target_os = "macos") {
        let output = Command::new("launchctl")
            .args(["print", &launchd_service_target()?])
            .output()
            .context("running launchctl")?;
        if !output.status.success() {
            println!(
                "{LAUNCHD_LABEL}: not loaded{}",
                if launchd_plist_path()?.exists() {
                    " (installed — `cielon daemon start`)"
                } else {
                    " (not installed — `cielon daemon install`)"
                }
            );
            return Ok(());
        }
        let text = String::from_utf8_lossy(&output.stdout);
        println!("{LAUNCHD_LABEL}: loaded");
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("state = ")
                || trimmed.starts_with("pid = ")
                || trimmed.starts_with("last exit code = ")
            {
                println!("  {trimmed}");
            }
        }
        Ok(())
    } else if cfg!(target_os = "linux") {
        let _ = Command::new("systemctl")
            .args(["--user", "--no-pager", "status", SYSTEMD_UNIT])
            .status()
            .context("running systemctl")?;
        Ok(())
    } else {
        bail!("cielon daemon is only supported on macOS (launchd) and Linux (systemd)");
    }
}

fn captured_env() -> Vec<(String, String)> {
    CAPTURED_ENV
        .iter()
        .filter_map(|key| std::env::var(key).ok().map(|v| (key.to_string(), v)))
        .collect()
}

fn write_private_file(path: &Path, contents: &str) -> anyhow::Result<()> {
    use std::io::Write as _;
    let dir = path.parent().context("service file has no parent directory")?;
    let name = path
        .file_name()
        .context("service file has no file name")?
        .to_string_lossy();
    let tmp = dir.join(format!(".{name}.tmp-{}", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    let result = (|| -> std::io::Result<()> {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            opts.mode(0o600);
        }
        let mut file = opts.open(&tmp)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
        file.write_all(contents.as_bytes())?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result.with_context(|| format!("writing {}", path.display()))
}

fn validate_no_newlines(label: &str, value: &str) -> anyhow::Result<()> {
    if value.contains(['\n', '\r', '\0']) {
        bail!("{label} cannot contain newline or NUL characters");
    }
    Ok(())
}

fn escape_systemd_quoted(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('%', "%%")
}

fn render_systemd_unit(exe: &Path, env: &[(String, String)]) -> anyhow::Result<String> {
    let exe_str = exe.to_string_lossy();
    validate_no_newlines("executable path", &exe_str)?;
    let mut unit = String::from(
        "[Unit]\nDescription=Cielon headless engine\nAfter=network-online.target\nStartLimitIntervalSec=60\nStartLimitBurst=5\n\n[Service]\n",
    );
    for (key, value) in env {
        validate_no_newlines("environment variable name", key)?;
        validate_no_newlines(&format!("environment variable {key}"), value)?;
        let value = escape_systemd_quoted(value);
        unit.push_str(&format!("Environment=\"{key}={value}\"\n"));
    }
    let data_folder = crate::paths::UNIX_DATA_FOLDER;
    unit.push_str(&format!(
        "ExecStart=\"{}\" headless\nRestart=on-failure\nRestartSec=5\nEnvironmentFile=-%h/{data_folder}/env\n\n[Install]\nWantedBy=default.target\n",
        systemd_exec_path(exe)
    ));
    Ok(unit)
}

fn systemd_exec_path(exe: &Path) -> String {
    exec_path_for(exe, std::env::var_os("HOME").filter(|v| !v.is_empty()).map(PathBuf::from).as_deref())
}

fn exec_path_for(exe: &Path, home: Option<&Path>) -> String {
    let data_folder = crate::paths::UNIX_DATA_FOLDER;
    let installed = home
        .map(|home| home.join(data_folder).join("app"))
        .is_some_and(|app_root| exe.starts_with(app_root));
    if installed {
        format!("%h/{data_folder}/app/current/cielon")
    } else {
        escape_systemd_quoted(&exe.to_string_lossy())
    }
}

fn render_launchd_plist(
    exe: &Path,
    env: &[(String, String)],
    log: &Path,
) -> anyhow::Result<String> {
    let exe_str = exe.to_string_lossy();
    let log_str = log.to_string_lossy();
    validate_no_newlines("executable path", &exe_str)?;
    validate_no_newlines("daemon log path", &log_str)?;
    let mut env_dict = String::new();
    for (key, value) in env {
        validate_no_newlines("environment variable name", key)?;
        validate_no_newlines(&format!("environment variable {key}"), value)?;
        env_dict.push_str(&format!(
            "      <key>{}</key><string>{}</string>\n",
            xml_escape(key),
            xml_escape(value)
        ));
    }
    Ok(format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
  <dict>
    <key>Label</key><string>{label}</string>
    <key>ProgramArguments</key>
    <array>
      <string>{exe}</string>
      <string>headless</string>
    </array>
    <key>EnvironmentVariables</key>
    <dict>
{env_dict}    </dict>
    <key>RunAtLoad</key><true/>
    <key>KeepAlive</key>
    <dict>
      <key>SuccessfulExit</key><false/>
    </dict>
    <key>ThrottleInterval</key><integer>30</integer>
    <key>StandardOutPath</key><string>{log}</string>
    <key>StandardErrorPath</key><string>{log}</string>
  </dict>
</plist>
"#,
        label = LAUNCHD_LABEL,
        exe = xml_escape(&exe_str),
        env_dict = env_dict,
        log = xml_escape(&log_str),
    ))
}

fn xml_escape(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn home_dir() -> anyhow::Result<PathBuf> {
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .context("HOME not set")
}

fn launchd_plist_path() -> anyhow::Result<PathBuf> {
    Ok(home_dir()?
        .join("Library/LaunchAgents")
        .join(format!("{LAUNCHD_LABEL}.plist")))
}

fn systemd_unit_path_from(
    xdg_config_home: Option<&std::ffi::OsStr>,
    home: Option<&std::ffi::OsStr>,
) -> anyhow::Result<PathBuf> {
    let config = match xdg_config_home.filter(|v| !v.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => PathBuf::from(home.filter(|v| !v.is_empty()).context("HOME not set")?)
            .join(".config"),
    };
    Ok(config.join("systemd/user").join(SYSTEMD_UNIT))
}

fn systemd_unit_path() -> anyhow::Result<PathBuf> {
    systemd_unit_path_from(
        std::env::var_os("XDG_CONFIG_HOME").as_deref(),
        std::env::var_os("HOME").as_deref(),
    )
}

fn launchd_domain() -> anyhow::Result<String> {
    let output = Command::new("id").arg("-u").output().context("id -u")?;
    let uid = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if uid.is_empty() {
        bail!("could not determine the current uid");
    }
    Ok(format!("gui/{uid}"))
}

fn launchd_service_target() -> anyhow::Result<String> {
    Ok(format!("{}/{LAUNCHD_LABEL}", launchd_domain()?))
}

fn run(program: &str, args: &[&str]) -> anyhow::Result<()> {
    println!("$ {program} {}", args.join(" "));
    let output = Command::new(program)
        .args(args)
        .output()
        .with_context(|| format!("running {program}"))?;
    if !output.status.success() {
        bail!(
            "{program} {} failed ({}): {}",
            args.join(" "),
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

fn run_quiet(program: &str, args: &[&str]) -> anyhow::Result<()> {
    let output = Command::new(program)
        .args(args)
        .output()
        .with_context(|| format!("running {program}"))?;
    if !output.status.success() {
        bail!("{program} failed ({})", output.status);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systemd_unit_shape() {
        let unit = render_systemd_unit(
            Path::new("/usr/local/bin/cielon"),
            &[
                ("PATH".into(), "/usr/bin:/bin".into()),
                ("CIELON_EDGE_URL".into(), "https://edge.example/%2Fpath".into()),
                ("RUST_LOG".into(), "info,zeron=\"debug\"".into()),
            ],
        )
        .unwrap();
        assert!(unit.contains("ExecStart=\"/usr/local/bin/cielon\" headless\n"));
        assert!(unit.contains("Environment=\"PATH=/usr/bin:/bin\"\n"));
        assert!(unit.contains("Environment=\"CIELON_EDGE_URL=https://edge.example/%%2Fpath\"\n"));
        assert!(unit.contains("Environment=\"RUST_LOG=info,zeron=\\\"debug\\\"\"\n"));
        assert!(unit.contains("StartLimitIntervalSec=60\n"));
        assert!(unit.contains("StartLimitBurst=5\n"));
        assert!(unit.contains("Restart=on-failure"));
        assert!(!unit.contains("session.json"));
        assert!(!unit.contains("ConditionPathExists"));
        assert!(unit.contains(&format!(
            "EnvironmentFile=-%h/{}/env",
            crate::paths::UNIX_DATA_FOLDER
        )));
        assert!(unit.contains("WantedBy=default.target"));
    }

    #[test]
    fn systemd_unit_quotes_exec_start_and_rejects_newlines() {
        let spaced = render_systemd_unit(
            Path::new("/opt/my dir/100%/cielon"),
            &[("CIELON_EDGE_TOKEN".into(), "tok%h".into())],
        )
        .unwrap();
        assert!(spaced.contains("ExecStart=\"/opt/my dir/100%%/cielon\" headless\n"));
        assert!(spaced.contains("Environment=\"CIELON_EDGE_TOKEN=tok%%h\"\n"));

        for bad in ["line1\nExecStartPost=/bin/sh", "line1\rline2"] {
            assert!(
                render_systemd_unit(
                    Path::new("/usr/local/bin/cielon"),
                    &[("CIELON_EDGE_TOKEN".into(), bad.into())],
                )
                .is_err()
            );
            assert!(
                render_launchd_plist(
                    Path::new("/usr/local/bin/cielon"),
                    &[("CIELON_EDGE_TOKEN".into(), bad.into())],
                    Path::new("/tmp/daemon.log"),
                )
                .is_err()
            );
        }
        assert!(render_systemd_unit(Path::new("/tmp/a\nb/cielon"), &[]).is_err());
    }

    #[test]
    fn systemd_unit_path_ignores_empty_xdg_config_home() {
        use std::ffi::OsStr;
        let expected = PathBuf::from("/home/u")
            .join(".config")
            .join("systemd/user")
            .join(SYSTEMD_UNIT);
        assert_eq!(
            systemd_unit_path_from(Some(OsStr::new("")), Some(OsStr::new("/home/u"))).unwrap(),
            expected
        );
        assert_eq!(
            systemd_unit_path_from(None, Some(OsStr::new("/home/u"))).unwrap(),
            expected
        );
        assert_eq!(
            systemd_unit_path_from(Some(OsStr::new("/custom/cfg")), Some(OsStr::new("/home/u")))
                .unwrap(),
            PathBuf::from("/custom/cfg")
                .join("systemd/user")
                .join(SYSTEMD_UNIT)
        );
    }

    #[cfg(unix)]
    #[test]
    fn write_private_file_enforces_0600_permissions() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cielon.service");
        std::fs::write(&path, "old").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();

        write_private_file(&path, "Environment=\"CIELON_EDGE_TOKEN=secret\"\n").unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "Environment=\"CIELON_EDGE_TOKEN=secret\"\n"
        );
    }

    #[test]
    fn curl_installer_always_starts_the_local_capable_service() {
        let installer = include_str!("../../../edge/src/install.sh").replace("\r\n", "\n");
        assert!(!installer.contains("session.json"));
        assert!(installer.contains("StartLimitIntervalSec=60\n"));
        assert!(installer.contains("StartLimitBurst=5\n"));
        assert!(installer.contains("systemctl --user enable cielon"));
        assert!(installer.contains("systemctl --user restart cielon"));
    }

    #[test]
    fn installed_exe_uses_the_current_symlink() {
        let folder = crate::paths::UNIX_DATA_FOLDER;
        let installed = PathBuf::from("/home/u").join(folder).join("app/0.3.0/cielon");
        assert_eq!(
            exec_path_for(&installed, Some(Path::new("/home/u"))),
            format!("%h/{folder}/app/current/cielon")
        );
        assert_eq!(
            exec_path_for(
                Path::new("/src/target/debug/cielon"),
                Some(Path::new("/home/u"))
            ),
            "/src/target/debug/cielon"
        );
    }

    #[test]
    fn launchd_plist_shape() {
        let plist = render_launchd_plist(
            Path::new("/Users/x/cielon & co/cielon"),
            &[("CIELON_EDGE_URL".into(), "https://e?a=1&b=2".into())],
            Path::new("/Users/x/.cielon-app/daemon.log"),
        )
        .unwrap();
        assert!(plist.contains(&format!(
            "<key>Label</key><string>{}</string>",
            cielon_update::LAUNCHD_LABEL
        )));
        assert!(plist.contains("<string>/Users/x/cielon &amp; co/cielon</string>"));
        assert!(plist.contains("<string>https://e?a=1&amp;b=2</string>"));
        assert!(plist.contains("<string>headless</string>"));
        assert!(plist.contains("<key>SuccessfulExit</key><false/>"));
        assert!(
            plist.contains("<key>StandardOutPath</key><string>/Users/x/.cielon-app/daemon.log</string>")
        );
    }
}
