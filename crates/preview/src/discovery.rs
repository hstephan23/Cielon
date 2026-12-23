use std::{
    collections::{HashMap, HashSet},
    net::SocketAddr,
    path::{Path, PathBuf},
    time::Duration,
};
#[cfg(not(windows))]
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use cielon_proto::{LEGACY_ORIGIN_ENV, ORIGIN_ENV};

#[derive(Debug, Clone)]
pub struct Listener {
    pub pid: u32,
    pub parent: u32,
    pub cwd: PathBuf,
    pub args: Vec<String>,
    pub started_at: u64,
    pub address: SocketAddr,
    pub zeron_owned: bool,
    pub origin: Option<String>,
    pub chat_id: Option<String>,
    pub signing_in: bool,
    pub test_run: bool,
}

pub const SIGN_IN_ENV: &str = "CIELON_LOGIN_URL_FILE";
pub const LEGACY_SIGN_IN_ENV: &str = "ZERON_LOGIN_URL_FILE";

/// Synthetic origin marker for a SIP-stripped shell directly spawned by this engine on macOS,
/// whose `CIELON_ORIGIN` / `ZERON_ORIGIN` environment variable is hidden by SIP (`KERN_PROCARGS2` strips env).
pub(crate) const SIP_ENGINE_SHELL_ORIGIN: &str = "sip-shell";

enum EnvRead {
    Present(Vec<u8>),
    Empty { sip_shell: bool },
    Unreadable,
}

impl From<Option<Vec<u8>>> for EnvRead {
    fn from(value: Option<Vec<u8>>) -> Self {
        match value {
            Some(env) if !env.is_empty() => Self::Present(env),
            Some(_) => Self::Empty { sip_shell: false },
            None => Self::Unreadable,
        }
    }
}

const TEST_RUNNERS: &[&str] = &[
    "vitest",
    "jest",
    "mocha",
    "_mocha",
    "pytest",
    "py.test",
    "cargo-nextest",
];
const TEST_RUNNER_PACKAGES: &[&str] = &[
    "vitest",
    "@vitest",
    "jest",
    "jest-cli",
    "jest-worker",
    "@jest",
    "mocha",
];
const LAUNCHERS: &[&str] = &[
    "node", "nodejs", "npx", "bunx", "pnpx", "tsx", "ts-node", "env", "uv", "poetry", "pipenv",
    "exec", "x", "dlx", "run", "sh", "bash", "zsh", "pwsh", "powershell", "cmd",
];

fn program_name(word: &str) -> String {
    let name = Path::new(word)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(word)
        .to_lowercase();
    for extension in [".js", ".mjs", ".cjs", ".ts", ".mts", ".exe", ".cmd"] {
        if let Some(stem) = name.strip_suffix(extension) {
            return stem.to_owned();
        }
    }
    name
}

fn is_python(name: &str) -> bool {
    name.strip_prefix("python")
        .is_some_and(|version| version.chars().all(|c| c.is_ascii_digit() || c == '.'))
}

fn is_rust_test_binary(program: &str) -> bool {
    let path = Path::new(program);
    if path.parent().and_then(Path::file_name) != Some(std::ffi::OsStr::new("deps")) {
        return false;
    }
    let hashed = path
        .file_name()
        .and_then(|n| n.to_str())
        .map(strip_exe_suffix)
        .and_then(|n| n.rsplit_once('-'))
        .is_some_and(|(_, hash)| hash.len() == 16 && hash.chars().all(|c| c.is_ascii_hexdigit()));
    hashed || path.components().any(|c| c.as_os_str() == "target")
}

fn is_cmd_switch(arg: &str) -> bool {
    let Some(rest) = arg.strip_prefix('/') else {
        return false;
    };
    let lower = rest.to_ascii_lowercase();
    matches!(lower.as_str(), "c" | "k" | "d" | "s" | "q" | "a" | "u" | "r")
        || lower.starts_with("e:")
        || lower.starts_with("v:")
        || lower.starts_with("t:")
        || lower.starts_with("f:")
}

pub fn is_test_command(args: &[String]) -> bool {
    let Some(program) = args.first() else {
        return false;
    };
    if is_rust_test_binary(program)
        || args
            .iter()
            .take_while(|arg| *arg != "--")
            .any(|arg| arg == "--test-threads" || arg.starts_with("--test-threads="))
    {
        return true;
    }
    if program
        .rsplit(['/', '\\'])
        .next()
        .map(strip_exe_suffix)
        .and_then(|n| n.strip_suffix(".test"))
        .is_some_and(|stem| !stem.is_empty())
    {
        return true;
    }
    let mut after_cmd = false;
    let words: Vec<&str> = args
        .iter()
        .map(String::as_str)
        .take_while(|arg| *arg != "--")
        .filter(|arg| {
            if arg.starts_with('-') || arg.starts_with('+') {
                return false;
            }
            if after_cmd && is_cmd_switch(arg) {
                return false;
            }
            after_cmd = program_name(arg) == "cmd";
            true
        })
        .collect();
    let names: Vec<String> = words.iter().map(|word| program_name(word)).collect();
    let script = |name: Option<&String>| {
        name.is_some_and(|name| name == "test" || name.starts_with("test:"))
    };
    for (i, name) in names.iter().enumerate() {
        let command = i == 0
            || LAUNCHERS.contains(&names[i - 1].as_str())
            || is_python(&names[i - 1]);
        if command && TEST_RUNNERS.contains(&name.as_str()) {
            return true;
        }
        let path = Path::new(words[i]);
        let mut components = path.components().map(|c| c.as_os_str().to_str().unwrap_or(""));
        let mut previous = "";
        let in_runner_package = components.any(|component| {
            let found = previous == "node_modules" && TEST_RUNNER_PACKAGES.contains(&component);
            previous = component;
            found
        });
        if in_runner_package {
            return true;
        }
        let next = names.get(i + 1);
        let tested = match name.as_str() {
            "cargo" => next.is_some_and(|n| matches!(n.as_str(), "test" | "t" | "nextest")),
            "go" | "deno" => next.is_some_and(|n| n == "test"),
            "npm" | "npm-cli" | "pnpm" | "yarn" | "bun" => {
                script(next)
                    || (name.starts_with("npm") && next.is_some_and(|n| n == "t"))
                    || (next.is_some_and(|n| n == "run" || n == "run-script")
                        && script(names.get(i + 2)))
            }
            _ => false,
        };
        if tested {
            return true;
        }
    }
    false
}

impl Listener {
    pub fn belongs_to(&self, root: &Path) -> bool {
        #[cfg(windows)]
        {
            return match (self.cwd.to_str(), root.to_str()) {
                (Some(cwd), Some(root)) => windows_path_starts_with(cwd, root),
                _ => self.cwd.starts_with(root),
            };
        }
        #[cfg(not(windows))]
        self.cwd.starts_with(root)
    }

    pub(crate) fn is_authentication_command(&self) -> bool {
        self.args
            .iter()
            .skip(1)
            .take_while(|arg| arg.as_str() != "--")
            .any(|arg| {
                matches!(
                    arg.as_str(),
                    "login"
                        | "auth"
                        | "authenticate"
                        | "signin"
                        | "sign-in"
                        | "sso"
                        | "oauth"
                        | "oauth2"
                )
            })
    }

    pub(crate) fn is_test_run(&self) -> bool {
        self.test_run || is_test_command(&self.args)
    }
}

pub fn framework(args: &[String]) -> (&'static str, u8) {
    for (needle, name) in [
        ("vite", "Vite"),
        ("next", "Next.js"),
        ("astro", "Astro"),
        ("miniflare", "Miniflare"),
    ] {
        if args.iter().any(|arg| {
            let arg = arg.replace('\\', "/").to_lowercase();
            Path::new(&arg).file_stem().and_then(|s| s.to_str()) == Some(needle)
                || arg.contains(&format!("/{needle}/"))
                || arg.starts_with(&format!("{needle}-server"))
        }) {
            return (name, if needle == "miniflare" { 80 } else { 100 });
        }
    }
    if args.first().is_some_and(|s| {
        let normalized = s.replace('\\', "/");
        matches!(program_name(&normalized).as_str(), "node" | "bun" | "deno")
    }) {
        ("Node HTTP server", 50)
    } else {
        ("HTTP server", 40)
    }
}

pub fn command_identity(args: &[String]) -> String {
    let mut skip = false;
    let python_http = args.iter().any(|arg| arg == "http.server");
    args.iter()
        .filter_map(|arg| {
            if skip {
                skip = false;
                return None;
            }
            if matches!(arg.as_str(), "--port" | "-p" | "--inspect-port") {
                skip = true;
                return None;
            }
            if arg.starts_with("--port=")
                || arg.starts_with("PORT=")
                || arg.starts_with("--inspect-port=")
            {
                return None;
            }
            if python_http && arg.parse::<u16>().is_ok() {
                return None;
            }
            Some(arg.as_str())
        })
        .collect::<Vec<_>>()
        .join("\0")
}

pub async fn is_http(address: SocketAddr) -> bool {
    tokio::time::timeout(Duration::from_millis(800), async move {
        let mut socket = tokio::net::TcpStream::connect(address).await.ok()?;
        socket
            .write_all(
                format!(
                    "HEAD / HTTP/1.1\r\nHost: localhost:{}\r\nConnection: close\r\n\r\n",
                    address.port()
                )
                .as_bytes(),
            )
            .await
            .ok()?;
        let mut prefix = [0; 12];
        socket.read_exact(&mut prefix).await.ok()?;
        let version = &prefix[..9];
        let status = std::str::from_utf8(&prefix[9..])
            .ok()?
            .parse::<u16>()
            .ok()?;
        ((version == b"HTTP/1.1 " || version == b"HTTP/1.0 ") && (100..600).contains(&status))
            .then_some(())
    })
    .await
    .ok()
    .flatten()
    .is_some()
}

#[derive(Clone, Copy)]
struct Process {
    parent: u32,
    started_at: u64,
}

#[derive(Default)]
pub struct Origins {
    markers: HashMap<(u32, u64), (Option<String>, bool)>,
    unreadable: HashMap<(u32, u64), u8>,
    test_commands: HashMap<(u32, u64), bool>,
}

const UNREADABLE_TRIES: u8 = 3;

#[derive(Default)]
pub struct Owned {
    processes: HashMap<u32, Process>,
    pids: HashSet<u32>,
}

impl Owned {
    pub fn is_empty(&self) -> bool {
        self.pids.is_empty()
    }
    pub fn signature(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut pids: Vec<(u32, u64)> = self
            .pids
            .iter()
            .map(|pid| (*pid, self.processes.get(pid).map_or(0, |p| p.started_at)))
            .collect();
        pids.sort_unstable();
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        pids.hash(&mut hasher);
        hasher.finish()
    }
    pub fn len(&self) -> usize {
        self.pids.len()
    }
}

impl Origins {
    pub fn has_pending_retries(&self) -> bool {
        self.unreadable
            .values()
            .any(|&tries| tries < UNREADABLE_TRIES)
    }

    pub fn clear_unreadable(&mut self) {
        self.unreadable.clear();
    }

    fn resolve_env(
        &mut self,
        pid: u32,
        processes: &HashMap<u32, Process>,
        read: &mut impl FnMut(u32) -> EnvRead,
    ) -> (Option<String>, bool) {
        let engine = std::process::id();
        let mut pid = pid;
        let mut signing_in = false;
        for _ in 0..64 {
            if pid <= 1 || pid == engine {
                return (None, signing_in);
            }
            let Some(process) = processes.get(&pid) else {
                return (None, signing_in);
            };
            let key = (pid, process.started_at);
            let (marker, sign_in) = match self.markers.get(&key) {
                Some(marker) => marker.clone(),
                None => match read(pid) {
                    EnvRead::Present(environment) => {
                        let marker = (
                            origin_marker(&environment),
                            has_sign_in_variable(&environment),
                        );
                        self.markers.insert(key, marker.clone());
                        marker
                    }
                    EnvRead::Empty { sip_shell: true } if process.parent == engine => {
                        (Some(SIP_ENGINE_SHELL_ORIGIN.to_owned()), false)
                    }
                    EnvRead::Empty { .. } | EnvRead::Unreadable => (None, false),
                },
            };
            signing_in |= sign_in;
            if marker.is_some() {
                return (marker, signing_in);
            }
            if process.parent == pid {
                return (None, signing_in);
            }
            pid = process.parent;
        }
        (None, signing_in)
    }

    #[cfg_attr(not(any(target_os = "linux", windows)), allow(dead_code))]
    fn owned(
        &mut self,
        processes: HashMap<u32, Process>,
        mine: &HashSet<u32>,
        accept: &dyn Fn(&str) -> bool,
        mut read: impl FnMut(u32) -> Option<Vec<u8>>,
    ) -> Owned {
        self.owned_env_in(
            processes,
            mine,
            accept,
            |pid| EnvRead::from(read(pid)),
            |_| true,
        )
    }

    #[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
    fn owned_env(
        &mut self,
        processes: HashMap<u32, Process>,
        mine: &HashSet<u32>,
        accept: &dyn Fn(&str) -> bool,
        read: impl FnMut(u32) -> EnvRead,
    ) -> Owned {
        self.owned_env_in(processes, mine, accept, read, |_| true)
    }

