use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const PRODUCTION_DATA: &[&str] = &[".cielon-app", ".cielon-community", ".cielon", ".zeron", ".comet-native"];

const PRODUCTION_PORTS: &[u16] = &[cielon_cli::DEFAULT_IPC_PORT, 27674, 27664, 27654, 27655];

fn production_dirs(var: &impl Fn(&str) -> Option<String>, home: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = PRODUCTION_DATA.iter().map(|dir| home.join(dir)).collect();
    if cfg!(windows) {
        let local = var("LOCALAPPDATA").map(PathBuf::from).or_else(|| var("USERPROFILE").map(|p| Path::new(&p).join("AppData").join("Local")));
        if let Some(local) = local {
            dirs.extend([
                local.join("Cielon"),
                local.join("Cielon Community"),
                local.join("Cielon Selfhost"),
                local.join("Zeron"),
            ]);
        }
    }
    dirs
}

const STAGING_PORT: u16 = 27881;
const STAGING_DATA: &str = ".cielon-dev";

const BETA: bool = cfg!(feature = "beta");

const SPAWN_SPACING: Duration = Duration::from_secs(10);
pub const SECONDARY_IDLE_EXIT_SECS: u64 = 900;

#[derive(Clone)]
pub struct Config {
    pub port: u16,
    pub data_dir: PathBuf,
    bin: Option<PathBuf>,
    home: Option<PathBuf>,
    spawn: bool,
    edge: String,
    client: String,
    auth_mode: Option<String>,
    callback_port: u16,
    managed: bool,
}

pub type Refusal = String;

const STARTED: &str = "zgx-started-build";

impl Config {
    pub fn startable(&self) -> Option<&Path> {
        if self.spawn { self.bin.as_deref() } else { None }
    }

    #[cfg(test)]
    pub fn test_config(port: u16, data_dir: &Path) -> Self {
        Self {
            port,
            data_dir: data_dir.to_path_buf(),
            bin: None,
            home: None,
            spawn: false,
            edge: String::new(),
            client: String::new(),
            auth_mode: None,
            callback_port: 0,
            managed: false,
        }
    }

    pub fn follows_bundle(&self) -> bool {
        self.managed
    }
}

pub fn build_of(bin: &Path) -> Option<String> {
    let mut cmd = std::process::Command::new(bin);
    cmd.arg("--build-id")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        cmd.creation_flags(0x0800_0000);
    }
    let out = cmd.output().ok()?;
    let id = String::from_utf8(out.stdout).ok()?.trim().to_owned();
    (out.status.success() && !id.is_empty() && !id.contains(' ')).then_some(id)
}

pub fn started_build(config: &Config) -> Option<String> {
    let id = std::fs::read_to_string(config.data_dir.join(STARTED)).ok()?;
    let id = id.trim();
    (!id.is_empty()).then(|| id.to_owned())
}

