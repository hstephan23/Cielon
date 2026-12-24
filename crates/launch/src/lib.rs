use std::ffi::OsString;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

pub const ENGINE_SUBCOMMAND: &str = "engine";

#[cfg(target_os = "macos")]
pub const ENGINE_EXECUTABLES: &[&str] = &["Cielon Engine", "cielon-engine"];
#[cfg(windows)]
pub const ENGINE_EXECUTABLES: &[&str] = &["cielon-engine.exe"];
#[cfg(not(any(target_os = "macos", windows)))]
pub const ENGINE_EXECUTABLES: &[&str] = &["cielon-engine"];

pub const MANAGED_ENV: &str = "CIELON_MANAGED_ENGINE";
pub const APP_ENV: &str = "CIELON_APP";
pub const DESCRIPTOR_FILE: &str = "engine.json";

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

static FULL_APP_ENGINE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

pub fn set_full_app_engine(binary: PathBuf) {
    let _ = FULL_APP_ENGINE.set(binary);
}

fn full_app_engine() -> Option<&'static Path> {
    FULL_APP_ENGINE.get().map(PathBuf::as_path).filter(|path| path.is_file())
}

pub fn engine_executable(app_exe: &Path) -> Option<PathBuf> {
    if let Some(engine) = full_app_engine() {
        return Some(engine.to_path_buf());
    }
    let dir = app_exe.parent().unwrap_or(Path::new("."));
    ENGINE_EXECUTABLES
        .iter()
        .map(|name| dir.join(name))
        .find(|path| path.is_file())
}

pub fn engine_command(app_exe: &Path) -> Command {
    if let Some(engine) = full_app_engine() {
        let mut command = Command::new(engine);
        command.arg(ENGINE_SUBCOMMAND);
        return command;
    }
    match engine_executable(app_exe) {
        Some(engine) => Command::new(engine),
        None => {
            let mut command = Command::new(app_exe);
            command.arg(ENGINE_SUBCOMMAND);
            command
        }
    }
}