    fn owned_env_in(
        &mut self,
        processes: HashMap<u32, Process>,
        mine: &HashSet<u32>,
        accept: &dyn Fn(&str) -> bool,
        mut read: impl FnMut(u32) -> EnvRead,
        mut accept_sip_shell: impl FnMut(u32) -> bool,
    ) -> Owned {
        let engine = std::process::id();
        let mut roots = HashSet::new();
        for (&pid, process) in &processes {
            if pid <= 1 || pid == engine || !mine.contains(&pid) {
                continue;
            }
            let key = (pid, process.started_at);
            let marker = match self.markers.get(&key) {
                Some((marker, _)) => marker.clone(),
                None if self.unreadable.get(&key).is_some_and(|n| *n >= UNREADABLE_TRIES) => continue,
                None => match read(pid) {
                    EnvRead::Present(environment) => {
                        let marker = origin_marker(&environment);
                        let sign_in = has_sign_in_variable(&environment);
                        self.markers.insert(key, (marker.clone(), sign_in));
                        self.unreadable.remove(&key);
                        marker
                    }
                    EnvRead::Empty { sip_shell: true } if process.parent == engine => {
                        self.unreadable.remove(&key);
                        Some(SIP_ENGINE_SHELL_ORIGIN.to_owned())
                    }
                    EnvRead::Empty { .. } => {
                        let tries = self.unreadable.entry(key).or_default();
                        *tries += 1;
                        if *tries >= UNREADABLE_TRIES {
                            self.unreadable.remove(&key);
                            self.markers.insert(key, (None, false));
                        }
                        continue;
                    }
                    EnvRead::Unreadable => {
                        *self.unreadable.entry(key).or_default() += 1;
                        continue;
                    }
                },
            };
            if marker.as_deref().is_some_and(|m| {
                if m == SIP_ENGINE_SHELL_ORIGIN {
                    accept_sip_shell(pid)
                } else {
                    accept(m)
                }
            }) {
                roots.insert(pid);
            }
        }
        let mut pids = HashSet::new();
        let mut outside = HashSet::new();
        for &start in processes.keys() {
            let mut path = Vec::new();
            let mut pid = start;
            let owned = loop {
                if roots.contains(&pid) || pids.contains(&pid) {
                    break true;
                }
                if pid <= 1 || pid == engine || outside.contains(&pid) || path.len() >= 64 {
                    break false;
                }
                let Some(process) = processes.get(&pid) else {
                    break false;
                };
                path.push(pid);
                if process.parent == pid {
                    break false;
                }
                pid = process.parent;
            };
            if owned {
                pids.extend(path);
                pids.extend(roots.get(&pid));
            } else {
                outside.extend(path);
            }
        }
        let alive: HashSet<_> = processes
            .iter()
            .map(|(pid, process)| (*pid, process.started_at))
            .collect();
        self.markers.retain(|key, _| alive.contains(key));
        self.unreadable.retain(|key, _| alive.contains(key));
        Owned { processes, pids }
    }

    fn under_test_run(
        &mut self,
        pid: u32,
        processes: &HashMap<u32, Process>,
        arguments: &mut impl FnMut(u32) -> Option<Vec<String>>,
    ) -> bool {
        let engine = std::process::id();
        let Some(mut pid) = processes.get(&pid).map(|p| p.parent) else {
            return false;
        };
        for _ in 0..64 {
            if pid <= 1 || pid == engine {
                return false;
            }
            let Some(process) = processes.get(&pid) else {
                return false;
            };
            if process.parent == engine {
                return false;
            }
            let key = (pid, process.started_at);
            let test = match self.test_commands.get(&key) {
                Some(test) => *test,
                None => match arguments(pid) {
                    Some(args) => {
                        let test = is_test_command(&args);
                        self.test_commands.insert(key, test);
                        test
                    }
                    None => false,
                },
            };
            if test {
                return true;
            }
            if process.parent == pid {
                return false;
            }
            pid = process.parent;
        }
        false
    }

    #[cfg_attr(not(any(target_os = "linux", windows)), allow(dead_code))]
    fn attribute(
        &mut self,
        listeners: &mut [Listener],
        processes: &HashMap<u32, Process>,
        mut read: impl FnMut(u32) -> Option<Vec<u8>>,
        arguments: impl FnMut(u32) -> Option<Vec<String>>,
    ) {
        self.attribute_env(listeners, processes, |pid| EnvRead::from(read(pid)), arguments);
    }

    fn attribute_env(
        &mut self,
        listeners: &mut [Listener],
        processes: &HashMap<u32, Process>,
        mut read: impl FnMut(u32) -> EnvRead,
        mut arguments: impl FnMut(u32) -> Option<Vec<String>>,
    ) {
        for listener in listeners.iter_mut() {
            let (origin, signing_in) = self.resolve_env(listener.pid, processes, &mut read);
            listener.signing_in = signing_in;
            listener.zeron_owned = origin.is_some();
            listener.origin = origin.filter(|origin| !origin.is_empty());
            listener.test_run = listener.zeron_owned
                && !signing_in
                && self.under_test_run(listener.pid, processes, &mut arguments);
        }
        let alive: HashSet<_> = processes
            .iter()
            .map(|(pid, process)| (*pid, process.started_at))
            .collect();
        self.markers.retain(|key, _| alive.contains(key));
        self.test_commands.retain(|key, _| alive.contains(key));
    }
}

fn strip_exe_suffix(name: &str) -> &str {
    let bytes = name.as_bytes();
    if bytes.len() >= 4 && bytes[bytes.len() - 4..].eq_ignore_ascii_case(b".exe") {
        &name[..bytes.len() - 4]
    } else {
        name
    }
}

#[cfg(any(windows, test))]
fn normalize_windows_path(path: &str) -> String {
    let stripped = if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = path.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        path.to_owned()
    };
    let mut normalized = stripped.replace('/', "\\").to_lowercase();
    while normalized.len() > 1 && normalized.ends_with('\\') {
        let bytes = normalized.as_bytes();
        // Keep drive root like "c:\" intact.
        if bytes.len() == 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            break;
        }
        normalized.pop();
    }
    normalized
}

#[cfg(any(windows, test))]
fn windows_path_starts_with(path: &str, root: &str) -> bool {
    let path = normalize_windows_path(path);
    let root = normalize_windows_path(root);
    if root.is_empty() {
        return false;
    }
    if path == root {
        return true;
    }
    if root.ends_with('\\') {
        path.starts_with(&root)
    } else {
        path.strip_prefix(&root)
            .is_some_and(|rest| rest.starts_with('\\'))
    }
}

#[cfg(any(windows, test))]
fn split_windows_command_line(cmd: &str) -> Vec<String> {
    let chars: Vec<char> = cmd.chars().collect();
    let len = chars.len();
    let mut i = 0;
    let mut args = Vec::new();
    while i < len && (chars[i] == ' ' || chars[i] == '\t') {
        i += 1;
    }
    if i >= len {
        return args;
    }

    // Parse argv[0] using CommandLineToArgvW rules: quotes toggle without backslash escaping.
    let mut first = String::new();
    let mut in_quotes = false;
    while i < len {
        let ch = chars[i];
        if ch == '"' {
            in_quotes = !in_quotes;
            i += 1;
        } else if !in_quotes && (ch == ' ' || ch == '\t') {
            break;
        } else {
            first.push(ch);
            i += 1;
        }
    }
    args.push(first);

    // Parse argv[1..] using Microsoft CRT / CommandLineToArgvW backslash-before-quote rules.
    while i < len {
        while i < len && (chars[i] == ' ' || chars[i] == '\t') {
            i += 1;
        }
        if i >= len {
            break;
        }
        let mut arg = String::new();
        let mut in_quotes = false;
        while i < len {
            let mut backslashes = 0;
            while i < len && chars[i] == '\\' {
                backslashes += 1;
                i += 1;
            }
            if i < len && chars[i] == '"' {
                for _ in 0..(backslashes / 2) {
                    arg.push('\\');
                }
                if backslashes % 2 == 1 {
                    arg.push('"');
                    i += 1;
                } else if in_quotes && i + 1 < len && chars[i + 1] == '"' {
                    arg.push('"');
                    i += 2;
                } else {
                    in_quotes = !in_quotes;
                    i += 1;
                }
                continue;
            }
            for _ in 0..backslashes {
                arg.push('\\');
            }
            if i >= len || (!in_quotes && (chars[i] == ' ' || chars[i] == '\t')) {
                break;
            }
            arg.push(chars[i]);
            i += 1;
        }
        args.push(arg);
    }
    args
}

#[cfg(any(windows, test))]
fn decode_windows_env_block(units: &[u16]) -> Vec<u8> {
    let mut out = Vec::new();
    for entry in units.split(|&u| u == 0) {
        if entry.is_empty() {
            break;
        }
        let text = String::from_utf16_lossy(entry);
        out.extend_from_slice(text.as_bytes());
        out.push(0);
    }
    out
}

#[cfg(any(windows, test))]
fn filetime_to_unix_ms(low: u32, high: u32) -> u64 {
    const WINDOWS_TO_UNIX_EPOCH_100NS: u64 = 116_444_736_000_000_000;
    let ticks = ((high as u64) << 32) | (low as u64);
    ticks
        .checked_sub(WINDOWS_TO_UNIX_EPOCH_100NS)
        .map_or(0, |since_unix| since_unix / 10_000)
}

fn has_variable_in(environment: &[u8], name: &str, case_insensitive: bool) -> bool {
    environment.split(|b| *b == 0).any(|entry| {
        let Some(eq) = entry.iter().position(|b| *b == b'=') else {
            return false;
        };
        let key = &entry[..eq];
        if case_insensitive {
            key.eq_ignore_ascii_case(name.as_bytes())
        } else {
            key == name.as_bytes()
        }
    })
}

fn has_variable(environment: &[u8], name: &str) -> bool {
    has_variable_in(environment, name, cfg!(windows))
}

fn has_sign_in_variable(environment: &[u8]) -> bool {
    has_variable(environment, SIGN_IN_ENV) || has_variable(environment, LEGACY_SIGN_IN_ENV)
}

fn origin_marker_for(environment: &[u8], name: &str, case_insensitive: bool) -> Option<String> {
    environment.split(|b| *b == 0).find_map(|entry| {
        let eq = entry.iter().position(|b| *b == b'=')?;
        let key = &entry[..eq];
        let matched = if case_insensitive {
            key.eq_ignore_ascii_case(name.as_bytes())
        } else {
            key == name.as_bytes()
        };
        matched.then(|| String::from_utf8_lossy(&entry[eq + 1..]).into_owned())
    })
}

fn origin_marker_in(environment: &[u8], case_insensitive: bool) -> Option<String> {
    origin_marker_for(environment, ORIGIN_ENV, case_insensitive)
        .or_else(|| origin_marker_for(environment, LEGACY_ORIGIN_ENV, case_insensitive))
}

fn origin_marker(environment: &[u8]) -> Option<String> {
    origin_marker_in(environment, cfg!(windows))
}

#[cfg(target_os = "linux")]
fn linux_clock() -> (u64, u64) {
    let boot = std::fs::read_to_string("/proc/stat")
        .ok()
        .and_then(|s| {
            s.lines().find_map(|line| {
                line.strip_prefix("btime ")
                    .and_then(|v| v.parse::<u64>().ok())
            })
        })
        .unwrap_or(0);
    let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as u64;
    (boot, ticks)
}
#[cfg(target_os = "linux")]
fn linux_started_at(stat_fields: &[&str], boot: u64, ticks: u64) -> u64 {
    boot * 1000
        + stat_fields
            .get(19)
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0)
            * 1000
            / ticks
}

#[cfg(target_os = "linux")]
pub fn same_process(pid: u32, started_at: u64) -> bool {
    let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    let Some((_, tail)) = stat.rsplit_once(") ") else {
        return false;
    };
    let fields: Vec<_> = tail.split_whitespace().collect();
    let (boot, ticks) = linux_clock();
    linux_started_at(&fields, boot, ticks) == started_at
}

#[cfg(all(test, target_os = "linux"))]
pub(crate) fn current_process_started_at() -> u64 {
    let pid = std::process::id();
    let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return 0;
    };
    let Some((_, tail)) = stat.rsplit_once(") ") else {
        return 0;
    };
    let fields: Vec<_> = tail.split_whitespace().collect();
    let (boot, ticks) = linux_clock();
    linux_started_at(&fields, boot, ticks)
}

#[cfg(target_os = "linux")]
pub fn listeners(origins: &mut Origins) -> Option<Vec<Listener>> {
    linux_listeners(origins, None)
}

#[cfg(target_os = "linux")]
pub fn owned(origins: &mut Origins, accept: &dyn Fn(&str) -> bool) -> Option<Owned> {
    use std::{fs, os::unix::fs::MetadataExt};
    let (boot, ticks) = linux_clock();
    let uid = unsafe { libc::geteuid() };
    let mut processes = HashMap::new();
    let mut mine = HashSet::new();
    for process in fs::read_dir("/proc").ok()?.flatten() {
        let Ok(pid) = process.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let path = process.path();
        let Ok(stat) = fs::read_to_string(path.join("stat")) else {
            continue;
        };
        let Some((_, tail)) = stat.rsplit_once(") ") else {
            continue;
        };
        let fields: Vec<_> = tail.split_whitespace().collect();
        let Some(parent) = fields.get(1).and_then(|v| v.parse().ok()) else {
            continue;
        };
        if fs::metadata(&path).is_ok_and(|m| m.uid() == uid) {
            mine.insert(pid);
        }
        processes.insert(pid, Process { parent, started_at: linux_started_at(&fields, boot, ticks) });
    }
    Some(origins.owned(processes, &mine, accept, |pid| {
        fs::read(format!("/proc/{pid}/environ")).ok()
    }))
}

#[cfg(target_os = "linux")]
pub fn owned_listeners(origins: &mut Origins, owned: &Owned) -> Option<Vec<Listener>> {
    if owned.is_empty() {
        return Some(Vec::new());
    }
    linux_listeners(origins, Some(&owned.pids))
}

#[cfg(target_os = "linux")]
fn linux_listeners(origins: &mut Origins, only: Option<&HashSet<u32>>) -> Option<Vec<Listener>> {
    use std::{fs, os::unix::fs::MetadataExt};
    let mut sockets = HashMap::new();
    let mut tables = 0;
    for (file, ipv6) in [("/proc/net/tcp", false), ("/proc/net/tcp6", true)] {
        if let Ok(text) = fs::read_to_string(file) {
            tables += 1;
            for line in text.lines().skip(1) {
                let parts: Vec<_> = line.split_whitespace().collect();
                if parts.len() <= 9 || parts[3] != "0A" {
                    continue;
                }
                if let Some(address) = proc_address(parts[1], ipv6) {
                    sockets.insert(parts[9].to_string(), address);
                }
            }
        }
    }
    if tables == 0 {
        return None;
    }
    let (boot, ticks) = linux_clock();
    let uid = unsafe { libc::geteuid() };
    let mut result = Vec::new();
    let mut processes = HashMap::new();
    for process in fs::read_dir("/proc").ok()?.flatten() {
        let Ok(pid) = process.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let path = process.path();
        if !fs::metadata(&path).is_ok_and(|m| m.uid() == uid) {
            continue;
        }
        let Ok(stat) = fs::read_to_string(path.join("stat")) else {
            continue;
        };
        let Some((_, tail)) = stat.rsplit_once(") ") else {
            continue;
        };
        let fields: Vec<_> = tail.split_whitespace().collect();
        let Some(parent) = fields.get(1).and_then(|v| v.parse().ok()) else {
            continue;
        };
        let started_at = linux_started_at(&fields, boot, ticks);
        processes.insert(pid, Process { parent, started_at });
        if only.is_some_and(|only| !only.contains(&pid)) {
            continue;
        }
        let Ok(fds) = fs::read_dir(path.join("fd")) else {
            continue;
        };
        let addresses: Vec<SocketAddr> = fds
            .flatten()
            .filter_map(|fd| {
                let link = fs::read_link(fd.path()).ok()?;
                let link = link.to_string_lossy();
                let inode = link.strip_prefix("socket:[")?.strip_suffix(']')?;
                sockets.get(inode).copied()
            })
            .collect();
        if addresses.is_empty() {
            continue;
        }
        let Ok(cwd) = fs::read_link(path.join("cwd")) else {
            continue;
        };
        let args = linux_arguments(pid).unwrap_or_default();
        for address in addresses {
            result.push(Listener {
                pid,
                parent,
                cwd: cwd.clone(),
                args: args.clone(),
                started_at,
                address,
                zeron_owned: false,
                origin: None,
                chat_id: None,
                signing_in: false,
                test_run: false,
            });
        }
    }
    origins.attribute(
        &mut result,
        &processes,
        |pid| fs::read(format!("/proc/{pid}/environ")).ok(),
        linux_arguments,
    );
    result.sort_by_key(|l| (l.address, l.pid));
    result.dedup_by_key(|l| (l.address, l.pid));
    Some(result)
}