impl Config {
    pub fn from_env(edge: &str, client: &str, callback_port: u16) -> Result<Self, Refusal> {
        let var = |key: &str| std::env::var(key).ok().filter(|v: &String| !v.trim().is_empty());
        let home = if cfg!(windows) {
            std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))
        } else {
            std::env::var_os("HOME")
        }
        .map(PathBuf::from)
        .unwrap_or_default();
        let exe = std::env::current_exe().ok();
        let auth_mode = crate::auth::endpoint().auth_mode;
        Self::from_vars_with_mode(var, &home, exe.as_deref(), edge, client, auth_mode, callback_port)
    }

    #[cfg(test)]
    fn from_vars(
        var: impl Fn(&str) -> Option<String>,
        home: &Path,
        exe: Option<&Path>,
        edge: &str,
        client: &str,
        callback_port: u16,
    ) -> Result<Self, Refusal> {
        let auth_mode = if cfg!(feature = "community") {
            Some("native".into())
        } else if !client.trim().is_empty() {
            Some("workos".into())
        } else {
            Some("native".into())
        };
        Self::from_vars_with_mode(var, home, exe, edge, client, auth_mode, callback_port)
    }

    fn from_vars_with_mode(
        var: impl Fn(&str) -> Option<String>,
        home: &Path,
        exe: Option<&Path>,
        edge: &str,
        client: &str,
        auth_mode: Option<String>,
        callback_port: u16,
    ) -> Result<Self, Refusal> {
        if BETA {
            Self::cielon_app(var, home, exe, edge, client, auth_mode, callback_port)
        } else {
            Self::staging(var, home, edge, client, auth_mode, callback_port)
        }
    }

    fn cielon_app(
        var: impl Fn(&str) -> Option<String>,
        home: &Path,
        exe: Option<&Path>,
        edge: &str,
        client: &str,
        auth_mode: Option<String>,
        callback_port: u16,
    ) -> Result<Self, Refusal> {
        let production = crate::auth::production();
        let is_native_custom = !cfg!(feature = "selfhost")
            && auth_mode.as_deref() == Some("native")
            && cielon_cli::validate_remote_url(edge).is_ok();
        if !is_native_custom
            && (edge, client, callback_port)
                != (production.edge.as_str(), production.client.as_str(), production.port)
        {
            return Err(format!("{edge} isn't production's edge and sign-in"));
        }
        let port = cielon_cli::ipc_port_from(var("CIELON_IPC_PORT").as_deref());
        let data_dir = cielon_cli::paths::resolve_data_dir(|key| match key {
            "HOME" => Some(home.as_os_str().to_owned()),
            "USERPROFILE" => var("USERPROFILE")
                .map(Into::into)
                .or_else(|| cfg!(windows).then(|| home.as_os_str().to_owned())),
            key => var(key).map(Into::into),
        });
        let (reserved_ports, reserved_dirs, reserved_win_dirs): (&[u16], &[&str], &[&str]) = if cfg!(feature = "selfhost") {
            (
                &[27654, 27655, 27674, 27684],
                &[".cielon-app", ".cielon-community", ".zeron", ".comet-native"],
                &["Cielon", "Cielon Community", "Zeron"],
            )
        } else if cfg!(feature = "community") {
            (
                &[27654, 27655, 27664, 27684],
                &[".cielon-app", ".cielon", ".zeron", ".comet-native"],
                &["Cielon", "Cielon Selfhost", "Zeron"],
            )
        } else {
            (
                &[27654, 27655, 27664, 27674],
                &[".cielon", ".cielon-community", ".zeron", ".comet-native"],
                &["Cielon Community", "Cielon Selfhost", "Zeron"],
            )
        };
        if reserved_ports.contains(&port) {
            return Err(format!("port {port} belongs to another Cielon edition"));
        }
        for reserved in reserved_dirs {
            if same_dir(&data_dir, &home.join(reserved)) {
                return Err(format!("{} belongs to another Cielon edition", data_dir.display()));
            }
        }
        if cfg!(windows) {
            let local = var("LOCALAPPDATA")
                .map(PathBuf::from)
                .or_else(|| (!home.as_os_str().is_empty()).then(|| home.join("AppData").join("Local")));
            if let Some(local) = local {
                for reserved in reserved_win_dirs {
                    if same_dir(&data_dir, &local.join(reserved)) {
                        return Err(format!("{} belongs to another Cielon edition", data_dir.display()));
                    }
                }
            }
        }
        if port == STAGING_PORT {
            return Err(format!("port {STAGING_PORT} is the staging engine's"));
        }
        if same_dir(&data_dir, &home.join(STAGING_DATA)) {
            return Err(format!("~/{STAGING_DATA} is the staging engine's"));
        }
        Ok(Self {
            port,
            data_dir,
            bin: exe.and_then(cielon_launch::engine_executable),
            home: None,
            spawn: true,
            edge: edge.into(),
            client: client.into(),
            auth_mode,
            callback_port,
            managed: true,
        })
    }

    fn staging(
        var: impl Fn(&str) -> Option<String>,
        home: &Path,
        edge: &str,
        client: &str,
        auth_mode: Option<String>,
        callback_port: u16,
    ) -> Result<Self, Refusal> {
        let port = match var("CIELON_ZGX_ENGINE_PORT") {
            Some(raw) => raw
                .trim()
                .parse()
                .map_err(|_| format!("CIELON_ZGX_ENGINE_PORT `{raw}` isn't a port"))?,
            None => STAGING_PORT,
        };
        let data_dir = var("CIELON_ZGX_ENGINE_DATA")
            .map(|dir| expand(&dir, home))
            .unwrap_or_else(|| home.join(STAGING_DATA));
        if var("CIELON_ZGX_ENGINE_PRODUCTION").as_deref() != Some("1") {
            if PRODUCTION_PORTS.contains(&port) {
                return Err(format!("port {port} is the production engine's (CIELON_ZGX_ENGINE_PRODUCTION=1 to use it anyway)"));
            }
            if let Some(dir) = production_dirs(&var, home).into_iter().find(|dir| same_dir(&data_dir, dir)) {
                return Err(format!("{} is the production engine's (CIELON_ZGX_ENGINE_PRODUCTION=1 to use it anyway)", dir.display()));
            }
        }
        let bin = var("CIELON_ZGX_ENGINE_BIN").map(|p| expand(&p, home)).or_else(|| {
            find_checkout_engine_in(
                &Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."),
                cfg!(debug_assertions),
                std::env::consts::EXE_SUFFIX,
            )
        });
        Ok(Self {
            port,
            data_dir,
            bin,
            home: var("CIELON_ZGX_ENGINE_HOME").map(|dir| expand(&dir, home)),
            spawn: var("CIELON_ZGX_ENGINE_SPAWN").as_deref() != Some("0"),
            edge: edge.into(),
            client: client.into(),
            auth_mode,
            callback_port,
            managed: false,
        })
    }

    pub fn describe(&self) -> String {
        format!("port {}, data {}", self.port, self.data_dir.display())
    }
}

fn find_checkout_engine_in(repo_root: &Path, prefer_debug: bool, exe_suffix: &str) -> Option<PathBuf> {
    let profiles = if prefer_debug {
        ["debug", "release"]
    } else {
        ["release", "debug"]
    };
    let filename = format!("cielon-engine{exe_suffix}");
    profiles
        .into_iter()
        .map(|profile| repo_root.join("target").join(profile).join(&filename))
        .find(|built| built.exists())
}