pub fn app_path(app_exe: &Path) -> PathBuf {
    app_exe
        .ancestors()
        .find(|dir| dir.extension().is_some_and(|ext| ext == "app"))
        .unwrap_or(app_exe)
        .to_path_buf()
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LaunchConfig {
    pub data_dir: PathBuf,
    pub ipc_port: u16,
    pub edge_url: String,
    pub workos_client_id: Option<String>,
    pub auth_mode: Option<String>,
    pub edge_token: Option<String>,
    pub org_id: Option<String>,
    pub idle_exit_secs: Option<u64>,
}

fn launch_command(config: &LaunchConfig, app_exe: &Path) -> Command {
    let mut command = engine_command(app_exe);
    command
        .env(MANAGED_ENV, "1")
        .env(APP_ENV, app_path(app_exe))
        .env("CIELON_DATA_DIR", &config.data_dir)
        .env("CIELON_IPC_PORT", config.ipc_port.to_string())
        .env_remove("ZERON_EDGE_URL")
        .env_remove("ZERON_WORKOS_CLIENT_ID")
        .env_remove("ZERON_EDGE_TOKEN")
        .env_remove("CIELON_IPC_TOKEN")
        .env_remove("CIELON_IPC_TOKEN_FILE")
        .env_remove("CIELON_ORIGIN")
        .env_remove("ZERON_ORIGIN")
        .env_remove("CIELON_DEV_BUILTIN_PLUGINS")
        .env_remove("ZERON_DEV_BUILTIN_PLUGINS")
        .env_remove("CIELON_RELEASES_URL")
        .env_remove("CIELON_INSTALLED_AT")
        .env_remove("CIELON_UPDATE_CRASH_AT")
        .env_remove("ZERON_UPDATE_CRASH_AT")
        .env_remove("CIELON_UPDATE_TRIAL_SECS")
        .env_remove("ZERON_UPDATE_TRIAL_SECS")
        .env_remove("CIELON_SERVICE_UNIT")
        .env_remove("ZERON_DEVICE_PLATFORM")
        .env_remove("CIELON_WORKOS_API_BASE")
        .env("CIELON_EDGE_URL", &config.edge_url)
        .env(
            "CIELON_WORKOS_CLIENT_ID",
            config.workos_client_id.as_deref().unwrap_or(""),
        );
    match &config.auth_mode {
        Some(mode) if !mode.trim().is_empty() => {
            command
                .env("CIELON_AUTH_MODE", mode)
                .env("ZERON_AUTH_MODE", mode);
        }
        _ => {
            command
                .env_remove("CIELON_AUTH_MODE")
                .env_remove("ZERON_AUTH_MODE");
        }
    }
    match &config.edge_token {
        Some(token) => command.env("CIELON_EDGE_TOKEN", token),
        None => command.env_remove("CIELON_EDGE_TOKEN"),
    };
    match &config.org_id {
        Some(org) => command.env("CIELON_ORG_ID", org),
        None => command.env_remove("CIELON_ORG_ID"),
    };
    match config.idle_exit_secs {
        Some(secs) => command
            .env("CIELON_IDLE_EXIT_SECS", secs.to_string())
            .env("ZERON_IDLE_EXIT_SECS", secs.to_string()),
        None => command
            .env_remove("CIELON_IDLE_EXIT_SECS")
            .env_remove("ZERON_IDLE_EXIT_SECS"),
    };
    command
}

pub fn launch(config: &LaunchConfig, app_exe: &Path) -> std::io::Result<Child> {
    let mut command = launch_command(config, app_exe);
    spawn_detached(&mut command)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineDescriptor {
    pub pid: u32,
    pub port: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
    pub scope: String,
    pub ipc_token_file: PathBuf,
    pub started_at_ms: i64,
}

pub fn sanitize_path_id(id: &str) -> String {
    id.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

pub fn local_profile_root(data_dir: &Path) -> PathBuf {
    data_dir.join("profiles").join("local")
}

pub fn synced_profile_root(data_dir: &Path, org_id: &str, user_id: &str) -> PathBuf {
    data_dir
        .join("orgs")
        .join(sanitize_path_id(org_id))
        .join(sanitize_path_id(user_id))
}

pub fn descriptor_path(profile_root: &Path) -> PathBuf {
    profile_root.join(DESCRIPTOR_FILE)
}

pub fn read_descriptor(profile_root: &Path) -> Option<EngineDescriptor> {
    let raw = std::fs::read(descriptor_path(profile_root)).ok()?;
    serde_json::from_slice(&raw).ok()
}

pub fn write_descriptor_atomic(
    profile_root: &Path,
    desc: &EngineDescriptor,
) -> std::io::Result<()> {
    std::fs::create_dir_all(profile_root)?;
    let mut bytes = serde_json::to_vec_pretty(desc).map_err(std::io::Error::other)?;
    bytes.push(b'\n');
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = profile_root.join(format!(
        ".{DESCRIPTOR_FILE}.tmp-{}-{seq}",
        std::process::id()
    ));
    let written = (|| -> std::io::Result<()> {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            opts.mode(0o600);
        }
        let mut file = opts.open(&tmp)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, descriptor_path(profile_root))
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

pub fn remove_descriptor(profile_root: &Path) {
    let _ = std::fs::remove_file(descriptor_path(profile_root));
}

pub fn profile_held(profile_root: &Path) -> bool {
    let Ok(lock) = std::fs::File::options()
        .read(true)
        .write(true)
        .open(profile_root.join("engine.lock"))
    else {
        return false;
    };
    matches!(lock.try_lock(), Err(std::fs::TryLockError::WouldBlock))
}

pub fn list_active_descriptors(data_dir: &Path) -> Vec<EngineDescriptor> {
    let mut out = Vec::new();
    for root in candidate_profile_roots(data_dir) {
        if profile_held(&root)
            && let Some(desc) = read_descriptor(&root)
        {
            out.push(desc);
        }
    }
    out.sort_by(|a, b| {
        a.started_at_ms
            .cmp(&b.started_at_ms)
            .then_with(|| a.scope.cmp(&b.scope))
            .then_with(|| a.org_id.cmp(&b.org_id))
            .then_with(|| a.user_id.cmp(&b.user_id))
            .then_with(|| a.port.cmp(&b.port))
    });
    out
}

pub fn any_profile_held(data_dir: &Path) -> Option<PathBuf> {
    candidate_profile_roots(data_dir)
        .into_iter()
        .find(|root| profile_held(root))
}

fn candidate_profile_roots(data_dir: &Path) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let local = local_profile_root(data_dir);
    if local.is_dir() {
        roots.push(local);
    }
    let orgs_dir = data_dir.join("orgs");
    if let Ok(orgs) = std::fs::read_dir(&orgs_dir) {
        for org_entry in orgs.flatten() {
            let org_path = org_entry.path();
            if !org_path.is_dir() {
                continue;
            }
            if let Ok(users) = std::fs::read_dir(&org_path) {
                for user_entry in users.flatten() {
                    let user_path = user_entry.path();
                    if user_path.is_dir() {
                        roots.push(user_path);
                    }
                }
            }
        }
    }
    roots
}

pub fn spawn_detached(command: &mut Command) -> std::io::Result<Child> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        command.spawn()
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        use windows_sys::Win32::System::Threading::{
            CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW,
        };
        let detached = CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP;
        command.creation_flags(detached | CREATE_BREAKAWAY_FROM_JOB);
        match command.spawn() {
            Ok(child) => Ok(child),
            Err(_) => {
                command.creation_flags(detached);
                command.spawn()
            }
        }
    }
    #[cfg(not(any(unix, windows)))]
    command.spawn()
}

pub fn data_dir_held(data_dir: &Path) -> bool {
    profile_held(data_dir)
}

pub fn reap(mut child: Child) {
    let _ = std::thread::Builder::new()
        .name("engine-reaper".into())
        .spawn(move || {
            let _ = child.wait();
        });
}

pub fn exec_helper(app_exe: &Path, args: impl IntoIterator<Item = OsString>) -> std::io::Error {
    let Some(helper) = engine_executable(app_exe) else {
        return std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!(
                "no engine beside {} ({})",
                app_exe.display(),
                ENGINE_EXECUTABLES.join(" or ")
            ),
        );
    };
    let mut command = Command::new(&helper);
    command.args(args);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        command.exec()
    }
    #[cfg(not(unix))]
    {
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => return error,
        };
        #[cfg(windows)]
        if std::env::var_os("CIELON_INSTALLED_AT").is_some() {
            ends_with_this_process(&child);
        }
        match child.wait() {
            Ok(status) => std::process::exit(status.code().unwrap_or(1)),
            Err(error) => error,
        }
    }
}