#[cfg(target_os = "linux")]
fn linux_arguments(pid: u32) -> Option<Vec<String>> {
    Some(
        std::fs::read(format!("/proc/{pid}/cmdline"))
            .ok()?
            .split(|b| *b == 0)
            .filter(|b| !b.is_empty())
            .map(|b| String::from_utf8_lossy(b).into_owned())
            .collect(),
    )
}

#[cfg(target_os = "linux")]
fn proc_address(value: &str, ipv6: bool) -> Option<SocketAddr> {
    let (host, port) = value.split_once(':')?;
    let port = u16::from_str_radix(port, 16).ok()?;
    let ip = if ipv6 {
        if host.len() != 32 {
            return None;
        }
        let mut bytes = [0; 16];
        for (i, chunk) in host.as_bytes().chunks_exact(8).enumerate() {
            bytes[i * 4..i * 4 + 4].copy_from_slice(
                &u32::from_str_radix(std::str::from_utf8(chunk).ok()?, 16)
                    .ok()?
                    .to_le_bytes(),
            );
        }
        IpAddr::V6(Ipv6Addr::from(bytes))
    } else {
        IpAddr::V4(Ipv4Addr::from(
            u32::from_str_radix(host, 16).ok()?.to_le_bytes(),
        ))
    };
    if !ip.is_loopback() && !ip.is_unspecified() {
        return None;
    }
    Some(SocketAddr::new(
        if ip.is_unspecified() {
            if ipv6 {
                Ipv6Addr::LOCALHOST.into()
            } else {
                Ipv4Addr::LOCALHOST.into()
            }
        } else {
            ip
        },
        port,
    ))
}

#[cfg(target_os = "macos")]
fn parse_lstart(parts: &[&str]) -> u64 {
    use chrono::TimeZone;
    chrono::NaiveDateTime::parse_from_str(&parts.join(" "), "%a %b %e %T %Y")
        .ok()
        .and_then(|d| chrono::Local.from_local_datetime(&d).earliest())
        .map(|d| d.timestamp_millis().max(0) as u64)
        .unwrap_or(0)
}

#[cfg(target_os = "macos")]
pub fn same_process(pid: u32, started_at: u64) -> bool {
    libproc::started_at(pid).is_some_and(|at| at == started_at)
}

#[cfg(all(test, target_os = "macos"))]
pub(crate) fn current_process_started_at() -> u64 {
    libproc::started_at(std::process::id()).unwrap_or(0)
}

#[cfg(target_os = "macos")]
pub fn listeners(origins: &mut Origins) -> Option<Vec<Listener>> {
    let Some(sockets) = libproc::listening_sockets(None) else {
        tracing::debug!("preview scan: libproc sockets unreadable; asking lsof");
        return lsof_listeners(origins);
    };
    if sockets.is_empty() {
        return Some(Vec::new());
    }
    let processes = libproc::process_table()?;
    Some(macos_listeners(origins, sockets, &processes))
}

#[cfg(target_os = "macos")]
pub fn owned(origins: &mut Origins, accept: &dyn Fn(&str) -> bool) -> Option<Owned> {
    let processes = libproc::process_table()?;
    let mine: HashSet<u32> = libproc::pids(unsafe { libc::geteuid() }).into_iter().collect();
    Some(origins.owned_env(processes, &mine, accept, read_env))
}

#[cfg(target_os = "macos")]
pub fn owned_for_roots(
    origins: &mut Origins,
    accept: &dyn Fn(&str) -> bool,
    roots: &[PathBuf],
) -> Option<Owned> {
    let processes = libproc::process_table()?;
    let mine: HashSet<u32> = libproc::pids(unsafe { libc::geteuid() }).into_iter().collect();
    Some(origins.owned_env_in(processes, &mine, accept, read_env, |pid| {
        libproc::cwd(pid)
            .and_then(|cwd| std::fs::canonicalize(cwd).ok())
            .is_some_and(|cwd| roots.iter().any(|root| cwd.starts_with(root)))
    }))
}

#[cfg(not(target_os = "macos"))]
pub fn owned_for_roots(
    origins: &mut Origins,
    accept: &dyn Fn(&str) -> bool,
    _roots: &[PathBuf],
) -> Option<Owned> {
    owned(origins, accept)
}

#[cfg(target_os = "macos")]
pub fn owned_listeners(origins: &mut Origins, owned: &Owned) -> Option<Vec<Listener>> {
    if owned.is_empty() {
        return Some(Vec::new());
    }
    let Some(sockets) = libproc::listening_sockets(Some(&owned.pids)) else {
        tracing::debug!("preview scan: libproc sockets unreadable; asking lsof");
        let mut all = lsof_listeners(origins)?;
        all.retain(|listener| owned.pids.contains(&listener.pid));
        return Some(all);
    };
    Some(macos_listeners(origins, sockets, &owned.processes))
}

#[cfg(target_os = "macos")]
fn macos_listeners(
    origins: &mut Origins,
    sockets: Vec<(u32, Option<IpAddr>, u16)>,
    processes: &HashMap<u32, Process>,
) -> Vec<Listener> {
    let mut result = Vec::new();
    for (pid, ip, port) in sockets {
        let addresses = match ip {
            None => vec![
                SocketAddr::new(Ipv4Addr::LOCALHOST.into(), port),
                SocketAddr::new(Ipv6Addr::LOCALHOST.into(), port),
            ],
            Some(ip) if ip.is_loopback() => vec![SocketAddr::new(ip, port)],
            Some(_) => continue,
        };
        let Some(process) = processes.get(&pid) else {
            continue;
        };
        let Some(cwd) = libproc::cwd(pid).and_then(|cwd| std::fs::canonicalize(cwd).ok()) else {
            continue;
        };
        let Some(args) = libproc::arguments(pid) else {
            continue;
        };
        for address in addresses {
            result.push(Listener {
                pid,
                parent: process.parent,
                cwd: cwd.clone(),
                args: args.clone(),
                started_at: process.started_at,
                address,
                zeron_owned: false,
                origin: None,
                chat_id: None,
                signing_in: false,
                test_run: false,
            });
        }
    }
    origins.attribute_env(&mut result, processes, read_env, libproc::arguments);
    result.sort_by_key(|l| (l.address, l.pid));
    result.dedup_by_key(|l| (l.address, l.pid));
    result
}

#[cfg(target_os = "macos")]
fn command_output(program: &str, args: &[&str], timeout: Duration) -> Option<Vec<u8>> {
    use std::{io::Read, process::Stdio};
    let mut child = std::process::Command::new(program)
        .args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut output = Vec::new();
        let _ = stdout.read_to_end(&mut output);
        output
    });
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20))
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    reader.join().ok()
}