fn expand(path: &str, home: &Path) -> PathBuf {
    match path.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None => PathBuf::from(path),
    }
}

fn same_dir(a: &Path, b: &Path) -> bool {
    let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    canon(a) == canon(b)
}

pub struct Spawner {
    last: Option<Instant>,
    org_last: std::collections::HashMap<String, (Instant, bool)>,
    said_missing: bool,
    said_held: bool,
}

impl Spawner {
    pub fn new() -> Self {
        Self {
            last: None,
            org_last: std::collections::HashMap::new(),
            said_missing: false,
            said_held: false,
        }
    }

    pub fn held(&self) -> bool {
        self.said_held
    }

    pub fn starting(&self) -> bool {
        self.last.is_some_and(|at| at.elapsed() < SPAWN_SPACING)
    }

    pub fn starting_org(&self, org_id: &str) -> bool {
        self.org_last
            .get(org_id)
            .is_some_and(|&(at, ok)| ok && at.elapsed() < SPAWN_SPACING)
    }

    pub fn record_org_spawn(&mut self, org_id: &str) {
        self.org_last.insert(org_id.to_owned(), (Instant::now(), true));
    }

    pub fn start_org_if_due(
        &mut self,
        config: &Config,
        org_id: &str,
        profile_root: &Path,
        idle_exit_secs: u64,
    ) -> bool {
        if !config.spawn || config.startable().is_none() {
            return false;
        }
        if self.org_last.get(org_id).is_some_and(|&(at, _)| at.elapsed() < SPAWN_SPACING) {
            return false;
        }
        if crate::engine::descriptor::profile_held(profile_root)
            || cielon_launch::data_dir_held(&config.data_dir)
        {
            return false;
        }
        let ok = spawn_org(config, org_id, idle_exit_secs).is_ok();
        self.org_last.insert(org_id.to_owned(), (Instant::now(), ok));
        ok
    }

    pub fn start_if_due(&mut self, config: &Config) -> bool {
        if !config.spawn || self.last.is_some_and(|at| at.elapsed() < SPAWN_SPACING) {
            return false;
        }
        let Some(bin) = &config.bin else {
            if !self.said_missing {
                self.said_missing = true;
                eprintln!(
                    "zeron-zgx: engine: nothing answers on {} and there's no engine to start: {}",
                    config.describe(),
                    if config.managed {
                        "this app has no Cielon Engine beside it"
                    } else {
                        "build one (`cargo build -p zeron --bin cielon-engine` at the repository's root) \
                         or set CIELON_ZGX_ENGINE_BIN"
                    }
                );
            }
            return false;
        };
        if crate::engine::descriptor::primary_profile_held(&config.data_dir, config.port) {
            if !self.said_held {
                self.said_held = true;
                eprintln!("zeron-zgx: engine: another holds {} and isn't serving; waiting for it", config.data_dir.display());
            }
            return false;
        }
        self.said_held = false;
        self.last = Some(Instant::now());
        let (config, bin) = (config.clone(), bin.clone());
        let started = std::thread::Builder::new().name("engine-start".into()).spawn(move || {
            let started = if config.managed { launch(&config) } else { spawn(&config, &bin) };
            match started {
                Ok(()) => eprintln!("zeron-zgx: engine: started {} ({})", bin.display(), config.describe()),
                Err(error) => eprintln!("zeron-zgx: engine: {} didn't start: {error}", bin.display()),
            }
        });
        if let Err(error) = started {
            eprintln!("zeron-zgx: engine: couldn't start a thread to start it: {error}");
            self.last = None;
            return false;
        }
        true
    }
}

pub fn team_edge_url(data_dir: &Path, org_id: &str) -> Option<String> {
    let raw = std::fs::read_to_string(data_dir.join("teams.json")).ok()?;
    let parsed: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let teams = parsed.get("teams")?.as_array()?;
    teams.iter().find_map(|entry| {
        if entry.get("orgId").and_then(|v| v.as_str()) != Some(org_id) {
            return None;
        }
        let url = entry.get("edgeUrl").and_then(|v| v.as_str())?.trim().trim_end_matches('/');
        cielon_cli::validate_remote_url(url).ok()
    })
}

fn org_auth_overrides(config: &Config, org_id: Option<&str>) -> (String, Option<String>, Option<String>) {
    let custom_edge = org_id.and_then(|org| team_edge_url(&config.data_dir, org));
    let distinct_edge = custom_edge
        .as_deref()
        .is_some_and(|edge| edge != config.edge.trim().trim_end_matches('/'));
    let effective_edge = custom_edge.unwrap_or_else(|| config.edge.clone());
    if distinct_edge {
        let auth_mode = config
            .auth_mode
            .as_deref()
            .filter(|m| m.eq_ignore_ascii_case("native"))
            .map(str::to_owned);
        return (effective_edge, None, auth_mode);
    }
    let client = (!config.client.is_empty()).then(|| config.client.clone());
    (effective_edge, client, config.auth_mode.clone())
}