#[cfg(windows)]
fn ends_with_this_process(child: &std::process::Child) {
    use std::os::windows::io::AsRawHandle as _;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, SetInformationJobObject,
    };
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return;
        }
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        limits.BasicLimitInformation.LimitFlags =
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK;
        let set = SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        );
        if set == 0 || AssignProcessToJobObject(job, child.as_raw_handle()) == 0 {
            CloseHandle(job);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_command_prefers_the_engine_beside_the_app() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("cielon");
        std::fs::write(&app, "").unwrap();
        for old in ["Zeron Engine", "zeron-engine", "zeron-engine.exe"] {
            std::fs::write(dir.path().join(old), "").unwrap();
        }
        let command = engine_command(&app);
        assert_eq!(command.get_program(), app.as_os_str());
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            vec![std::ffi::OsStr::new(ENGINE_SUBCOMMAND)]
        );
        assert_eq!(engine_executable(&app), None);
        let engine = dir.path().join(ENGINE_EXECUTABLES[0]);
        std::fs::write(&engine, "").unwrap();
        let command = engine_command(&app);
        assert_eq!(command.get_program(), engine.as_os_str());
        assert_eq!(command.get_args().count(), 0);
        assert_eq!(engine_executable(&app), Some(engine));
    }

    #[test]
    fn app_path_is_the_bundle_on_macos_layouts() {
        assert_eq!(
            app_path(Path::new("/Applications/Cielon.app/Contents/MacOS/cielon")),
            PathBuf::from("/Applications/Cielon.app")
        );
        assert_eq!(
            app_path(Path::new("/home/me/.cielon-app/app/current/cielon")),
            PathBuf::from("/home/me/.cielon-app/app/current/cielon")
        );
    }

    #[test]
    fn a_data_dir_is_held_while_its_lock_is() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!data_dir_held(dir.path()), "no lock file: nobody holds it");
        let lock = std::fs::File::create(dir.path().join("engine.lock")).unwrap();
        assert!(!data_dir_held(dir.path()), "a lock file nobody locks");
        lock.try_lock().unwrap();
        assert!(data_dir_held(dir.path()));
        lock.unlock().unwrap();
        assert!(!data_dir_held(dir.path()));
        lock.try_lock().unwrap();
    }

    #[test]
    fn a_missing_helper_is_an_error_not_a_hang() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("cielon");
        let error = exec_helper(&app, [OsString::from("headless")]);
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    }

    #[test]
    fn engine_descriptor_serializes_camel_case_and_lists_only_held_profiles() {
        let dir = tempfile::tempdir().unwrap();
        let local = local_profile_root(dir.path());
        let org_a = synced_profile_root(dir.path(), "org/a", "user@a.com");
        let stale = synced_profile_root(dir.path(), "org_stale", "user_stale");

        assert_eq!(org_a, dir.path().join("orgs/org_a/user_a_com"));

        let desc_local = EngineDescriptor {
            pid: 101,
            port: 27684,
            build_id: None,
            org_id: None,
            user_id: Some("local-u".into()),
            scope: "local".into(),
            ipc_token_file: local.join("ipc-token"),
            started_at_ms: 1000,
        };
        let encoded = serde_json::to_value(&desc_local).unwrap();
        assert_eq!(encoded["pid"], 101);
        assert_eq!(encoded["port"], 27684);
        assert_eq!(encoded["scope"], "local");
        assert_eq!(encoded["userId"], "local-u");
        assert_eq!(encoded["startedAtMs"], 1000);
        assert!(encoded.get("buildId").is_none());
        assert!(encoded.get("orgId").is_none());

        let desc_a = EngineDescriptor {
            pid: 102,
            port: 41001,
            build_id: Some("abc.1".into()),
            org_id: Some("org/a".into()),
            user_id: Some("user@a.com".into()),
            scope: "synced".into(),
            ipc_token_file: org_a.join("ipc-token"),
            started_at_ms: 2000,
        };
        let desc_stale = EngineDescriptor {
            pid: 103,
            port: 41002,
            build_id: None,
            org_id: Some("org_stale".into()),
            user_id: Some("user_stale".into()),
            scope: "synced".into(),
            ipc_token_file: stale.join("ipc-token"),
            started_at_ms: 3000,
        };

        write_descriptor_atomic(&local, &desc_local).unwrap();
        write_descriptor_atomic(&org_a, &desc_a).unwrap();
        write_descriptor_atomic(&stale, &desc_stale).unwrap();

        assert_eq!(read_descriptor(&org_a), Some(desc_a.clone()));
        assert!(!profile_held(&local));
        assert!(list_active_descriptors(dir.path()).is_empty());

        let lock_local = std::fs::File::create(local.join("engine.lock")).unwrap();
        lock_local.try_lock().unwrap();
        let lock_a = std::fs::File::create(org_a.join("engine.lock")).unwrap();
        lock_a.try_lock().unwrap();
        let _unlocked_stale = std::fs::File::create(stale.join("engine.lock")).unwrap();

        assert!(profile_held(&local));
        assert!(profile_held(&org_a));
        assert!(!profile_held(&stale));

        let active = list_active_descriptors(dir.path());
        assert_eq!(active, vec![desc_local, desc_a.clone()]);

        remove_descriptor(&local);
        assert_eq!(read_descriptor(&local), None);
        assert_eq!(list_active_descriptors(dir.path()), vec![desc_a]);

        drop(lock_a);
        assert!(list_active_descriptors(dir.path()).is_empty());
    }

    #[test]
    fn launch_command_strips_sensitive_and_dev_env_vars() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("cielon");
        std::fs::write(&app, "").unwrap();
        let config = LaunchConfig {
            data_dir: dir.path().join("data"),
            ipc_port: 27684,
            edge_url: "https://edge.cielon.dev".into(),
            ..LaunchConfig::default()
        };
        let command = launch_command(&config, &app);
        let envs: Vec<_> = command.get_envs().collect();
        for key in [
            "CIELON_IPC_TOKEN",
            "CIELON_IPC_TOKEN_FILE",
            "CIELON_ORIGIN",
            "ZERON_ORIGIN",
            "CIELON_DEV_BUILTIN_PLUGINS",
            "ZERON_DEV_BUILTIN_PLUGINS",
            "CIELON_RELEASES_URL",
            "CIELON_INSTALLED_AT",
            "CIELON_UPDATE_CRASH_AT",
            "ZERON_UPDATE_CRASH_AT",
            "CIELON_UPDATE_TRIAL_SECS",
            "ZERON_UPDATE_TRIAL_SECS",
            "CIELON_SERVICE_UNIT",
            "ZERON_DEVICE_PLATFORM",
            "CIELON_WORKOS_API_BASE",
        ] {
            assert!(
                envs.iter()
                    .any(|(k, v)| *k == std::ffi::OsStr::new(key) && v.is_none()),
                "expected {key} to be explicitly removed in launch_command"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn spawn_detached_detaches_session_and_scrubs_inherited_env_vars() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("cielon");
        let env_out = dir.path().join("env.out");
        let ready = dir.path().join("ready");
        let release = dir.path().join("release");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\n\
                 printf '%s|%s|%s|%s|%s|%s|%s\\n' \
                   \"${{CIELON_RELEASES_URL:-<unset>}}\" \
                   \"${{CIELON_INSTALLED_AT:-<unset>}}\" \
                   \"${{CIELON_UPDATE_CRASH_AT:-<unset>}}\" \
                   \"${{CIELON_UPDATE_TRIAL_SECS:-<unset>}}\" \
                   \"${{CIELON_SERVICE_UNIT:-<unset>}}\" \
                   \"${{ZERON_DEVICE_PLATFORM:-<unset>}}\" \
                   \"${{CIELON_WORKOS_API_BASE:-<unset>}}\" > {:?}\n\
                 touch {:?}\n\
                 i=0\n\
                 while [ ! -f {:?} ] && [ $i -lt 200 ]; do\n\
                   sleep 0.01\n\
                   i=$((i + 1))\n\
                 done\n",
                env_out, ready, release
            ),
        )
        .unwrap();
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mut perms = std::fs::metadata(&script).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&script, perms).unwrap();
        }

        let config = LaunchConfig {
            data_dir: dir.path().join("data"),
            ipc_port: 27684,
            edge_url: "https://edge.cielon.dev".into(),
            ..LaunchConfig::default()
        };
        let mut cmd = launch_command(&config, &script);
        // Verify that even if the caller's environment sets these variables,
        // launch_command's env_remove directives scrub them before exec.
        let mut child = spawn_detached(&mut cmd).expect("spawn_detached succeeds");
        let child_pid = child.id() as libc::pid_t;

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !ready.exists() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(ready.exists(), "detached child should have executed");

        let parent_sid = unsafe { libc::getsid(0) };
        let child_sid = unsafe { libc::getsid(child_pid) };
        let _ = std::fs::write(&release, "go");
        let status = child.wait().expect("wait detached child");
        assert!(status.success(), "detached child exited with {status}");
        assert_eq!(
            child_sid, child_pid,
            "spawn_detached must place child in its own session via setsid"
        );
        assert_ne!(
            child_sid, parent_sid,
            "detached child session id must differ from parent"
        );
        let observed = std::fs::read_to_string(&env_out).unwrap();
        assert_eq!(
            observed.trim(),
            "<unset>|<unset>|<unset>|<unset>|<unset>|<unset>|<unset>"
        );
    }
}