#[cfg(target_os = "macos")]
fn read_env(pid: u32) -> EnvRead {
    let Some(buffer) = procargs(pid) else {
        return EnvRead::Unreadable;
    };
    match procargs_environment(&buffer) {
        Some(env) if !env.is_empty() => EnvRead::Present(env),
        Some(_) => {
            let sip_shell = procargs_exec_path(&buffer)
                .as_deref()
                .is_some_and(is_sip_shell_path);
            EnvRead::Empty { sip_shell }
        }
        None => EnvRead::Unreadable,
    }
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn is_sip_shell_path(exec_path: &str) -> bool {
    matches!(
        exec_path,
        "/bin/sh"
            | "/bin/bash"
            | "/bin/zsh"
            | "/bin/dash"
            | "/bin/ksh"
            | "/bin/csh"
            | "/bin/tcsh"
    )
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn procargs_exec_path(buffer: &[u8]) -> Option<String> {
    let rest = buffer.get(4..)?;
    let end = rest.iter().position(|b| *b == 0)?;
    (!rest[..end].is_empty()).then(|| String::from_utf8_lossy(&rest[..end]).into_owned())
}

#[cfg(target_os = "macos")]
fn procargs(pid: u32) -> Option<Vec<u8>> {
    let mut argmax: libc::c_int = 0;
    let mut size = std::mem::size_of::<libc::c_int>();
    let mut mib = [libc::CTL_KERN, libc::KERN_ARGMAX];
    if unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            2,
            (&mut argmax as *mut libc::c_int).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    } != 0
        || argmax <= 0
    {
        return None;
    }
    let mut buffer = vec![0u8; argmax as usize];
    let mut size = buffer.len();
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid as libc::c_int];
    if unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            3,
            buffer.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    } != 0
    {
        return None;
    }
    buffer.truncate(size);
    Some(buffer)
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn procargs_arguments(buffer: &[u8]) -> Option<Vec<String>> {
    let argc = i32::from_ne_bytes(buffer.get(..4)?.try_into().ok()?);
    let rest = buffer.get(4..)?;
    let rest = &rest[rest.iter().position(|b| *b == 0)?..];
    let rest = &rest[rest.iter().position(|b| *b != 0).unwrap_or(rest.len())..];
    let argv: Vec<_> = rest
        .split(|b| *b == 0)
        .take(argc.max(0) as usize)
        .map(String::from_utf8_lossy)
        .collect();
    Some(argv.join(" ").split_whitespace().map(str::to_owned).collect())
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn procargs_environment(buffer: &[u8]) -> Option<Vec<u8>> {
    let argc = i32::from_ne_bytes(buffer.get(..4)?.try_into().ok()?);
    let rest = buffer.get(4..)?;
    let rest = &rest[rest.iter().position(|b| *b == 0)?..];
    let rest = &rest[rest.iter().position(|b| *b != 0).unwrap_or(rest.len())..];
    let mut entries = rest.split(|b| *b == 0);
    for _ in 0..argc.max(0) {
        entries.next()?;
    }
    let mut environment = Vec::new();
    for entry in entries.take_while(|entry| !entry.is_empty()) {
        environment.extend_from_slice(entry);
        environment.push(0);
    }
    Some(environment)
}

#[cfg(target_os = "macos")]
fn lsof_listeners(origins: &mut Origins) -> Option<Vec<Listener>> {
    const TIMEOUT: Duration = Duration::from_secs(10);
    let uid = unsafe { libc::geteuid() }.to_string();
    let fields = |arguments: &[&str]| -> Option<Vec<(u32, String)>> {
        let output = command_output("/usr/sbin/lsof", arguments, TIMEOUT)?;
        let mut pid = 0;
        let mut values = Vec::new();
        for field in output.split(|b| *b == 0) {
            let field = String::from_utf8_lossy(field);
            let field = field.trim_start_matches('\n');
            if let Some(value) = field.strip_prefix('p') {
                pid = value.parse().unwrap_or(0);
            }
            if let Some(value) = field.strip_prefix('n') {
                values.push((pid, value.to_owned()));
            }
        }
        Some(values)
    };
    let sockets = fields(&["-nP", "-a", "-u", &uid, "-iTCP", "-sTCP:LISTEN", "-F0pn"])?;
    if sockets.is_empty() {
        return Some(Vec::new());
    }
    let cwds: HashMap<_, _> = fields(&["-nP", "-a", "-u", &uid, "-d", "cwd", "-F0pn"])?
        .into_iter()
        .collect();
    let mut processes = HashMap::new();
    let mut commands = HashMap::new();
    let table = command_output("/bin/ps", &["-axo", "pid=,ppid=,lstart=,command="], TIMEOUT)?;
    for line in String::from_utf8_lossy(&table).lines() {
        let parts: Vec<_> = line.split_whitespace().collect();
        if parts.len() < 8 {
            continue;
        }
        let (Ok(pid), Ok(parent)) = (parts[0].parse::<u32>(), parts[1].parse::<u32>()) else {
            continue;
        };
        let started_at = parse_lstart(&parts[2..7]);
        processes.insert(pid, Process { parent, started_at });
        commands.insert(
            pid,
            parts[7..].iter().map(|s| s.to_string()).collect::<Vec<_>>(),
        );
    }
    let mut result = Vec::new();
    for (pid, socket) in sockets {
        let Some(cwd) = cwds.get(&pid).and_then(|s| std::fs::canonicalize(s).ok()) else {
            continue;
        };
        let (Some(process), Some(args)) = (processes.get(&pid), commands.get(&pid)) else {
            continue;
        };
        let addresses = if let Some(port) = socket
            .strip_prefix("*:")
            .and_then(|p| p.parse::<u16>().ok())
        {
            vec![
                SocketAddr::new(Ipv4Addr::LOCALHOST.into(), port),
                SocketAddr::new(Ipv6Addr::LOCALHOST.into(), port),
            ]
        } else {
            socket
                .parse::<SocketAddr>()
                .ok()
                .filter(|a| a.ip().is_loopback())
                .into_iter()
                .collect()
        };
        for address in addresses {
            result.push(Listener {
                pid,
                parent: process.parent,
                cwd: cwd.clone(),
                args: args.clone(),
                started_at: process.started_at,
                address,
                zeron_owned: false,
                origin: None,
                chat_id: None,
                signing_in: false,
                test_run: false,
            });
        }
    }
    origins.attribute_env(&mut result, &processes, read_env, |pid| commands.get(&pid).cloned());
    result.sort_by_key(|l| (l.address, l.pid));
    result.dedup_by_key(|l| (l.address, l.pid));
    Some(result)
}

#[cfg(target_os = "macos")]
mod libproc {
    use super::Process;
    use std::{
        collections::HashMap,
        ffi::c_int,
        net::{IpAddr, Ipv4Addr, Ipv6Addr},
        os::unix::ffi::OsStrExt,
        path::PathBuf,
    };

    const PROC_PIDFDSOCKETINFO: c_int = 3;
    const SOCKET_FDINFO_SIZE: usize = 792;
    const SOI_FAMILY: usize = 184;
    const SOI_KIND: usize = 256;
    const INSI_LPORT: usize = 268;
    const INSI_LADDR: usize = 312;
    const INSI_LADDR_V4: usize = INSI_LADDR + 12;
    const TCPSI_STATE: usize = 344;
    const SOCKINFO_TCP: i32 = 2;
    const TSI_S_LISTEN: i32 = 1;
    const PROC_UID_ONLY: u32 = 4;

    const KINFO_PROC_SIZE: usize = 648;
    const P_STARTTIME_SEC: usize = 0;
    const P_PID: usize = 40;
    const E_PPID: usize = 560;

    fn i32_at(bytes: &[u8], at: usize) -> i32 {
        i32::from_ne_bytes(bytes[at..at + 4].try_into().unwrap())
    }

    pub fn listening_sockets(
        only: Option<&std::collections::HashSet<u32>>,
    ) -> Option<Vec<(u32, Option<IpAddr>, u16)>> {
        let uid = unsafe { libc::geteuid() };
        let mut sockets = Vec::new();
        let pids: Vec<u32> = match only {
            Some(only) => only.iter().copied().collect(),
            None => pids(uid),
        };
        for pid in pids {
            for fd in socket_fds(pid) {
                let mut record = [0u64; SOCKET_FDINFO_SIZE / 8];
                let read = unsafe {
                    libc::proc_pidfdinfo(
                        pid as c_int,
                        fd,
                        PROC_PIDFDSOCKETINFO,
                        record.as_mut_ptr().cast(),
                        SOCKET_FDINFO_SIZE as c_int,
                    )
                };
                if read <= 0 {
                    if std::io::Error::last_os_error().raw_os_error() == Some(libc::ENOMEM) {
                        return None;
                    }
                    continue;
                }
                if read as usize != SOCKET_FDINFO_SIZE {
                    return None;
                }
                let bytes: &[u8] =
                    unsafe { std::slice::from_raw_parts(record.as_ptr().cast(), SOCKET_FDINFO_SIZE) };
                if let Some((ip, port)) = tcp_listener(bytes) {
                    sockets.push((pid, ip, port));
                }
            }
        }
        Some(sockets)
    }

    fn tcp_listener(record: &[u8]) -> Option<(Option<IpAddr>, u16)> {
        if i32_at(record, SOI_KIND) != SOCKINFO_TCP || i32_at(record, TCPSI_STATE) != TSI_S_LISTEN {
            return None;
        }
        let port = u16::from_be_bytes([record[INSI_LPORT], record[INSI_LPORT + 1]]);
        let ip: IpAddr = match i32_at(record, SOI_FAMILY) {
            libc::AF_INET => {
                let v4: [u8; 4] = record[INSI_LADDR_V4..INSI_LADDR_V4 + 4].try_into().ok()?;
                Ipv4Addr::from(v4).into()
            }
            libc::AF_INET6 => {
                let v6: [u8; 16] = record[INSI_LADDR..INSI_LADDR + 16].try_into().ok()?;
                Ipv6Addr::from(v6).into()
            }
            _ => return None,
        };
        Some(((!ip.is_unspecified()).then_some(ip), port))
    }

    pub fn pids(uid: libc::uid_t) -> Vec<u32> {
        let needed = unsafe { libc::proc_listpids(PROC_UID_ONLY, uid, std::ptr::null_mut(), 0) };
        if needed <= 0 {
            return Vec::new();
        }
        let mut pids = vec![0 as c_int; needed as usize / 4 + 64];
        let read = unsafe {
            libc::proc_listpids(PROC_UID_ONLY, uid, pids.as_mut_ptr().cast(), (pids.len() * 4) as c_int)
        };
        pids.truncate(read.max(0) as usize / 4);
        pids.into_iter().filter(|pid| *pid > 0).map(|pid| pid as u32).collect()
    }

    fn socket_fds(pid: u32) -> Vec<c_int> {
        let entry = std::mem::size_of::<libc::proc_fdinfo>();
        let needed =
            unsafe { libc::proc_pidinfo(pid as c_int, libc::PROC_PIDLISTFDS, 0, std::ptr::null_mut(), 0) };
        if needed <= 0 {
            return Vec::new();
        }
        let mut fds = vec![libc::proc_fdinfo { proc_fd: 0, proc_fdtype: 0 }; needed as usize / entry + 16];
        let read = unsafe {
            libc::proc_pidinfo(
                pid as c_int,
                libc::PROC_PIDLISTFDS,
                0,
                fds.as_mut_ptr().cast(),
                (fds.len() * entry) as c_int,
            )
        };
        fds.truncate(read.max(0) as usize / entry);
        fds.into_iter()
            .filter(|fd| fd.proc_fdtype == libc::PROX_FDTYPE_SOCKET as u32)
            .map(|fd| fd.proc_fd)
            .collect()
    }

    pub fn process_table() -> Option<HashMap<u32, Process>> {
        let mut mib = [libc::CTL_KERN, libc::KERN_PROC, libc::KERN_PROC_ALL];
        for _ in 0..3 {
            let mut size = 0;
            if unsafe {
                libc::sysctl(mib.as_mut_ptr(), 3, std::ptr::null_mut(), &mut size, std::ptr::null_mut(), 0)
            } != 0
            {
                return None;
            }
            size += size / 8 + KINFO_PROC_SIZE * 16;
            let mut buffer = vec![0u64; size / 8 + 1];
            let mut size = buffer.len() * 8;
            if unsafe {
                libc::sysctl(mib.as_mut_ptr(), 3, buffer.as_mut_ptr().cast(), &mut size, std::ptr::null_mut(), 0)
            } != 0
            {
                if std::io::Error::last_os_error().raw_os_error() == Some(libc::ENOMEM) {
                    continue;
                }
                return None;
            }
            if !size.is_multiple_of(KINFO_PROC_SIZE) {
                return None;
            }
            let bytes: &[u8] = unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast(), size) };
            let mut table = HashMap::new();
            for record in bytes.as_chunks::<KINFO_PROC_SIZE>().0 {
                let seconds = i64::from_ne_bytes(record[P_STARTTIME_SEC..P_STARTTIME_SEC + 8].try_into().ok()?);
                let pid = i32_at(record, P_PID);
                let parent = i32_at(record, E_PPID);
                if pid < 0 {
                    continue;
                }
                table.insert(
                    pid as u32,
                    Process {
                        parent: parent.max(0) as u32,
                        started_at: (seconds.max(0) as u64) * 1000,
                    },
                );
            }
            return Some(table);
        }
        None
    }

    pub fn started_at(pid: u32) -> Option<u64> {
        let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of::<libc::proc_bsdinfo>() as c_int;
        let read = unsafe {
            libc::proc_pidinfo(pid as c_int, libc::PROC_PIDTBSDINFO, 0, (&mut info as *mut libc::proc_bsdinfo).cast(), size)
        };
        (read == size).then_some(info.pbi_start_tvsec * 1000)
    }

    pub fn cwd(pid: u32) -> Option<PathBuf> {
        let mut info: libc::proc_vnodepathinfo = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of::<libc::proc_vnodepathinfo>() as c_int;
        let read = unsafe {
            libc::proc_pidinfo(
                pid as c_int,
                libc::PROC_PIDVNODEPATHINFO,
                0,
                (&mut info as *mut libc::proc_vnodepathinfo).cast(),
                size,
            )
        };
        if read != size {
            return None;
        }
        let path: &[u8] = unsafe {
            std::slice::from_raw_parts(info.pvi_cdir.vip_path.as_ptr().cast(), std::mem::size_of_val(&info.pvi_cdir.vip_path))
        };
        let path = &path[..path.iter().position(|b| *b == 0)?];
        (!path.is_empty()).then(|| PathBuf::from(std::ffi::OsStr::from_bytes(path)))
    }

    pub fn arguments(pid: u32) -> Option<Vec<String>> {
        super::procargs(pid).and_then(|buffer| super::procargs_arguments(&buffer))
    }
}

#[cfg(windows)]
mod windows {
    use super::{
        Listener, Origins, Owned, Process, decode_windows_env_block, filetime_to_unix_ms,
        split_windows_command_line,
    };
    use std::{
        collections::{HashMap, HashSet},
        ffi::c_void,
        net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
        path::PathBuf,
    };
    use windows_sys::Win32::{
        Foundation::{
            CloseHandle, ERROR_INSUFFICIENT_BUFFER, FILETIME, HANDLE, INVALID_HANDLE_VALUE,
            STILL_ACTIVE,
        },
        NetworkManagement::IpHelper::{
            GetExtendedTcpTable, MIB_TCP_STATE_LISTEN, MIB_TCP6ROW_OWNER_PID,
            MIB_TCP6TABLE_OWNER_PID, MIB_TCPROW_OWNER_PID, MIB_TCPTABLE_OWNER_PID,
            TCP_TABLE_OWNER_PID_LISTENER,
        },
        Networking::WinSock::{AF_INET, AF_INET6},
        Security::{EqualSid, GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser},
        System::{
            Diagnostics::{
                Debug::ReadProcessMemory,
                ToolHelp::{
                    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
                    TH32CS_SNAPPROCESS,
                },
            },
            Memory::{MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_GUARD, PAGE_NOACCESS, VirtualQueryEx},
            Threading::{
                GetCurrentProcess, GetExitCodeProcess, GetProcessTimes, OpenProcess,
                OpenProcessToken, PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION,
                PROCESS_VM_READ,
            },
        },
    };

    const PROCESS_BASIC_INFORMATION_CLASS: u32 = 0;
    const RTL_USER_PROC_PARAMS_NORMALIZED: u32 = 1;
    const MAX_UNICODE_STRING_BYTES: usize = 64 * 1024;
    const MAX_ENV_BYTES: usize = 512 * 1024;

    #[cfg(target_pointer_width = "64")]
    const PEB_PROCESS_PARAMETERS_OFFSET: usize = 0x20;
    #[cfg(target_pointer_width = "32")]
    const PEB_PROCESS_PARAMETERS_OFFSET: usize = 0x10;

    const PARAMS_FLAGS_OFFSET: usize = 0x08;
    #[cfg(target_pointer_width = "64")]
    const PARAMS_CURRENT_DIR_DOS_PATH_OFFSET: usize = 0x38;
    #[cfg(target_pointer_width = "32")]
    const PARAMS_CURRENT_DIR_DOS_PATH_OFFSET: usize = 0x24;
    #[cfg(target_pointer_width = "64")]
    const PARAMS_COMMAND_LINE_OFFSET: usize = 0x70;
    #[cfg(target_pointer_width = "32")]
    const PARAMS_COMMAND_LINE_OFFSET: usize = 0x40;
    #[cfg(target_pointer_width = "64")]
    const PARAMS_ENV_PTR_OFFSET: usize = 0x80;
    #[cfg(target_pointer_width = "32")]
    const PARAMS_ENV_PTR_OFFSET: usize = 0x48;
    #[cfg(target_pointer_width = "64")]
    const PARAMS_ENV_SIZE_OFFSET: usize = 0x3F0;
    #[cfg(target_pointer_width = "32")]
    const PARAMS_ENV_SIZE_OFFSET: usize = 0x290;

    #[repr(C)]
    #[derive(Default)]
    struct ProcessBasicInformation {
        exit_status: i32,
        peb_base_address: usize,
        affinity_mask: usize,
        base_priority: i32,
        unique_process_id: usize,
        inherited_from_unique_process_id: usize,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct UnicodeString {
        length: u16,
        maximum_length: u16,
        buffer: usize,
    }

    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtQueryInformationProcess(
            process_handle: HANDLE,
            process_information_class: u32,
            process_information: *mut c_void,
            process_information_length: u32,
            return_length: *mut u32,
        ) -> i32;
    }

    struct OwnedHandle(HANDLE);

    impl OwnedHandle {
        fn new(handle: HANDLE) -> Option<Self> {
            if handle.is_null() || handle == INVALID_HANDLE_VALUE {
                None
            } else {
                Some(Self(handle))
            }
        }