fn launch_detached(
    config: &Config,
    port: u16,
    org_id: Option<&str>,
    idle_exit_secs: Option<u64>,
) -> std::io::Result<()> {
    let exe = std::env::current_exe()?;
    let (effective_edge, effective_client, effective_auth_mode) = org_auth_overrides(config, org_id);
    let child = cielon_launch::launch(
        &cielon_launch::LaunchConfig {
            data_dir: config.data_dir.clone(),
            ipc_port: port,
            edge_url: effective_edge,
            workos_client_id: effective_client,
            auth_mode: effective_auth_mode,
            edge_token: None,
            org_id: org_id.map(str::to_owned),
            idle_exit_secs,
        },
        &exe,
    )?;
    cielon_launch::reap(child);
    Ok(())
}

fn dev_engine_command(
    config: &Config,
    bin: &Path,
    port: u16,
    org_id: Option<&str>,
    idle_exit_secs: Option<u64>,
) -> std::io::Result<std::process::Command> {
    std::fs::create_dir_all(&config.data_dir)?;
    let (effective_edge, effective_client, effective_auth_mode) = org_auth_overrides(config, org_id);
    let mut command = std::process::Command::new(bin);
    command
        .env("CIELON_DATA_DIR", &config.data_dir)
        .env("CIELON_IPC_PORT", port.to_string())
        .env_remove("ZERON_EDGE_URL")
        .env_remove("ZERON_WORKOS_CLIENT_ID")
        .env_remove("ZERON_EDGE_TOKEN")
        .env_remove("ZERON_AUTH_MODE")
        .env("CIELON_EDGE_URL", &effective_edge)
        .env("CIELON_WORKOS_CLIENT_ID", effective_client.as_deref().unwrap_or(""))
        .env("CIELON_CALLBACK_PORT", config.callback_port.to_string())
        .env_remove("CIELON_APP")
        .env_remove("CIELON_MANAGED_ENGINE")
        .env_remove("ZERON_ORIGIN")
        .env_remove("CIELON_EDGE_TOKEN")
        .env_remove("CIELON_IPC_TOKEN")
        .env_remove("CIELON_IPC_TOKEN_FILE");
    match &effective_auth_mode {
        Some(mode) if !mode.trim().is_empty() => {
            command.env("CIELON_AUTH_MODE", mode);
        }
        _ => {
            command.env_remove("CIELON_AUTH_MODE");
        }
    }
    match org_id {
        Some(org) => command.env("CIELON_ORG_ID", org),
        None => command.env_remove("CIELON_ORG_ID"),
    };
    match idle_exit_secs {
        Some(secs) => {
            let secs = secs.to_string();
            command
                .env("CIELON_IDLE_EXIT_SECS", &secs)
                .env("ZERON_IDLE_EXIT_SECS", &secs);
        }
        None => {
            command
                .env_remove("CIELON_IDLE_EXIT_SECS")
                .env_remove("ZERON_IDLE_EXIT_SECS");
        }
    }
    // Unpackaged non-beta checkout builds (both debug and `--release`) opt the
    // spawned development engine into checkout built-in plugin registration so
    // `SetBuiltinPlugins { dev: true }` works across build profiles while
    // packaged beta builds stay strictly verified-only.
    if !BETA && crate::is_dev_builtin_root() {
        command
            .env("CIELON_DEV_BUILTIN_PLUGINS", "1")
            .env("ZERON_DEV_BUILTIN_PLUGINS", "1");
    } else {
        command
            .env_remove("CIELON_DEV_BUILTIN_PLUGINS")
            .env_remove("ZERON_DEV_BUILTIN_PLUGINS");
    }
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    if let Some(home) = &config.home {
        let (claude, codex) = (home.join(".claude"), home.join(".codex"));
        std::fs::create_dir_all(&claude)?;
        std::fs::create_dir_all(&codex)?;
        command
            .env("HOME", home)
            .env("CLAUDE_CONFIG_DIR", claude)
            .env("CODEX_HOME", codex);
        if cfg!(windows) {
            command.env("USERPROFILE", home);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        command.creation_flags(0x0800_0000);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    Ok(command)
}

fn spawn(config: &Config, bin: &Path) -> std::io::Result<()> {
    let started = config.data_dir.join(STARTED);
    let _ = std::fs::remove_file(&started);
    let mut command = dev_engine_command(config, bin, config.port, None, None)?;
    let child = command.spawn()?;
    let bin = bin.to_path_buf();
    std::thread::spawn(move || {
        if let Some(id) = build_of(&bin) {
            let _ = std::fs::write(&started, id);
        }
        let mut child = child;
        let _ = child.wait();
    });
    Ok(())
}

pub fn spawn_local(config: &Config) -> Result<(), String> {
    let Some(bin) = config.startable() else {
        return Err("offline".into());
    };
    let res = if config.managed {
        launch(config)
    } else {
        spawn(config, bin)
    };
    match res {
        Ok(()) => {
            eprintln!("zeron-zgx: engine: started local primary daemon");
            Ok(())
        }
        Err(error) => {
            eprintln!("zeron-zgx: engine: failed to start local daemon: {error}");
            Err("failed".into())
        }
    }
}

pub fn spawn_org(config: &Config, org_id: &str, idle_exit_secs: u64) -> Result<(), String> {
    let Some(bin) = config.startable() else {
        return Err("offline".into());
    };
    let res = if config.managed {
        launch_detached(config, 0, Some(org_id), Some(idle_exit_secs))
    } else {
        let mut command = dev_engine_command(config, bin, 0, Some(org_id), Some(idle_exit_secs))
            .map_err(|error| error.to_string())?;
        let child = command.spawn().map_err(|error| error.to_string())?;
        cielon_launch::reap(child);
        Ok(())
    };
    match res {
        Ok(()) => {
            eprintln!("zeron-zgx: engine: started detached org daemon ({org_id})");
            Ok(())
        }
        Err(error) => {
            eprintln!("zeron-zgx: engine: failed to start org daemon ({org_id}): {error}");
            Err("failed".into())
        }
    }
}

fn launch(config: &Config) -> std::io::Result<()> {
    launch_detached(config, config.port, None, None)
}

pub fn needs_restart(scope: Option<&str>, signed_in: bool, keep_local: bool) -> bool {
    signed_in
        && match scope {
            Some("local") => !keep_local,
            Some("synced") => keep_local,
            _ => false,
        }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config_of(vars: &[(&str, &str)], home: &Path, exe: Option<&Path>, edge: &str) -> Result<Config, Refusal> {
        let vars: Vec<(String, String)> = vars.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let prod = crate::auth::production();
        Config::from_vars(
            move |key| vars.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone()),
            home,
            exe,
            edge,
            &prod.client,
            prod.port,
        )
    }

    #[test]
    fn a_signed_in_session_on_a_local_workspace_restarts() {
        assert!(needs_restart(Some("local"), true, false));
        assert!(!needs_restart(Some("local"), false, false));
        assert!(!needs_restart(Some("synced"), true, false));
        assert!(!needs_restart(Some("development"), true, false));
        assert!(!needs_restart(None, true, false));
    }

    #[test]
    fn keeping_chats_local_holds_a_signed_in_engine_local() {
        assert!(!needs_restart(Some("local"), true, true));
        assert!(needs_restart(Some("synced"), true, true));
        assert!(!needs_restart(Some("local"), false, true));
        assert!(!needs_restart(Some("development"), true, true));
        assert!(!needs_restart(None, true, true));
    }

    #[cfg(not(feature = "beta"))]
    #[test]
    fn a_development_build_refuses_the_production_engine() {
        let home = Path::new("/Users/someone");
        let edge = "https://staging.example";
        for port in ["27684", "27674", "27664", "27654", "27655"] {
            assert!(config_of(&[("CIELON_ZGX_ENGINE_PORT", port)], home, None, edge).is_err());
        }
        for profile in ["~/.cielon-app", "~/.cielon-community", "~/.cielon", "~/.zeron", "~/.comet-native"] {
            assert!(config_of(&[("CIELON_ZGX_ENGINE_DATA", profile)], home, None, edge).is_err());
        }
        let production = config_of(
            &[
                ("CIELON_ZGX_ENGINE_PORT", "27684"),
                ("CIELON_ZGX_ENGINE_DATA", "~/.cielon-app"),
                ("CIELON_ZGX_ENGINE_PRODUCTION", "1"),
            ],
            home,
            None,
            edge,
        ).unwrap();
        assert_eq!((production.port, production.data_dir), (27684, home.join(".cielon-app")));
        if cfg!(windows) {
            let local = [("LOCALAPPDATA", r"C:\Users\someone\AppData\Local"), ("CIELON_ZGX_ENGINE_DATA", r"C:\Users\someone\AppData\Local\Zeron")];
            assert!(config_of(&local, home, None, edge).is_err());
            let profile = [("USERPROFILE", r"C:\Users\someone"), ("CIELON_ZGX_ENGINE_DATA", r"C:\Users\someone\AppData\Local\Zeron")];
            assert!(config_of(&profile, home, None, edge).is_err());
        }
        let staging = config_of(&[], home, None, edge).unwrap();
        assert_eq!((staging.port, staging.data_dir.clone()), (STAGING_PORT, home.join(STAGING_DATA)));
        assert!(!staging.follows_bundle());
    }

    #[cfg(feature = "community")]
    #[test]
    fn community_does_not_attach_to_a_team_engine() {
        let home = Path::new(if cfg!(windows) { r"C:\Users\someone" } else { "/Users/someone" });
        let config = config_of(
            &[("CIELON_DATA_DIR", "/tmp/team"), ("CIELON_IPC_PORT", "27664")],
            home,
            None,
            &crate::auth::production().edge,
        ).unwrap();
        let expected_data = if cfg!(windows) {
            home.join("AppData").join("Local").join("Cielon Community")
        } else {
            home.join(".cielon-community")
        };
        assert_eq!((config.port, config.data_dir), (27674, expected_data));
        assert_eq!((config.client.as_str(), config.callback_port), ("", 0));
    }

    #[cfg(all(feature = "beta", not(feature = "community")))]
    #[test]
    fn a_beta_build_manages_cielon_app_s_engine() {
        let dir = std::env::temp_dir().join(format!("zgx-beta-engine-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let macos = dir.join("Cielon.app/Contents/MacOS");
        std::fs::create_dir_all(&macos).unwrap();
        let exe = macos.join("cielon");
        let engine_name = if cfg!(windows) { "cielon-engine.exe" } else { "Cielon Engine" };
        std::fs::write(macos.join(engine_name), "").unwrap();
        let home = Path::new(if cfg!(windows) { r"C:\Users\someone" } else { "/Users/someone" });
        let prod = crate::auth::production();
        let beta = config_of(&[], home, Some(&exe), &prod.edge).unwrap();
        let (ipc, expected_data, callback) = if cfg!(feature = "selfhost") {
            assert!(config_of(&[("CIELON_DATA_DIR", home.join(".zeron").to_str().unwrap())], home, Some(&exe), &prod.edge).is_err());
            assert!(config_of(&[("CIELON_IPC_PORT", "27654")], home, Some(&exe), &prod.edge).is_err());
            let data = if cfg!(windows) {
                home.join("AppData").join("Local").join("Cielon Selfhost")
            } else {
                home.join(".cielon")
            };
            (27664, data, 27642)
        } else {
            let data = if cfg!(windows) {
                home.join("AppData").join("Local").join("Cielon")
            } else {
                home.join(".cielon-app")
            };
            (27684, data, 27661)
        };
        assert_eq!((beta.port, beta.data_dir.clone()), (ipc, expected_data));
        assert_eq!(beta.startable(), Some(macos.join(engine_name).as_path()));
        assert_eq!((beta.edge.as_str(), beta.client.as_str(), beta.callback_port), (prod.edge.as_str(), prod.client.as_str(), callback));
        assert!(beta.follows_bundle());
        let moved_path = std::env::temp_dir().join("zgx-moved-z");
        let moved = config_of(&[("CIELON_DATA_DIR", moved_path.to_str().unwrap()), ("CIELON_IPC_PORT", "27700"), ("CIELON_ZGX_ENGINE_PORT", "1")], home, Some(&exe), &prod.edge).unwrap();
        assert_eq!((moved.port, moved.data_dir), (27700, moved_path));
        assert!(config_of(&[("CIELON_IPC_PORT", "27881")], home, Some(&exe), &prod.edge).is_err());
        assert!(config_of(&[("CIELON_DATA_DIR", home.join(".cielon-dev").to_str().unwrap())], home, Some(&exe), &prod.edge).is_err());
        assert!(config_of(&[], home, Some(&exe), "https://staging.zeron.sh").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn no_engine_starts_while_one_holds_the_data_dir() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("engine");
        std::fs::write(&bin, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let config = Config {
            port: 1,
            data_dir: dir.path().join("data"),
            bin: Some(bin),
            home: None,
            spawn: true,
            edge: String::new(),
            client: String::new(),
            auth_mode: None,
            callback_port: 0,
            managed: false,
        };
        std::fs::create_dir_all(&config.data_dir).unwrap();
        let lock = std::fs::File::create(config.data_dir.join("engine.lock")).unwrap();
        lock.try_lock().unwrap();
        let mut spawner = Spawner::new();
        assert!(!spawner.start_if_due(&config), "held: nothing started");
        lock.unlock().unwrap();
        assert!(spawner.start_if_due(&config), "let go: started at once");
    }

    #[test]
    fn a_start_returns_at_once_and_is_coming_up_until_the_next_is_due() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config {
            port: 1,
            data_dir: dir.path().join("data"),
            bin: Some(dir.path().join("no-such-engine")),
            home: None,
            spawn: true,
            edge: String::new(),
            client: String::new(),
            auth_mode: None,
            callback_port: 0,
            managed: false,
        };
        let mut spawner = Spawner::new();
        assert!(!spawner.starting());
        let asked = Instant::now();
        assert!(spawner.start_if_due(&config));
        assert!(asked.elapsed() < Duration::from_secs(1), "not waiting for the process");
        assert!(spawner.starting());
        assert!(!spawner.start_if_due(&config), "one start per SPAWN_SPACING");
        let never = Config { spawn: false, ..config };
        assert!(!Spawner::new().start_if_due(&never));
    }

    #[test]
    fn checkout_engine_discovery_uses_platform_exe_suffix_and_profile_preference() {
        let dir = tempfile::tempdir().unwrap();
        let dbg_dir = dir.path().join("target/debug");
        let rel_dir = dir.path().join("target/release");
        std::fs::create_dir_all(&dbg_dir).unwrap();
        std::fs::create_dir_all(&rel_dir).unwrap();

        // Windows `.exe` discovery in both debug and release profiles.
        let win_rel = rel_dir.join("cielon-engine.exe");
        std::fs::write(&win_rel, "").unwrap();
        assert_eq!(find_checkout_engine_in(dir.path(), true, ".exe"), Some(win_rel.clone()));
        assert_eq!(find_checkout_engine_in(dir.path(), false, ".exe"), Some(win_rel.clone()));
        assert_eq!(find_checkout_engine_in(dir.path(), true, ""), None);

        let win_dbg = dbg_dir.join("cielon-engine.exe");
        std::fs::write(&win_dbg, "").unwrap();
        assert_eq!(find_checkout_engine_in(dir.path(), true, ".exe"), Some(win_dbg));
        assert_eq!(find_checkout_engine_in(dir.path(), false, ".exe"), Some(win_rel));

        // Unix extensionless discovery.
        let unix_rel = rel_dir.join("cielon-engine");
        std::fs::write(&unix_rel, "").unwrap();
        assert_eq!(find_checkout_engine_in(dir.path(), false, ""), Some(unix_rel));
    }

    #[test]
    fn home_relative_paths_expand() {
        let home = Path::new("/Users/someone");
        assert_eq!(expand("~/.cielon-dev", home), home.join(".cielon-dev"));
        assert_eq!(expand("/tmp/x", home), PathBuf::from("/tmp/x"));
    }

    #[test]
    fn org_daemon_command_sets_ephemeral_port_org_id_and_idle_exit() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("cielon-engine");
        let config = Config {
            port: 27881,
            data_dir: dir.path().join("data"),
            bin: Some(bin.clone()),
            home: None,
            spawn: true,
            edge: "https://staging.zeron.sh".into(),
            client: "client_1".into(),
            auth_mode: None,
            callback_port: 27872,
            managed: false,
        };
        let cmd = dev_engine_command(&config, &bin, 0, Some("org_01B"), Some(SECONDARY_IDLE_EXIT_SECS)).unwrap();
        let envs: std::collections::HashMap<_, _> = cmd
            .get_envs()
            .filter_map(|(k, v)| Some((k.to_str()?.to_string(), v.and_then(|s| s.to_str()).map(str::to_string))))
            .collect();
        assert_eq!(envs.get("CIELON_IPC_PORT").and_then(|v| v.as_deref()), Some("0"));
        assert_eq!(envs.get("CIELON_ORG_ID").and_then(|v| v.as_deref()), Some("org_01B"));
        assert_eq!(envs.get("CIELON_IDLE_EXIT_SECS").and_then(|v| v.as_deref()), Some("900"));
        assert_eq!(envs.get("ZERON_IDLE_EXIT_SECS").and_then(|v| v.as_deref()), Some("900"));
        assert_eq!(
            envs.get("CIELON_DEV_BUILTIN_PLUGINS"),
            envs.get("ZERON_DEV_BUILTIN_PLUGINS"),
            "CIELON_ and ZERON_ dev builtin plugin flags must match"
        );
        assert_eq!(envs.get("CIELON_DATA_DIR").and_then(|v| v.as_deref()), Some(config.data_dir.to_string_lossy().as_ref()));

        let local_cmd = dev_engine_command(&config, &bin, 27881, None, None).unwrap();
        let local_envs: std::collections::HashMap<_, _> = local_cmd
            .get_envs()
            .filter_map(|(k, v)| Some((k.to_str()?.to_string(), v.and_then(|s| s.to_str()).map(str::to_string))))
            .collect();
        assert_eq!(local_envs.get("CIELON_IDLE_EXIT_SECS").and_then(|v| v.as_deref()), None);
        assert_eq!(local_envs.get("ZERON_IDLE_EXIT_SECS").and_then(|v| v.as_deref()), None);
    }

    #[test]
    fn org_daemon_command_routes_to_custom_team_edge_from_teams_json() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("data");
        std::fs::create_dir_all(&data_dir).unwrap();
        std::fs::write(
            data_dir.join("teams.json"),
            r#"{"defaultEdgeUrl":"https://edge.cielon.dev","teams":[{"orgId":"org_custom","name":"Acme","edgeUrl":"https://edge.acme.internal/"}]}"#,
        )
        .unwrap();
        let bin = dir.path().join("cielon-engine");
        let config = Config {
            port: 27871,
            data_dir: data_dir.clone(),
            bin: Some(bin.clone()),
            home: None,
            spawn: true,
            edge: "https://edge.cielon.dev".into(),
            client: String::new(),
            auth_mode: Some("native".into()),
            callback_port: 27872,
            managed: false,
        };
        let cmd = dev_engine_command(&config, &bin, 0, Some("org_custom"), Some(SECONDARY_IDLE_EXIT_SECS)).unwrap();
        let envs: std::collections::HashMap<_, _> = cmd
            .get_envs()
            .filter_map(|(k, v)| Some((k.to_str()?.to_string(), v.and_then(|s| s.to_str()).map(str::to_string))))
            .collect();
        assert_eq!(envs.get("ZERON_EDGE_URL").and_then(|v| v.as_deref()), None);
        assert_eq!(envs.get("CIELON_EDGE_URL").and_then(|v| v.as_deref()), Some("https://edge.acme.internal"));
        assert_eq!(envs.get("CIELON_AUTH_MODE").and_then(|v| v.as_deref()), Some("native"));
    }

    #[test]
    fn org_daemon_for_distinct_team_edge_omits_primary_workos_auth() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("data");
        std::fs::create_dir_all(&data_dir).unwrap();
        std::fs::write(
            data_dir.join("teams.json"),
            r#"{"defaultEdgeUrl":"https://edge.cielon.com","teams":[{"orgId":"org_custom","name":"Acme","edgeUrl":"https://edge.acme.internal/"}]}"#,
        )
        .unwrap();
        let bin = dir.path().join("cielon-engine");
        let config = Config {
            port: 27871,
            data_dir: data_dir.clone(),
            bin: Some(bin.clone()),
            home: None,
            spawn: true,
            edge: "https://edge.cielon.com".into(),
            client: "client_workos_primary".into(),
            auth_mode: Some("workos".into()),
            callback_port: 27872,
            managed: false,
        };
        let cmd = dev_engine_command(&config, &bin, 0, Some("org_custom"), Some(SECONDARY_IDLE_EXIT_SECS)).unwrap();
        let envs: std::collections::HashMap<_, _> = cmd
            .get_envs()
            .filter_map(|(k, v)| Some((k.to_str()?.to_string(), v.and_then(|s| s.to_str()).map(str::to_string))))
            .collect();
        assert_eq!(envs.get("CIELON_EDGE_URL").and_then(|v| v.as_deref()), Some("https://edge.acme.internal"));
        assert_eq!(envs.get("CIELON_WORKOS_CLIENT_ID").and_then(|v| v.as_deref()), Some(""));
        assert_eq!(envs.get("CIELON_AUTH_MODE").and_then(|v| v.as_deref()), None);
    }

    #[test]
    fn org_spawner_respects_cooldown_per_org() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("data");
        let profile_root = data_dir.join("profiles/org_a");
        std::fs::create_dir_all(&profile_root).unwrap();
        let config = Config {
            port: 1,
            data_dir,
            bin: Some(dir.path().join("missing-engine")),
            home: None,
            spawn: true,
            edge: String::new(),
            client: String::new(),
            auth_mode: None,
            callback_port: 0,
            managed: false,
        };
        let mut spawner = Spawner::new();
        assert!(!spawner.start_org_if_due(&config, "org_a", &profile_root, SECONDARY_IDLE_EXIT_SECS));
        assert!(!spawner.starting_org("org_a"), "failed spawn must not trigger fast 100ms polling");
        // Cooldown prevents repeated spawn attempts within SPAWN_SPACING.
        assert!(spawner.org_last.contains_key("org_a"));
        assert!(!spawner.start_org_if_due(&config, "org_a", &profile_root, SECONDARY_IDLE_EXIT_SECS));
    }

    #[test]
    fn team_edge_url_and_cielon_app_reject_loopback_prefix_bypasses() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path();

        for (org, url) in [
            ("org_https", "https://edge.acme.internal/"),
            ("org_v4", "http://127.0.0.1:27640/"),
            ("org_local", "http://localhost:27640"),
            ("org_v6", "http://[::1]:27640/"),
        ] {
            std::fs::write(
                data_dir.join("teams.json"),
                serde_json::json!({ "teams": [{ "orgId": org, "edgeUrl": url }] }).to_string(),
            )
            .unwrap();
            assert_eq!(
                team_edge_url(data_dir, org).as_deref(),
                Some(url.trim_end_matches('/')),
                "expected valid team edge URL {url} to be accepted"
            );
        }

        for (org, bad) in [
            ("org_bad1", "http://localhost.evil.example"),
            ("org_bad2", "http://127.0.0.1.evil.example"),
            ("org_bad3", "http://127.0.0.10"),
            ("org_bad4", "http://localhost@evil.example"),
        ] {
            std::fs::write(
                data_dir.join("teams.json"),
                serde_json::json!({ "teams": [{ "orgId": org, "edgeUrl": bad }] }).to_string(),
            )
            .unwrap();
            assert_eq!(
                team_edge_url(data_dir, org),
                None,
                "expected spoofed team edge URL {bad} to be rejected"
            );
        }

        if !cfg!(feature = "selfhost") {
            let home = Path::new(if cfg!(windows) { r"C:\Users\someone" } else { "/Users/someone" });
            let prod = crate::auth::production();
            for good in [
                "https://edge.acme.internal",
                "http://127.0.0.1:27640",
                "http://localhost:27640",
                "http://[::1]:27640",
            ] {
                assert!(
                    Config::cielon_app(|_| None, home, None, good, "", Some("native".into()), prod.port).is_ok(),
                    "expected valid native custom edge {good} to be accepted"
                );
            }
            for bad in [
                "http://localhost.evil.example",
                "http://127.0.0.1.evil.example",
                "http://127.0.0.10",
                "http://localhost@evil.example",
            ] {
                assert!(
                    Config::cielon_app(|_| None, home, None, bad, "", Some("native".into()), prod.port).is_err(),
                    "expected spoofed native custom edge {bad} to be rejected"
                );
            }
        }
    }
}