        fn as_raw(&self) -> HANDLE {
            self.0
        }
    }

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }

    fn process_started_at(handle: HANDLE) -> Option<u64> {
        let mut creation = FILETIME::default();
        let mut exit = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        let ok = unsafe {
            GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user) != 0
        };
        if !ok {
            return None;
        }
        let started = filetime_to_unix_ms(creation.dwLowDateTime, creation.dwHighDateTime);
        (started > 0).then_some(started)
    }

    fn current_user_sid() -> Option<Vec<u64>> {
        let mut raw_token: HANDLE = std::ptr::null_mut();
        let opened = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw_token) != 0 };
        if !opened {
            return None;
        }
        let token = OwnedHandle::new(raw_token)?;
        token_user_buffer(token.as_raw())
    }

    fn token_user_buffer(token: HANDLE) -> Option<Vec<u64>> {
        let mut needed: u32 = 0;
        unsafe {
            GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed);
        }
        if needed < std::mem::size_of::<TOKEN_USER>() as u32 {
            return None;
        }
        let mut buffer = vec![0u64; (needed as usize).div_ceil(8)];
        let ok = unsafe {
            GetTokenInformation(
                token,
                TokenUser,
                buffer.as_mut_ptr().cast(),
                (buffer.len() * 8) as u32,
                &mut needed,
            ) != 0
        };
        ok.then_some(buffer)
    }

    fn same_user(process: HANDLE, my_sid: *mut c_void) -> bool {
        let mut raw_token: HANDLE = std::ptr::null_mut();
        if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut raw_token) == 0 } {
            return false;
        }
        let Some(token) = OwnedHandle::new(raw_token) else {
            return false;
        };
        let Some(buffer) = token_user_buffer(token.as_raw()) else {
            return false;
        };
        let user = unsafe { &*(buffer.as_ptr().cast::<TOKEN_USER>()) };
        unsafe { EqualSid(user.User.Sid, my_sid) != 0 }
    }

    pub fn process_table() -> Option<(HashMap<u32, Process>, HashSet<u32>)> {
        let my_sid_buf = current_user_sid()?;
        let my_sid = unsafe { (*(my_sid_buf.as_ptr().cast::<TOKEN_USER>())).User.Sid };
        let snapshot = OwnedHandle::new(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) })?;
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut table = HashMap::new();
        let mut mine = HashSet::new();
        let mut has_entry = unsafe { Process32FirstW(snapshot.as_raw(), &mut entry) != 0 };
        while has_entry {
            let pid = entry.th32ProcessID;
            if pid > 0 {
                let mut started_at = 0;
                if let Some(handle) = OwnedHandle::new(unsafe {
                    OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid)
                }) {
                    started_at = process_started_at(handle.as_raw()).unwrap_or(0);
                    if same_user(handle.as_raw(), my_sid) {
                        mine.insert(pid);
                    }
                }
                table.insert(
                    pid,
                    Process {
                        parent: entry.th32ParentProcessID,
                        started_at,
                    },
                );
            }
            entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            has_entry = unsafe { Process32NextW(snapshot.as_raw(), &mut entry) != 0 };
        }
        // Guard against recycled parent PIDs creating false ancestor links.
        let snapshot_rows: Vec<(u32, u32, u64)> = table
            .iter()
            .map(|(&pid, p)| (pid, p.parent, p.started_at))
            .collect();
        for (pid, parent, child_started) in snapshot_rows {
            if parent > 0 && child_started > 0 {
                if let Some(parent_proc) = table.get(&parent) {
                    if parent_proc.started_at > child_started.saturating_add(100) {
                        if let Some(child) = table.get_mut(&pid) {
                            child.parent = 0;
                        }
                    }
                }
            }
        }
        Some((table, mine))
    }

    fn fetch_tcp_table(family: u32) -> Option<Vec<u64>> {
        let mut size: u32 = 16 * 1024;
        for _ in 0..8 {
            let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
            let mut byte_len = (buffer.len() * 8) as u32;
            let status = unsafe {
                GetExtendedTcpTable(
                    buffer.as_mut_ptr().cast(),
                    &mut byte_len,
                    0,
                    family,
                    TCP_TABLE_OWNER_PID_LISTENER,
                    0,
                )
            };
            if status == 0 {
                return Some(buffer);
            }
            if status == ERROR_INSUFFICIENT_BUFFER {
                size = byte_len.saturating_add(4096);
                continue;
            }
            return None;
        }
        None
    }

    fn listening_sockets(only: Option<&HashSet<u32>>) -> Option<Vec<(u32, SocketAddr)>> {
        let mut result = Vec::new();
        let mut v4_pid_ports = HashSet::new();
        let mut tables = 0;

        if let Some(buffer) = fetch_tcp_table(AF_INET as u32) {
            tables += 1;
            let byte_len = buffer.len() * 8;
            if byte_len >= std::mem::size_of::<u32>() {
                let table = buffer.as_ptr().cast::<MIB_TCPTABLE_OWNER_PID>();
                let count = unsafe { (*table).dwNumEntries as usize };
                let row_offset = std::mem::offset_of!(MIB_TCPTABLE_OWNER_PID, table);
                if row_offset
                    .checked_add(count.checked_mul(std::mem::size_of::<MIB_TCPROW_OWNER_PID>())?)
                    .is_some_and(|end| end <= byte_len)
                {
                    let rows = unsafe {
                        std::slice::from_raw_parts(std::ptr::addr_of!((*table).table).cast::<MIB_TCPROW_OWNER_PID>(), count)
                    };
                    for row in rows {
                        if row.dwState != MIB_TCP_STATE_LISTEN as u32 {
                            continue;
                        }
                        let pid = row.dwOwningPid;
                        if only.is_some_and(|set| !set.contains(&pid)) {
                            continue;
                        }
                        let port = u16::from_be(row.dwLocalPort as u16);
                        let ip = Ipv4Addr::from(row.dwLocalAddr.to_ne_bytes());
                        let mapped = if ip.is_unspecified() {
                            Ipv4Addr::LOCALHOST
                        } else if ip.is_loopback() {
                            ip
                        } else {
                            continue;
                        };
                        v4_pid_ports.insert((pid, port));
                        result.push((pid, SocketAddr::new(mapped.into(), port)));
                    }
                }
            }
        }

        if let Some(buffer) = fetch_tcp_table(AF_INET6 as u32) {
            tables += 1;
            let byte_len = buffer.len() * 8;
            if byte_len >= std::mem::size_of::<u32>() {
                let table = buffer.as_ptr().cast::<MIB_TCP6TABLE_OWNER_PID>();
                let count = unsafe { (*table).dwNumEntries as usize };
                let row_offset = std::mem::offset_of!(MIB_TCP6TABLE_OWNER_PID, table);
                if row_offset
                    .checked_add(count.checked_mul(std::mem::size_of::<MIB_TCP6ROW_OWNER_PID>())?)
                    .is_some_and(|end| end <= byte_len)
                {
                    let rows = unsafe {
                        std::slice::from_raw_parts(std::ptr::addr_of!((*table).table).cast::<MIB_TCP6ROW_OWNER_PID>(), count)
                    };
                    for row in rows {
                        if row.dwState != MIB_TCP_STATE_LISTEN as u32 {
                            continue;
                        }
                        let pid = row.dwOwningPid;
                        if only.is_some_and(|set| !set.contains(&pid)) {
                            continue;
                        }
                        let port = u16::from_be(row.dwLocalPort as u16);
                        let ip = Ipv6Addr::from(row.ucLocalAddr);
                        if ip.is_unspecified() {
                            result.push((pid, SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), port)));
                            // Dual-stack sockets on Windows often appear only under AF_INET6 ::.
                            if !v4_pid_ports.contains(&(pid, port)) {
                                result.push((pid, SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)));
                            }
                        } else if ip.is_loopback() {
                            result.push((pid, SocketAddr::new(IpAddr::V6(ip), port)));
                        } else if let Some(v4) = ip.to_ipv4_mapped() {
                            if v4.is_unspecified() {
                                result.push((pid, SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)));
                            } else if v4.is_loopback() {
                                result.push((pid, SocketAddr::new(IpAddr::V4(v4), port)));
                            }
                        }
                    }
                }
            }
        }

        if tables == 0 {
            return None;
        }
        Some(result)
    }

    fn read_memory(handle: HANDLE, address: usize, out: &mut [u8]) -> Option<usize> {
        if address == 0 || out.is_empty() {
            return None;
        }
        let mut bytes_read: usize = 0;
        let ok = unsafe {
            ReadProcessMemory(
                handle,
                address as *const c_void,
                out.as_mut_ptr().cast(),
                out.len(),
                &mut bytes_read,
            ) != 0
        };
        ok.then_some(bytes_read)
    }

    fn read_usize(handle: HANDLE, address: usize) -> Option<usize> {
        let mut bytes = [0u8; std::mem::size_of::<usize>()];
        let read = read_memory(handle, address, &mut bytes)?;
        (read == bytes.len()).then(|| usize::from_ne_bytes(bytes))
    }

    fn read_unicode_string(handle: HANDLE, us: UnicodeString) -> Option<String> {
        let byte_len = (us.length as usize).min(MAX_UNICODE_STRING_BYTES) & !1;
        if us.buffer == 0 || byte_len == 0 {
            return None;
        }
        let mut bytes = vec![0u8; byte_len];
        let read = read_memory(handle, us.buffer, &mut bytes)?;
        let even = read & !1;
        if even == 0 {
            return None;
        }
        let units: Vec<u16> = bytes[..even]
            .chunks_exact(2)
            .map(|chunk| u16::from_ne_bytes([chunk[0], chunk[1]]))
            .collect();
        Some(String::from_utf16_lossy(&units))
    }

    fn read_environment_at(handle: HANDLE, env_ptr: usize, env_size_hint: usize) -> Option<Vec<u8>> {
        if env_ptr == 0 {
            return None;
        }
        let mut mbi = MEMORY_BASIC_INFORMATION::default();
        let queried = unsafe {
            VirtualQueryEx(
                handle,
                env_ptr as *const c_void,
                &mut mbi,
                std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        if queried == 0 {
            return None;
        }
        if mbi.State != MEM_COMMIT || (mbi.Protect & (PAGE_NOACCESS | PAGE_GUARD)) != 0 {
            return None;
        }
        let region_end = (mbi.BaseAddress as usize).checked_add(mbi.RegionSize)?;
        let region_remaining = region_end.checked_sub(env_ptr)?;
        let mut to_read = region_remaining.min(MAX_ENV_BYTES);
        if env_size_hint > 0 {
            to_read = to_read.min(env_size_hint);
        }
        to_read &= !1;
        if to_read < 2 {
            return None;
        }
        let mut bytes = vec![0u8; to_read];
        let read = read_memory(handle, env_ptr, &mut bytes)?;
        let even = read & !1;
        if even < 2 {
            return None;
        }
        let units: Vec<u16> = bytes[..even]
            .chunks_exact(2)
            .map(|chunk| u16::from_ne_bytes([chunk[0], chunk[1]]))
            .collect();
        let decoded = decode_windows_env_block(&units);
        (!decoded.is_empty()).then_some(decoded)
    }

    #[derive(Default)]
    pub struct PebInfo {
        pub cwd: Option<PathBuf>,
        pub args: Option<Vec<String>>,
        pub env: Option<Vec<u8>>,
    }

    fn read_peb_checked(
        pid: u32,
        expected_started_at: Option<u64>,
        my_sid: Option<*mut c_void>,
        need_cwd: bool,
        need_args: bool,
        need_env: bool,
    ) -> Option<PebInfo> {
        let handle = OwnedHandle::new(unsafe {
            OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, 0, pid)
        })?;
        if let Some(sid) = my_sid
            && !same_user(handle.as_raw(), sid)
        {
            return None;
        }
        let started_before = process_started_at(handle.as_raw());
        if let Some(expected) = expected_started_at
            && expected > 0
            && started_before != Some(expected)
        {
            return None;
        }
        let mut pbi = ProcessBasicInformation::default();
        let mut ret_len: u32 = 0;
        let status = unsafe {
            NtQueryInformationProcess(
                handle.as_raw(),
                PROCESS_BASIC_INFORMATION_CLASS,
                (&mut pbi as *mut ProcessBasicInformation).cast(),
                std::mem::size_of::<ProcessBasicInformation>() as u32,
                &mut ret_len,
            )
        };
        if status < 0 || pbi.peb_base_address == 0 {
            return None;
        }
        let params_ptr = read_usize(handle.as_raw(), pbi.peb_base_address + PEB_PROCESS_PARAMETERS_OFFSET)?;
        if params_ptr == 0 {
            return None;
        }
        let header_len = PARAMS_ENV_PTR_OFFSET + std::mem::size_of::<usize>();
        let mut header = vec![0u8; header_len];
        let read = read_memory(handle.as_raw(), params_ptr, &mut header)?;
        if read < header_len {
            return None;
        }
        let flags = u32::from_ne_bytes(header[PARAMS_FLAGS_OFFSET..PARAMS_FLAGS_OFFSET + 4].try_into().ok()?);
        if (flags & RTL_USER_PROC_PARAMS_NORMALIZED) == 0 {
            return None;
        }
        let unicode_at = |offset: usize| -> UnicodeString {
            unsafe { std::ptr::read_unaligned(header.as_ptr().add(offset).cast::<UnicodeString>()) }
        };
        let mut info = PebInfo::default();
        if need_cwd {
            let cwd_us = unicode_at(PARAMS_CURRENT_DIR_DOS_PATH_OFFSET);
            info.cwd = read_unicode_string(handle.as_raw(), cwd_us).map(PathBuf::from);
        }
        if need_args {
            let cmd_us = unicode_at(PARAMS_COMMAND_LINE_OFFSET);
            info.args = read_unicode_string(handle.as_raw(), cmd_us)
                .map(|cmd| split_windows_command_line(&cmd));
        }
        if need_env {
            let env_ptr = usize::from_ne_bytes(
                header[PARAMS_ENV_PTR_OFFSET..PARAMS_ENV_PTR_OFFSET + std::mem::size_of::<usize>()]
                    .try_into()
                    .ok()?,
            );
            let env_size_hint = read_usize(handle.as_raw(), params_ptr + PARAMS_ENV_SIZE_OFFSET)
                .unwrap_or(0);
            info.env = read_environment_at(handle.as_raw(), env_ptr, env_size_hint);
        }
        // Re-verify creation time after PEB reads so recycled PIDs cannot be misattributed.
        let started_after = process_started_at(handle.as_raw());
        if let Some(expected) = expected_started_at
            && expected > 0
            && started_after != Some(expected)
        {
            return None;
        }
        if started_before.is_some() && started_after != started_before {
            return None;
        }
        Some(info)
    }

    #[cfg(test)]
    pub fn read_peb(pid: u32, need_cwd: bool, need_args: bool, need_env: bool) -> Option<PebInfo> {
        read_peb_checked(pid, None, None, need_cwd, need_args, need_env)
    }

    #[cfg(test)]
    pub fn read_peb_for(
        pid: u32,
        expected_started_at: u64,
        need_cwd: bool,
        need_args: bool,
        need_env: bool,
    ) -> Option<PebInfo> {
        read_peb_checked(
            pid,
            Some(expected_started_at),
            None,
            need_cwd,
            need_args,
            need_env,
        )
    }

    #[cfg(test)]
    pub fn environment(pid: u32) -> Option<Vec<u8>> {
        read_peb(pid, false, false, true)?.env
    }

    pub fn same_process(pid: u32, started_at: u64) -> bool {
        if pid == 0 || started_at == 0 {
            return false;
        }
        let Some(handle) = OwnedHandle::new(unsafe {
            OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid)
        }) else {
            return false;
        };
        let mut exit_code: u32 = 0;
        if unsafe { GetExitCodeProcess(handle.as_raw(), &mut exit_code) == 0 } {
            return false;
        }
        if exit_code != STILL_ACTIVE as u32 {
            return false;
        }
        process_started_at(handle.as_raw()) == Some(started_at)
    }

    #[cfg(test)]
    pub fn current_process_started_at() -> u64 {
        process_started_at(unsafe { GetCurrentProcess() }).unwrap_or(0)
    }

    pub fn owned(origins: &mut Origins, accept: &dyn Fn(&str) -> bool) -> Option<Owned> {
        let my_sid_buf = current_user_sid()?;
        let my_sid = unsafe { (*(my_sid_buf.as_ptr().cast::<TOKEN_USER>())).User.Sid };
        let (processes, mine) = process_table()?;
        let started: HashMap<u32, u64> = processes
            .iter()
            .map(|(&pid, proc_info)| (pid, proc_info.started_at))
            .collect();
        Some(origins.owned(processes, &mine, accept, |pid| {
            read_peb_checked(
                pid,
                started.get(&pid).copied(),
                Some(my_sid),
                false,
                false,
                true,
            )?
            .env
        }))
    }

    pub fn owned_listeners(origins: &mut Origins, owned: &Owned) -> Option<Vec<Listener>> {
        if owned.is_empty() {
            return Some(Vec::new());
        }
        let my_sid_buf = current_user_sid()?;
        let my_sid = unsafe { (*(my_sid_buf.as_ptr().cast::<TOKEN_USER>())).User.Sid };
        let sockets = listening_sockets(Some(&owned.pids))?;
        Some(collect_listeners(
            origins,
            sockets,
            &owned.processes,
            Some(my_sid),
        ))
    }

    pub fn listeners(origins: &mut Origins) -> Option<Vec<Listener>> {
        let sockets = listening_sockets(None)?;
        if sockets.is_empty() {
            return Some(Vec::new());
        }
        let my_sid_buf = current_user_sid()?;
        let my_sid = unsafe { (*(my_sid_buf.as_ptr().cast::<TOKEN_USER>())).User.Sid };
        let (processes, mine) = process_table()?;
        let sockets: Vec<(u32, SocketAddr)> = sockets
            .into_iter()
            .filter(|(pid, _)| mine.contains(pid))
            .collect();
        if sockets.is_empty() {
            return Some(Vec::new());
        }
        Some(collect_listeners(origins, sockets, &processes, Some(my_sid)))
    }

    fn collect_listeners(
        origins: &mut Origins,
        sockets: Vec<(u32, SocketAddr)>,
        processes: &HashMap<u32, Process>,
        my_sid: Option<*mut c_void>,
    ) -> Vec<Listener> {
        let mut by_pid: HashMap<u32, Vec<SocketAddr>> = HashMap::new();
        for (pid, address) in sockets {
            by_pid.entry(pid).or_default().push(address);
        }
        let mut result = Vec::new();
        let mut cached_envs: HashMap<u32, Option<Vec<u8>>> = HashMap::new();
        let mut cached_args: HashMap<u32, Option<Vec<String>>> = HashMap::new();
        for (pid, addresses) in by_pid {
            let Some(process) = processes.get(&pid) else {
                continue;
            };
            let Some(info) =
                read_peb_checked(pid, Some(process.started_at), my_sid, true, true, true)
            else {
                continue;
            };
            let Some(cwd) = info.cwd.and_then(|cwd| std::fs::canonicalize(cwd).ok()) else {
                continue;
            };
            let Some(args) = info.args else {
                continue;
            };
            cached_args.insert(pid, Some(args.clone()));
            cached_envs.insert(pid, info.env);
            for address in addresses {
                result.push(Listener {
                    pid,
                    parent: process.parent,
                    cwd: cwd.clone(),
                    args: args.clone(),
                    started_at: process.started_at,
                    address,
                    zeron_owned: false,
                    origin: None,
                    chat_id: None,
                    signing_in: false,
                    test_run: false,
                });
            }
        }
        origins.attribute(
            &mut result,
            processes,
            |pid| match cached_envs.get(&pid) {
                Some(env) => env.clone(),
                None => read_peb_checked(
                    pid,
                    processes.get(&pid).map(|p| p.started_at),
                    my_sid,
                    false,
                    false,
                    true,
                )
                .and_then(|info| info.env),
            },
            |pid| match cached_args.get(&pid) {
                Some(args) => args.clone(),
                None => read_peb_checked(
                    pid,
                    processes.get(&pid).map(|p| p.started_at),
                    my_sid,
                    false,
                    true,
                    false,
                )
                .and_then(|info| info.args),
            },
        );
        result.sort_by_key(|l| (l.address, l.pid));
        result.dedup_by_key(|l| (l.address, l.pid));
        result
    }
}

#[cfg(windows)]
pub use windows::{listeners, owned, owned_listeners, same_process};
#[cfg(all(test, windows))]
pub(crate) use windows::current_process_started_at;

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
pub fn listeners(_origins: &mut Origins) -> Option<Vec<Listener>> {
    Some(Vec::new())
}
#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
pub fn owned(_origins: &mut Origins, _accept: &dyn Fn(&str) -> bool) -> Option<Owned> {
    Some(Owned::default())
}
#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
pub fn owned_listeners(_origins: &mut Origins, _owned: &Owned) -> Option<Vec<Listener>> {
    Some(Vec::new())
}
#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
pub fn same_process(_pid: u32, _started_at: u64) -> bool {
    false
}
#[cfg(all(test, not(any(target_os = "macos", target_os = "linux", windows))))]
pub(crate) fn current_process_started_at() -> u64 {
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn authentication_commands_are_not_preview_candidates() {
        let listener = |args: &[&str]| Listener {
            pid: 1,
            parent: 0,
            cwd: "/project".into(),
            args: args.iter().map(|arg| (*arg).into()).collect(),
            started_at: 1,
            address: "127.0.0.1:3000".parse().unwrap(),
            zeron_owned: true,
            origin: Some("chat:chat".into()),
            chat_id: Some("chat".into()),
            signing_in: false,
            test_run: false,
        };
        for args in [
            vec!["/usr/bin/infisical", "login"],
            vec![
                "infisical",
                "--silent",
                "login",
                "--domain",
                "https://app.infisical.com",
            ],
            vec!["gh", "auth", "login"],
            vec!["aws", "sso", "login"],
            vec!["gcloud", "auth", "application-default", "login"],
            vec!["codex", "login"],
            vec!["node", "/tools/firebase.js", "login"],
            vec!["cli", "authenticate"],
            vec!["cli", "signin"],
            vec!["cli", "sign-in"],
            vec!["cli", "oauth"],
            vec!["cli", "oauth2"],
        ] {
            assert!(listener(&args).is_authentication_command(), "{args:?}");
        }
        for args in [
            vec![],
            vec!["node", "/project/auth/server.js"],
            vec!["node", "/project/login.js"],
            vec!["node", "/project/node_modules/vite/bin/vite.js"],
            vec!["next", "dev"],
            vec!["python3", "-m", "http.server", "3000"],
            vec!["python3", "-c", "import auth; auth.serve()"],
            vec!["server", "--auth", "--login-url=https://example.com/login"],
            vec!["infisical", "run", "--", "node", "server.js", "login"],
        ] {
            assert!(!listener(&args).is_authentication_command(), "{args:?}");
        }
    }
    #[test]
    fn test_runs_are_not_preview_candidates() {
        let listener = |args: &[&str]| Listener {
            args: args.iter().map(|arg| (*arg).into()).collect(),
            ..listener_of(1)
        };
        for args in [
            vec!["/work/app/target/debug/deps/app-0123456789abcdef"],
            vec!["/work/app/target/debug/deps/api_tests-89ab01cd23ef4567", "--nocapture"],
            vec!["/tmp/cargo-target/aarch64-apple-darwin/release/deps/app-0123456789abcdef"],
            vec!["/work/app/target/debug/deps/fixtures"],
            vec!["/work/app/target/debug/app", "--test-threads=1"],
            vec!["./runner", "--test-threads", "4"],
            vec!["cargo", "test"],
            vec!["/Users/me/.cargo/bin/cargo", "+nightly", "test", "-p", "api"],
            vec!["cargo", "t"],
            vec!["cargo", "nextest", "run"],
            vec!["/Users/me/.cargo/bin/cargo-nextest", "nextest", "run"],
            vec!["bun", "test"],
            vec!["/Users/me/.bun/bin/bun", "test", "--watch"],
            vec!["bun", "run", "test"],
            vec!["npm", "test"],
            vec!["npm", "t"],
            vec!["node", "/usr/local/bin/npm", "run", "test:unit"],
            vec!["node", "/usr/local/lib/node_modules/npm/bin/npm-cli.js", "test"],
            vec!["pnpm", "test"],
            vec!["pnpm", "run", "test"],
            vec!["yarn", "test"],
            vec!["yarn", "run", "test:e2e"],
            vec!["vitest"],
            vec!["vitest", "run"],
            vec!["node", "/work/app/node_modules/.bin/vitest", "run"],
            vec!["node", "/work/app/node_modules/vitest/vitest.mjs", "run"],
            vec!["node", "/work/app/node_modules/vitest/dist/workers/forks.js"],
            vec!["npx", "vitest"],
            vec!["bunx", "jest"],
            vec!["jest", "--runInBand"],
            vec!["node", "--expose-gc", "/work/app/node_modules/jest/bin/jest.js"],
            vec!["/usr/local/bin/node", "/work/app/node_modules/jest-worker/build/workers/processChild.js"],
            vec!["mocha", "test/**/*.spec.js"],
            vec!["node", "/work/app/node_modules/mocha/bin/_mocha"],
            vec!["deno", "test", "--allow-net"],
            vec!["pytest", "-x", "tests/"],
            vec!["/work/app/.venv/bin/pytest"],
            vec!["python3", "-m", "pytest", "-k", "fixture"],
            vec!["/usr/bin/python3.12", "-m", "pytest"],
            vec!["uv", "run", "pytest"],
            vec!["py.test"],
            vec!["go", "test", "./..."],
            vec!["/tmp/go-build2214/b001/server.test", "-test.v"],
        ] {
            assert!(listener(&args).is_test_run(), "{args:?}");
        }
        for args in [
            vec![],
            vec!["vite"],
            vec!["node", "/work/app/node_modules/vite/bin/vite.js", "--port", "5173"],
            vec!["node", "/work/app/node_modules/.bin/next", "dev"],
            vec!["next", "dev"],
            vec!["next-server"],
            vec!["bun", "run", "dev"],
            vec!["bun", "--hot", "server.ts"],
            vec!["npm", "run", "dev"],
            vec!["npm", "start"],
            vec!["pnpm", "dev"],
            vec!["yarn", "start"],
            vec!["python", "-m", "http.server", "8000"],
            vec!["python3", "manage.py", "runserver"],
            vec!["deno", "run", "-A", "main.ts"],
            vec!["go", "run", "./cmd/server"],
            vec!["/work/app/target/debug/server"],
            vec!["cargo", "run", "--bin", "server"],
            vec!["cargo", "watch", "-x", "run"],
            vec!["node", "-e", "require('vitest')"],
            vec!["node", "/work/tests/server.js"],
            vec!["node", "/work/app/test/fixtures/server.js"],
            vec!["node", "/work/vitest-demo/server.js"],
            vec!["node", "/work/jest/server.js"],
            vec!["python3", "/work/pytest_plugins/serve.py"],
            vec!["node", "server.js", "--", "--test-threads", "1"],
            vec!["./serve", "--mode", "test"],
            vec!["/work/app/target/debug/deps"],
            vec!["/work/app/deps/server"],
            vec!["/work/.test"],
        ] {
            assert!(!listener(&args).is_test_run(), "{args:?}");
        }
        let fixture = Listener { args: vec!["python3".into(), "fixture.py".into()], test_run: true, ..listener_of(1) };
        assert!(fixture.is_test_run());
    }
    #[test]
    fn a_listener_under_a_test_runner_is_a_test_run() {
        let engine = std::process::id();
        let p = |parent, started_at| Process { parent, started_at };
        let processes: HashMap<u32, Process> = [
            (100, p(engine, 1)),
            (101, p(100, 2)),
            (102, p(101, 3)),
            (103, p(102, 4)),
            (104, p(101, 5)),
            (105, p(engine, 1)),
            (106, p(1, 6)),
        ]
        .into();
        let words = |args: &[&str]| args.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>();
        let reads = std::cell::RefCell::new(Vec::new());
        let arguments = |pid: u32| {
            reads.borrow_mut().push(pid);
            Some(match pid {
                100 | 105 => words(&["gemini", "-p", "run", "npm", "test", "then", "npm", "run", "dev"]),
                101 => words(&["/bin/zsh", "-c", "npm test; npm run dev"]),
                102 => words(&["node", "/usr/local/bin/npm", "test"]),
                _ => words(&["node", "server.js"]),
            })
        };
        let marked = |_| Some(environment(&["ZERON_ORIGIN=chat:a"]));
        let mut origins = Origins::default();
        let mut listeners: Vec<Listener> =
            [103, 104, 105, 106].into_iter().map(listener_of).collect();
        origins.attribute(&mut listeners, &processes, marked, arguments);
        let verdicts: Vec<_> = listeners.iter().map(|l| (l.pid, l.test_run)).collect();
        assert_eq!(verdicts, [(103, true), (104, false), (105, false), (106, false)]);
        assert!(!reads.borrow().contains(&100), "the agent is never judged");
        reads.borrow_mut().clear();
        origins.attribute(&mut listeners, &processes, marked, arguments);
        assert!(reads.borrow().is_empty(), "{:?}", reads.borrow());
        assert!(listeners[0].test_run);
    }
    fn listener_of(pid: u32) -> Listener {
        Listener {
            pid,
            parent: 0,
            cwd: "/project".into(),
            args: Vec::new(),
            started_at: 0,
            address: "127.0.0.1:3000".parse().unwrap(),
            zeron_owned: false,
            origin: None,
            chat_id: None,
            signing_in: false,
            test_run: false,
        }
    }
    fn environment(entries: &[&str]) -> Vec<u8> {
        entries
            .iter()
            .flat_map(|e| [e.as_bytes(), b"\0"])
            .flatten()
            .copied()
            .collect()
    }
    #[test]
    fn origin_is_the_nearest_marked_process_and_never_the_engine() {
        let engine = std::process::id();
        let processes: HashMap<u32, Process> = [
            (
                100,
                Process {
                    parent: engine,
                    started_at: 1,
                },
            ),
            (
                101,
                Process {
                    parent: 100,
                    started_at: 2,
                },
            ),
            (
                102,
                Process {
                    parent: 101,
                    started_at: 3,
                },
            ),
            (
                200,
                Process {
                    parent: 1,
                    started_at: 4,
                },
            ),
            (
                300,
                Process {
                    parent: engine,
                    started_at: 5,
                },
            ),
        ]
        .into();
        let reads = std::cell::RefCell::new(Vec::new());
        let mut read = |pid: u32| {
            reads.borrow_mut().push(pid);
            Some(match pid {
                100 => environment(&["PATH=/bin", "ZERON_ORIGIN=chat:a"]),
                101 => environment(&["PATH=/bin", "ZERON_ORIGIN=terminal:b"]),
                _ => environment(&["PATH=/bin"]),
            })
        };
        let mut origins = Origins::default();
        let mut listeners = vec![listener_of(102), listener_of(200), listener_of(300)];
        origins.attribute(&mut listeners, &processes, &mut read, |_| None);
        assert!(listeners[0].zeron_owned);
        assert_eq!(listeners[0].origin.as_deref(), Some("terminal:b"));
        assert!(!listeners[1].zeron_owned);
        assert!(!listeners[2].zeron_owned);
        assert!(
            !reads.borrow().contains(&engine),
            "the engine's own environment is never consulted"
        );
        let first = reads.borrow().len();
        origins.attribute(&mut listeners, &processes, &mut read, |_| None);
        assert_eq!(reads.borrow().len(), first);
        assert_eq!(listeners[0].origin.as_deref(), Some("terminal:b"));
        let mut recycled = processes.clone();
        recycled.insert(
            102,
            Process {
                parent: 1,
                started_at: 9,
            },
        );
        let mut listeners = vec![listener_of(102)];
        origins.attribute(&mut listeners, &recycled, &mut read, |_| None);
        assert!(!listeners[0].zeron_owned);
    }
    #[test]
    fn an_agents_sign_in_is_never_probed() {
        let processes: HashMap<u32, Process> = [
            (100, Process { parent: 1, started_at: 1 }),
            (101, Process { parent: 100, started_at: 2 }),
            (102, Process { parent: 101, started_at: 3 }),
            (103, Process { parent: 100, started_at: 4 }),
        ]
        .into();
        let read = |pid: u32| {
            Some(match pid {
                100 => environment(&["ZERON_ORIGIN=chat:a"]),
                101 => environment(&["ZERON_LOGIN_URL_FILE=/tmp/x/browser-url"]),
                _ => environment(&["PATH=/bin"]),
            })
        };
        let mut origins = Origins::default();
        let mut listeners = vec![listener_of(102), listener_of(103)];
        origins.attribute(&mut listeners, &processes, read, |_| None);
        assert!(listeners[0].zeron_owned && listeners[0].signing_in, "the sign-in's callback");
        assert!(listeners[1].zeron_owned && !listeners[1].signing_in, "a dev server beside it");
        assert!(has_sign_in_variable(&environment(&["A=1", "CIELON_LOGIN_URL_FILE="])));
        assert!(has_sign_in_variable(&environment(&["A=1", "ZERON_LOGIN_URL_FILE="])));
        assert!(!has_sign_in_variable(&environment(&["XCIELON_LOGIN_URL_FILE=1"])));
        assert!(!has_sign_in_variable(&environment(&["XZERON_LOGIN_URL_FILE=1"])));
    }
    #[test]
    fn an_unreadable_environment_is_retried_not_remembered() {
        let processes: HashMap<u32, Process> = [(
            100,
            Process {
                parent: 1,
                started_at: 1,
            },
        )]
        .into();
        let mut origins = Origins::default();
        let mut listeners = vec![listener_of(100)];
        origins.attribute(&mut listeners, &processes, |_| None, |_| None);
        assert!(!listeners[0].zeron_owned);
        origins.attribute(
            &mut listeners,
            &processes,
            |_| Some(environment(&["ZERON_ORIGIN=chat:c"])),
            |_| None,
        );
        assert_eq!(listeners[0].origin.as_deref(), Some("chat:c"));
    }
    #[test]
    fn an_empty_environment_is_unknown_not_unmarked() {
        let p = |parent, started_at| Process { parent, started_at };
        let processes: HashMap<u32, Process> =
            [(100, p(1, 1)), (200, p(1, 2)), (300, p(100, 3))].into();
        let mine: HashSet<u32> = processes.keys().copied().collect();
        let accept = |origin: &str| origin == "chat:a";
        let scan = std::cell::Cell::new(0);
        let reads = std::cell::RefCell::new(Vec::new());
        let read = |pid: u32| {
            reads.borrow_mut().push(pid);
            Some(match (pid, scan.get()) {
                (200, 0) | (300, _) => Vec::new(),
                _ => environment(&["ZERON_ORIGIN=chat:a"]),
            })
        };
        let mut origins = Origins::default();
        let owned = origins.owned(processes.clone(), &mine, &accept, read);
        let mut pids: Vec<_> = owned.pids.iter().copied().collect();
        pids.sort();
        assert_eq!(pids, [100, 300], "the one read empty is not yet known");
        let mut listeners = vec![listener_of(200)];
        origins.attribute(&mut listeners, &processes, read, |_| None);
        assert!(!listeners[0].zeron_owned);
        scan.set(1);
        let owned = origins.owned(processes.clone(), &mine, &accept, read);
        let mut pids: Vec<_> = owned.pids.iter().copied().collect();
        pids.sort();
        assert_eq!(pids, [100, 200, 300], "found once its environment reads");
        origins.attribute(&mut listeners, &processes, read, |_| None);
        assert_eq!(listeners[0].origin.as_deref(), Some("chat:a"));
        for _ in 0..UNREADABLE_TRIES + 2 {
            origins.owned(processes.clone(), &mine, &accept, read);
        }
        let empty_reads = reads.borrow().iter().filter(|pid| **pid == 300).count();
        assert_eq!(empty_reads, UNREADABLE_TRIES as usize);
        let owned = origins.owned(processes.clone(), &mine, &accept, read);
        assert!(owned.pids.contains(&300), "still owned through its agent");
        assert_eq!(reads.borrow().iter().filter(|pid| **pid == 300).count(), empty_reads);
    }
    #[test]
    fn owned_processes_are_the_marked_trees_in_scope() {
        let engine = std::process::id();
        let p = |parent, started_at| Process { parent, started_at };
        let processes: HashMap<u32, Process> = [
            (100, p(engine, 1)),
            (101, p(100, 2)),
            (102, p(101, 3)),
            (110, p(1, 4)),
            (200, p(1, 5)),
            (201, p(200, 6)),
            (300, p(1, 7)),
            (400, p(engine, 8)),
            (500, p(1, 9)),
        ]
        .into();
        let mine: HashSet<u32> = processes.keys().copied().collect();
        let reads = std::cell::RefCell::new(Vec::new());
        let read = |pid: u32| {
            reads.borrow_mut().push(pid);
            match pid {
                100 | 110 => Some(environment(&["ZERON_ORIGIN=chat:a"])),
                200 => Some(environment(&["ZERON_ORIGIN=chat:z"])),
                500 => None,
                _ => Some(environment(&["PATH=/bin"])),
            }
        };
        let accept = |origin: &str| origin == "chat:a";
        let mut origins = Origins::default();
        let owned = origins.owned(processes.clone(), &mine, &accept, read);
        let mut pids: Vec<_> = owned.pids.iter().copied().collect();
        pids.sort();
        assert_eq!(pids, [100, 101, 102, 110]);
        assert!(!reads.borrow().contains(&engine));
        for _ in 0..UNREADABLE_TRIES + 2 {
            reads.borrow_mut().clear();
            let again = origins.owned(processes.clone(), &mine, &accept, read);
            assert_eq!(again.len(), 4);
            assert!(reads.borrow().iter().all(|pid| *pid == 500), "{:?}", reads.borrow());
        }
        reads.borrow_mut().clear();
        origins.owned(processes.clone(), &mine, &accept, read);
        assert!(reads.borrow().is_empty(), "gave up on the unreadable process");
        let rest: HashMap<u32, Process> = processes
            .into_iter()
            .filter(|(pid, _)| ![100, 101, 102, 110].contains(pid))
            .collect();
        assert!(origins.owned(rest, &mine, &accept, read).is_empty());
        reads.borrow_mut().clear();
        let theirs: HashMap<u32, Process> = [(700, p(1, 10))].into();
        assert!(origins.owned(theirs, &HashSet::new(), &accept, read).is_empty());
        assert!(reads.borrow().is_empty());
    }
    #[test]
    fn origin_marker_matches_the_whole_name() {
        assert_eq!(
            origin_marker(&environment(&["XZERON_ORIGIN=no", "ZERON_ORIGIN=yes"])),
            Some("yes".into())
        );
        assert_eq!(origin_marker(&environment(&["ZERON_ORIGIN_X=no"])), None);
        assert_eq!(
            origin_marker(&environment(&["ZERON_ORIGIN="])),
            Some(String::new())
        );
    }
    #[test]
    fn procargs_environment_skips_the_exec_path_and_arguments() {
        let mut buffer = 2i32.to_ne_bytes().to_vec();
        buffer.extend_from_slice(
            b"/usr/bin/node\0\0\0\0node\0ZERON_ORIGIN=argv\0A=1\0ZERON_ORIGIN=env\0\0junk",
        );
        let environment = procargs_environment(&buffer).unwrap();
        assert_eq!(origin_marker(&environment), Some("env".into()));
        assert!(procargs_environment(&[1, 0]).is_none());
    }
    #[test]
    fn service_identity_ignores_port_configuration() {
        let args = |port: &str| vec!["node".into(), "api.js".into(), "--port".into(), port.into()];
        assert_eq!(
            command_identity(&args("3000")),
            command_identity(&args("3001"))
        );
        assert_ne!(
            command_identity(&args("3000")),
            command_identity(&["node".into(), "docs.js".into()])
        );
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn accepts_only_loopback_reachable_listeners() {
        assert_eq!(
            proc_address("0100007F:1435", false).unwrap(),
            "127.0.0.1:5173".parse::<SocketAddr>().unwrap()
        );
        assert_eq!(
            proc_address("00000000000000000000000001000000:1435", true).unwrap(),
            "[::1]:5173".parse::<SocketAddr>().unwrap()
        );
        assert!(proc_address("0101A8C0:1435", false).is_none());
        assert!(proc_address("malformed:00", true).is_none());
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn same_process_matches_the_scanner_start_time() {
        let child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let pid = child.id();
        struct Kill(std::process::Child);
        impl Drop for Kill {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let _guard = Kill(child);
        #[cfg(target_os = "linux")]
        let started_at = {
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
            let (_, tail) = stat.rsplit_once(") ").unwrap();
            let fields: Vec<_> = tail.split_whitespace().collect();
            let (boot, ticks) = linux_clock();
            linux_started_at(&fields, boot, ticks)
        };
        #[cfg(target_os = "macos")]
        let started_at = {
            let output = std::process::Command::new("/bin/ps")
                .args(["-axo", "pid=,ppid=,lstart=,command="])
                .env("LC_ALL", "C")
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&output.stdout);
            text.lines()
                .map(|line| line.split_whitespace().collect::<Vec<_>>())
                .find(|parts| parts.first().and_then(|p| p.parse::<u32>().ok()) == Some(pid))
                .map(|parts| parse_lstart(&parts[2..7]))
                .unwrap()
        };
        assert!(started_at > 0);
        assert!(same_process(pid, started_at));
        assert!(!same_process(pid, started_at + 1000));
        assert!(!same_process(pid, 0));
        drop(_guard);
        assert!(
            !same_process(pid, started_at),
            "a reaped pid no longer matches"
        );
    }
    #[test]
    fn procargs_arguments_read_argv_as_ps_split_it() {
        let mut buffer = 3i32.to_ne_bytes().to_vec();
        buffer.extend_from_slice(b"/usr/bin/node\0\0\0node\0my server.js\0--port=3000\0A=1\0\0");
        assert_eq!(
            procargs_arguments(&buffer).unwrap(),
            ["node", "my", "server.js", "--port=3000"]
        );
        assert!(procargs_arguments(&[1, 0]).is_none());
    }
    #[cfg(target_os = "macos")]
    #[test]
    fn libproc_finds_the_listeners_lsof_finds() {
        let v4 = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let v6 = std::net::TcpListener::bind("[::1]:0").unwrap();
        let any = std::net::TcpListener::bind("0.0.0.0:0").unwrap();
        let pid = std::process::id();
        let mut ours: Vec<String> = libproc::listening_sockets(None)
            .expect("socket records readable")
            .into_iter()
            .filter(|(p, _, _)| *p == pid)
            .map(|(_, ip, port)| match ip {
                None => format!("*:{port}"),
                Some(IpAddr::V6(ip)) => format!("[{ip}]:{port}"),
                Some(ip) => format!("{ip}:{port}"),
            })
            .collect();
        ours.sort();
        let output = std::process::Command::new("/usr/sbin/lsof")
            .args(["-nP", "-a", "-p", &pid.to_string(), "-iTCP", "-sTCP:LISTEN", "-F0pn"])
            .output()
            .unwrap();
        let mut theirs: Vec<String> = output
            .stdout
            .split(|b| *b == 0)
            .filter_map(|field| {
                let field = String::from_utf8_lossy(field);
                field.trim_start_matches('\n').strip_prefix('n').map(str::to_owned)
            })
            .collect();
        theirs.sort();
        let ports: Vec<String> = [&v4, &v6, &any]
            .iter()
            .map(|l| format!(":{}", l.local_addr().unwrap().port()))
            .collect();
        let mine = |list: Vec<String>| -> Vec<String> {
            list.into_iter().filter(|a| ports.iter().any(|p| a.ends_with(p))).collect()
        };
        let (ours, theirs) = (mine(ours), mine(theirs));
        assert_eq!(ours.len(), 3, "{ours:?}");
        assert_eq!(ours, theirs);
        assert_eq!(libproc::cwd(pid), std::env::current_dir().ok());
        let args = libproc::arguments(pid).unwrap();
        assert_eq!(args.first().map(String::as_str), std::env::args().next().as_deref());
    }
    #[cfg(target_os = "macos")]
    #[test]
    fn the_process_table_agrees_with_ps_and_same_process() {
        let pid = std::process::id();
        let table = libproc::process_table().unwrap();
        let me = &table[&pid];
        assert_eq!(me.parent, std::os::unix::process::parent_id());
        assert!(me.started_at > 0);
        assert!(same_process(pid, me.started_at));
        let output = std::process::Command::new("/bin/ps")
            .args(["-o", "lstart=", "-p", &pid.to_string()])
            .env("LC_ALL", "C")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&output.stdout);
        let parts: Vec<_> = text.split_whitespace().collect();
        assert_eq!(parse_lstart(&parts[..5]), me.started_at);
        let before = libproc::process_table().unwrap();
        let ps = std::process::Command::new("/bin/ps")
            .args(["-axo", "pid="])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let ps_pid = ps.id();
        let ps = ps.wait_with_output().unwrap();
        let after = libproc::process_table().unwrap();
        let listed: Vec<u32> = String::from_utf8_lossy(&ps.stdout)
            .split_whitespace()
            .filter_map(|p| p.parse().ok())
            .collect();
        let missing = listed
            .iter()
            .filter(|p| **p != ps_pid && !before.contains_key(p) && !after.contains_key(p))
            .count();
        assert!(missing <= 2, "{missing} of {} missing", listed.len());
    }
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore]
    fn scan_cost() {
        let _listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let time = |f: &dyn Fn() -> usize| {
            let start = std::time::Instant::now();
            let mut found = 0;
            for _ in 0..10 {
                found = f();
            }
            (start.elapsed() / 10, found)
        };
        let (new, n) = time(&|| listeners(&mut Origins::default()).unwrap().len());
        let (old, m) = time(&|| lsof_listeners(&mut Origins::default()).unwrap().len());
        println!("listeners: libproc {new:?} ({n} found), lsof+ps {old:?} ({m} found)");
        let a: Vec<_> = listeners(&mut Origins::default()).unwrap().into_iter().map(|l| (l.address, l.pid, l.parent, l.cwd, l.args, l.started_at)).collect();
        let b: Vec<_> = lsof_listeners(&mut Origins::default()).unwrap().into_iter().map(|l| (l.address, l.pid, l.parent, l.cwd, l.args, l.started_at)).collect();
        assert_eq!(a, b);
    }
    #[cfg(windows)]
    #[test]
    fn windows_discovery_reads_self_and_tracks_child_listener() {
        use std::net::{IpAddr, Ipv4Addr};
        let pid = std::process::id();
        let (table, mine) = windows::process_table().expect("process table readable");
        assert!(mine.contains(&pid), "current process belongs to current user");
        let me = table[&pid];
        assert!(me.started_at > 0);
        assert!(same_process(pid, me.started_at));
        assert!(!same_process(pid, me.started_at + 1000));
        assert!(!same_process(pid, 0));

        let info = windows::read_peb(pid, true, true, true).expect("own PEB readable");
        assert!(
            windows::read_peb_for(pid, me.started_at, true, false, false).is_some(),
            "matching creation time passes PID-reuse guard"
        );
        assert!(
            windows::read_peb_for(pid, me.started_at + 1000, true, false, false).is_none(),
            "mismatched creation time rejects recycled PID"
        );
        let cwd = info.cwd.expect("own cwd").canonicalize().unwrap();
        assert_eq!(cwd, std::env::current_dir().unwrap().canonicalize().unwrap());
        assert!(!info.args.expect("own args").is_empty());
        let env = info.env.expect("own env");
        assert!(has_variable_in(&env, "PATH", true));

        let v4 = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let any = std::net::TcpListener::bind("0.0.0.0:0").unwrap();
        let v6 = std::net::TcpListener::bind("[::1]:0").unwrap();
        let expected_v4 = v4.local_addr().unwrap();
        let expected_any = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), any.local_addr().unwrap().port());
        let expected_v6 = v6.local_addr().unwrap();

        let mut origins = Origins::default();
        let found = listeners(&mut origins).expect("windows listeners readable");
        for expected in [expected_v4, expected_any, expected_v6] {
            assert!(
                found.iter().any(|l| l.pid == pid && l.address == expected),
                "expected {expected} for pid {pid}, got {:?}",
                found.iter().filter(|l| l.pid == pid).map(|l| l.address).collect::<Vec<_>>()
            );
        }

        let origin = format!("chat:win-peb-{}", std::process::id());
        let child = std::process::Command::new("cmd.exe")
            .args(["/D", "/C", "ping -n 30 127.0.0.1 >nul"])
            .env(ORIGIN_ENV, &origin)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let child_pid = child.id();
        struct Kill(std::process::Child);
        impl Drop for Kill {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let guard = Kill(child);
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        let child_env = loop {
            if let Some(env) = windows::environment(child_pid) {
                break env;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "child env readable within 2s"
            );
            std::thread::sleep(Duration::from_millis(50));
        };
        assert_eq!(origin_marker_in(&child_env, true).as_deref(), Some(origin.as_str()));
        let child_table = windows::process_table().unwrap().0;
        let child_started = child_table[&child_pid].started_at;
        assert!(same_process(child_pid, child_started));
        drop(guard);
        assert!(!same_process(child_pid, child_started));
    }

    #[test]
    fn split_windows_command_line_handles_crt_quoting() {
        assert_eq!(split_windows_command_line(""), Vec::<String>::new());
        assert_eq!(split_windows_command_line("   \t  "), Vec::<String>::new());
        assert_eq!(
            split_windows_command_line(r#""C:\Program Files\nodejs\node.exe" server.js --port 3000"#),
            vec![r"C:\Program Files\nodejs\node.exe", "server.js", "--port", "3000"]
        );
        assert_eq!(
            split_windows_command_line(r#"node "a b" "c\"d" "e\\" f\\g "h""i" """#),
            vec!["node", "a b", r#"c"d"#, r"e\", r"f\\g", r#"h"i"#, ""]
        );
        assert_eq!(
            split_windows_command_line(r#"app.exe a\\\b "a\\\"b" a\\\\"b c""#),
            vec!["app.exe", r"a\\\b", r#"a\"b"#, r"a\\b c"]
        );
    }

    #[test]
    fn decode_windows_env_block_handles_utf16_and_double_nul() {
        let mut units: Vec<u16> = "PATH=C:\\Windows\0zeron_origin=chat:win\0EMPTY=\0\0JUNK=1"
            .encode_utf16()
            .collect();
        let decoded = decode_windows_env_block(&units);
        assert_eq!(origin_marker_in(&decoded, true).as_deref(), Some("chat:win"));
        assert_eq!(origin_marker_in(&decoded, false), None);
        assert!(has_variable_in(&decoded, "EMPTY", true));
        assert!(!has_variable_in(&decoded, "JUNK", true));
        units.clear();
        assert!(decode_windows_env_block(&units).is_empty());
    }

    #[test]
    fn filetime_to_unix_ms_converts_epoch_and_guards_pre_epoch() {
        assert_eq!(filetime_to_unix_ms(0, 0), 0);
        // 1970-01-01T00:00:00Z in 100ns ticks since 1601-01-01.
        let epoch: u64 = 116_444_736_000_000_000;
        assert_eq!(filetime_to_unix_ms(epoch as u32, (epoch >> 32) as u32), 0);
        let later = epoch + 1_700_000_000_123 * 10_000;
        assert_eq!(
            filetime_to_unix_ms(later as u32, (later >> 32) as u32),
            1_700_000_000_123
        );
    }

    #[test]
    fn windows_framework_and_test_runner_rules() {
        let words = |args: &[&str]| args.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            framework(&words(&[r"C:\Program Files\nodejs\NODE.EXE", r"C:\app\node_modules\vite\bin\vite.js"])),
            ("Vite", 100)
        );
        assert_eq!(
            framework(&words(&[r"C:\Program Files\nodejs\NODE.EXE", r"C:\app\server.js"])),
            ("Node HTTP server", 50)
        );
        assert_eq!(
            framework(&words(&[r"C:\Users\me\.bun\bin\bun.exe", "server.ts"])),
            ("Node HTTP server", 50)
        );
        assert_eq!(
            framework(&words(&[r"C:\deno\deno.EXE", "serve.ts"])),
            ("Node HTTP server", 50)
        );
        assert!(is_test_command(&words(&["pwsh", "-c", "vitest", "run"])));
        assert!(is_test_command(&words(&["powershell", "-Command", "pytest"])));
        assert!(is_test_command(&words(&["cmd", "/c", "jest"])));
        assert!(is_test_command(&words(&["cmd", "/D", "/S", "/C", "vitest", "run"])));
        assert!(is_test_command(&words(&["cmd", "/c", "npm", "test"])));
        assert!(is_test_command(&words(&[
            r"C:\Users\me\AppData\Local\Temp\go-build2214\b001\server.test.exe",
            "-test.v",
        ])));
        assert!(is_test_command(&words(&[
            r"C:\Temp\api.test.EXE",
            "-test.run",
            "TestServer",
        ])));
        assert!(!is_test_command(&words(&[r"C:\work\.test.exe"])));
        assert_eq!(strip_exe_suffix("app-0123456789abcdef.EXE"), "app-0123456789abcdef");
        assert_eq!(strip_exe_suffix("app-0123456789abcdef.exe"), "app-0123456789abcdef");
        assert_eq!(strip_exe_suffix("app"), "app");
    }

    #[test]
    fn windows_paths_and_env_names_are_case_insensitive() {
        assert!(windows_path_starts_with(r"\\?\C:\Users\Me\App\sub", r"c:/users/me/app"));
        assert!(windows_path_starts_with(r"C:\Users\Me\App\", r"C:\Users\Me\App"));
        assert!(windows_path_starts_with(r"\\?\UNC\server\share\dir", r"\\SERVER\Share"));
        assert!(windows_path_starts_with(r"C:\foo", r"C:\"));
        assert!(!windows_path_starts_with(r"C:\Users\Me\App2", r"C:\Users\Me\App"));
        assert!(!windows_path_starts_with(r"C:\Users\Me\App", ""));
        let env = environment(&["Cielon_Origin=chat:mixed", "cielon_login_url_file=C:\\tmp\\u"]);
        assert_eq!(origin_marker_in(&env, true).as_deref(), Some("chat:mixed"));
        assert!(has_variable_in(&env, SIGN_IN_ENV, true));
        assert!(!has_variable_in(&env, SIGN_IN_ENV, false));
        let legacy_env = environment(&["Zeron_Origin=chat:legacy", "zeron_login_url_file=C:\\tmp\\u"]);
        assert_eq!(origin_marker_in(&legacy_env, true).as_deref(), Some("chat:legacy"));
        assert!(has_variable_in(&legacy_env, LEGACY_SIGN_IN_ENV, true));
        assert!(!has_variable_in(&legacy_env, LEGACY_SIGN_IN_ENV, false));
    }

    #[test]
    fn origins_has_pending_retries_clears_once_settled_or_readable() {
        let p = |parent, started_at| Process { parent, started_at };
        let processes: HashMap<u32, Process> = [(200, p(1, 2)), (300, p(1, 3))].into();
        let mine: HashSet<u32> = processes.keys().copied().collect();
        let accept = |origin: &str| origin == "chat:a";
        let readable = std::cell::Cell::new(false);
        let read = |pid: u32| match pid {
            200 if readable.get() => Some(environment(&["ZERON_ORIGIN=chat:a"])),
            200 => Some(Vec::new()),
            _ => None,
        };
        let mut origins = Origins::default();
        assert!(!origins.has_pending_retries());

        let owned = origins.owned(processes.clone(), &mine, &accept, read);
        assert!(owned.is_empty());
        assert!(origins.has_pending_retries(), "try 1 leaves pending retries");

        readable.set(true);
        let owned = origins.owned(processes.clone(), &mine, &accept, read);
        assert!(owned.pids.contains(&200));
        assert!(origins.has_pending_retries(), "pid 300 still on try 2 < UNREADABLE_TRIES");

        let _ = origins.owned(processes.clone(), &mine, &accept, read);
        assert!(
            !origins.has_pending_retries(),
            "pid 300 reached UNREADABLE_TRIES so scanner can settle"
        );
    }

    #[test]
    fn sip_stripped_engine_shell_attributes_scrubbed_descendants_without_catching_unrelated_shells()
    {
        let engine = std::process::id();
        let p = |parent, started_at| Process { parent, started_at };
        let processes: HashMap<u32, Process> = [
            // Direct engine child: SIP-stripped /bin/sh -> scrubbed server.
            (100, p(engine, 1)),
            (101, p(100, 2)),
            // Direct engine child: SIP-stripped /bin/sh -> child with explicit foreign marker.
            (110, p(engine, 3)),
            (111, p(110, 4)),
            // Unrelated user terminal shell (parent != engine) -> server.
            (200, p(1, 5)),
            (201, p(200, 6)),
            // Engine -> marked agent -> intermediate SIP shell -> scrubbed server.
            (300, p(engine, 7)),
            (301, p(300, 8)),
            (302, p(301, 9)),
            // Direct engine child: non-SIP unmarked process (e.g. user's python).
            (400, p(engine, 10)),
        ]
        .into();
        let mine: HashSet<u32> = processes.keys().copied().collect();
        let accept = |origin: &str| origin == "chat:a";
        let read = |pid: u32| match pid {
            100 | 110 | 200 | 301 => EnvRead::Empty { sip_shell: true },
            101 | 201 | 302 | 400 => EnvRead::Present(environment(&["__CF_USER=1"])),
            111 => EnvRead::Present(environment(&["ZERON_ORIGIN=chat:foreign"])),
            300 => EnvRead::Present(environment(&["ZERON_ORIGIN=chat:a"])),
            _ => EnvRead::Unreadable,
        };

        let mut origins = Origins::default();
        let owned = origins.owned_env(processes.clone(), &mine, &accept, read);
        assert!(owned.pids.contains(&101), "scrubbed child of engine SIP shell is owned");
        assert!(owned.pids.contains(&302), "scrubbed child under agent -> SIP shell is owned");
        assert!(!owned.pids.contains(&201), "unrelated user SIP shell is never owned");
        assert!(!owned.pids.contains(&400), "unmarked non-SIP engine child is never owned");

        let mut listeners: Vec<Listener> =
            [101, 111, 201, 302, 400].into_iter().map(listener_of).collect();
        origins.attribute_env(&mut listeners, &processes, read, |_| None);

        assert!(listeners[0].zeron_owned);
        assert_eq!(listeners[0].origin.as_deref(), Some(SIP_ENGINE_SHELL_ORIGIN));

        assert!(listeners[1].zeron_owned);
        assert_eq!(
            listeners[1].origin.as_deref(),
            Some("chat:foreign"),
            "explicit child marker overrides SIP shell fallback"
        );

        assert!(!listeners[2].zeron_owned, "unrelated SIP shell is not zeron_owned");
        assert!(listeners[3].zeron_owned);
        assert_eq!(
            listeners[3].origin.as_deref(),
            Some("chat:a"),
            "walks through intermediate SIP shell to marked agent"
        );
        assert!(!listeners[4].zeron_owned, "unmarked non-SIP engine child is not zeron_owned");
    }

    #[test]
    fn procargs_exec_path_and_sip_shell_detection() {
        let mut buffer = 2i32.to_ne_bytes().to_vec();
        buffer.extend_from_slice(b"/bin/bash\0\0\0sh\0-c\0");
        assert_eq!(procargs_exec_path(&buffer).as_deref(), Some("/bin/bash"));
        assert!(is_sip_shell_path("/bin/bash"));
        assert!(is_sip_shell_path("/bin/sh"));
        assert!(is_sip_shell_path("/bin/zsh"));
        assert!(!is_sip_shell_path("/usr/bin/python3"));
        assert!(!is_sip_shell_path("/opt/homebrew/bin/zsh"));
    }

    #[tokio::test]
    async fn requires_an_http_response() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            for response in [
                b"SSH-2.0-test\r\n".as_slice(),
                b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n",
            ] {
                let (mut client, _) = listener.accept().await.unwrap();
                let mut input = [0; 512];
                let _ = client.read(&mut input).await;
                client.write_all(response).await.unwrap();
            }
        });
        assert!(!is_http(address).await);
        assert!(is_http(address).await);
        task.await.unwrap();
    }
}
