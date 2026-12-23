use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64URL;
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde::{Deserialize, Serialize};

use crate::EngineError;
use crate::http_error::describe_http_error;

pub const SESSION_FILE: &str = "cloud-session.json";

const CLOUD_CLONE_DEPTH: &str = "50";
const REPO_MIRROR_ENV: &str = "ZERON_CLOUD_REPO_MIRROR_URL";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudSession {
    pub account: String,
    pub chat_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
}

impl CloudSession {
    fn from_vars(var: impl Fn(&str) -> Option<String>) -> Option<Self> {
        let get = |name: &str| {
            var(name)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        Some(Self {
            account: get("ZERON_CLOUD_ACCOUNT")?,
            chat_id: get("ZERON_CLOUD_CHAT")?,
            repo: get("ZERON_CLOUD_REPO"),
            path: get("ZERON_CLOUD_PATH"),
            branch: get("ZERON_CLOUD_BRANCH"),
        })
    }

    pub fn resolve(data_dir: &Path) -> Option<Self> {
        Self::resolve_with(data_dir, |name| std::env::var(name).ok())
    }

    pub fn resolve_with(data_dir: &Path, var: impl Fn(&str) -> Option<String>) -> Option<Self> {
        let file = data_dir.join(SESSION_FILE);
        if let Some(session) = Self::from_vars(var) {
            match serde_json::to_vec_pretty(&session) {
                Ok(bytes) => {
                    if let Err(err) = write_private_atomic(&file, &bytes) {
                        tracing::warn!(error = %err, "runner: could not persist the Cloud session");
                    }
                }
                Err(err) => {
                    tracing::warn!(error = %err, "runner: could not encode the Cloud session")
                }
            }
            return Some(session);
        }
        let raw = std::fs::read(&file).ok()?;
        serde_json::from_slice(&raw).ok()
    }

    fn short_chat_id(&self) -> String {
        self.chat_id
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .take(12)
            .collect()
    }

    pub fn session_branch(&self) -> String {
        format!("{}cloud-{}", crate::repos::BRANCH_PREFIX, self.short_chat_id())
    }

    fn legacy_session_branch(&self) -> String {
        format!(
            "{}cloud-{}",
            crate::repos::LEGACY_BRANCH_PREFIX,
            self.short_chat_id()
        )
    }

    pub fn github_repo(&self) -> Option<String> {
        github_full_name(self.repo.as_deref()?)
    }
}

pub fn github_full_name(url: &str) -> Option<String> {
    let url = url.trim();
    let rest = url
        .strip_prefix("https://github.com/")
        .or_else(|| url.strip_prefix("http://github.com/"))
        .or_else(|| url.strip_prefix("git@github.com:"))
        .or_else(|| url.strip_prefix("ssh://git@github.com/"))?;
    let rest = rest.trim_end_matches('/');
    let rest = rest.strip_suffix(".git").unwrap_or(rest);
    let (owner, name) = rest.split_once('/')?;
    let valid = |part: &str| {
        !part.is_empty()
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    (valid(owner) && valid(name)).then(|| format!("{owner}/{name}"))
}

static SESSION: std::sync::OnceLock<Option<CloudSession>> = std::sync::OnceLock::new();

pub fn session() -> Option<&'static CloudSession> {
    SESSION.get().and_then(Option::as_ref)
}

pub fn set_session(session: Option<CloudSession>) {
    let _ = SESSION.set(session);
}

pub async fn prepare_checkout(
    session: &CloudSession,
    credentials: Option<&crate::credentials::CredentialBroker>,
) -> Result<(), EngineError> {
    prepare_checkout_with(session, credentials, Duration::from_secs(2)).await
}

async fn prepare_checkout_with(
    session: &CloudSession,
    credentials: Option<&crate::credentials::CredentialBroker>,
    retry_base: Duration,
) -> Result<(), EngineError> {
    struct Finished;
    impl Drop for Finished {
        fn drop(&mut self) {
            finish_setup();
        }
    }
    let _finished = Finished;
    let (Some(repo), Some(path)) = (session.repo.as_deref(), session.path.as_deref()) else {
        return Ok(());
    };
    let path = Path::new(path);
    if path.join(".git").exists() {
        record_setup("wake", "Woke the machine".into());
        if let Some(version) = crate::wake_trace::updated_to() {
            record_setup("update", format!("Updated Cielon to {version}"));
        }
        return Ok(());
    }
    record_setup("start", "Started a machine".into());
    let full_name = github_full_name(repo).unwrap_or_else(|| repo.to_string());
    let clone_command = format!(
        "git clone --filter=blob:none --single-branch --depth {CLOUD_CLONE_DEPTH} --no-tags{} {repo} {}",
        session
            .branch
            .as_deref()
            .map(|b| format!(" --branch {b}"))
            .unwrap_or_default(),
        path.display()
    );
    let clone_step = begin_step("clone", format!("Cloning {full_name}"), Some(clone_command));
    let clone_started = std::time::Instant::now();
    let no_credentials = match credentials {
        Some(broker) => broker.ensure_git_credentials().await.err(),
        None => None,
    };
    if let Some(parent) = path.parent() {
        if let Err(err) = std::fs::create_dir_all(parent) {
            finish_step(
                clone_step,
                format!("Couldn't clone {full_name}"),
                Some(err.to_string()),
                false,
            );
            return Err(err.into());
        }
    }

    // Optional regional git bundle mirror fast path: seeds the checkout from a
    // regional GCS/R2 bundle at internal bandwidth and fetches only the delta.
    let seeded_from_mirror = try_clone_from_mirror(session, repo, path, &full_name, clone_step).await;

    let mut delay = retry_base;
    let mut last = String::new();
    if !seeded_from_mirror {
        for attempt in 1..=4 {
            let mut clone = tokio::process::Command::new("git");
            clone.args([
                "clone",
                "--filter=blob:none",
                "--single-branch",
                "--depth",
                CLOUD_CLONE_DEPTH,
                "--no-tags",
                "--progress",
            ]);
            if let Some(branch) = session.branch.as_deref() {
                clone.args(["--branch", branch]);
            }
            clone.arg("--").arg(repo).arg(path);
            clone.env("GIT_TERMINAL_PROMPT", "0").kill_on_drop(true);
            match run_clone(clone, clone_step, &full_name).await {
                Ok(()) => {
                    last.clear();
                    break;
                }
                Err(error) => last = error,
            }
            let _ = std::fs::remove_dir_all(path);
            tracing::warn!(attempt, error = %last, "runner: cloning the session's repository failed");
            if attempt < 4 {
                tokio::time::sleep(delay).await;
                delay *= 2;
            }
        }
    }
    if !last.is_empty() {
        let github = no_credentials
            .map(|reason| format!(" (no GitHub access: {reason})"))
            .unwrap_or_default();
        let message = format!("couldn't clone {repo}: {last}{github}");
        finish_step(
            clone_step,
            format!("Couldn't clone {full_name}"),
            Some(message.clone()),
            false,
        );
        return Err(EngineError::Other(message));
    }
    // Restore the standard multi-branch fetch refspec so later `git fetch`
    // commands by the agent see all remote branches normally.
    let _ = tokio::process::Command::new("git")
        .arg("-C")
        .arg(path)
        .args([
            "config",
            "remote.origin.fetch",
            "+refs/heads/*:refs/remotes/origin/*",
        ])
        .kill_on_drop(true)
        .output()
        .await;
    finish_step(
        clone_step,
        format!("Cloned {full_name}"),
        Some(format!(
            "in {}{}",
            format_wait(clone_started.elapsed()),
            if seeded_from_mirror { " (mirror)" } else { "" }
        )),
        true,
    );
    let mut branch = session.session_branch();
    let legacy = session.legacy_session_branch();
    let pushed = match find_pushed_session_branch(path, &branch, &legacy).await {
        Some((found_branch, remote_ref)) => {
            branch = found_branch;
            Some(remote_ref)
        }
        None => None,
    };
    let branch_step = begin_step(
        "branch",
        format!("Checking out {branch}"),
        Some(match &pushed {
            Some(pushed) => format!("git checkout -B {branch} {pushed}"),
            None => format!("git checkout -B {branch}"),
        }),
    );
    let checkout = tokio::process::Command::new("git")
        .arg("-C")
        .arg(path)
        .args(["checkout", "-B", &branch])
        .args(pushed.as_deref())
        .kill_on_drop(true)
        .output()
        .await;
    match checkout {
        Ok(out) if out.status.success() => {
            finish_step(branch_step, format!("Checked out {branch}"), None, true);
        }
        failed => {
            let error = match failed {
                Ok(out) => String::from_utf8_lossy(&out.stderr).trim().to_string(),
                Err(err) => err.to_string(),
            };
            tracing::warn!(branch, error = %error,
                "runner: couldn't create the session branch; staying on the default branch");
            finish_step(
                branch_step,
                format!("Couldn't check out {branch}"),
                Some(error),
                false,
            );
        }
    }
    tracing::info!(repo, path = %path.display(), branch, "runner: session checkout ready");
    Ok(())
}

async fn find_pushed_session_branch(
    path: &Path,
    branch: &str,
    legacy: &str,
) -> Option<(String, String)> {
    if let Some(remote) = pushed_session_branch(path, branch).await {
        return Some((branch.to_owned(), remote));
    }
    if let Some(remote) = pushed_session_branch(path, legacy).await {
        return Some((legacy.to_owned(), remote));
    }
    // Single-branch shallow clone skips other remote branches; check in one
    // lightweight `ls-remote` whether either pushed session branch exists on
    // origin (recovering unmerged work after `data_expired` replacement).
    let ls = tokio::process::Command::new("git")
        .arg("-C")
        .arg(path)
        .args([
            "ls-remote",
            "--heads",
            "origin",
            &format!("refs/heads/{branch}"),
            &format!("refs/heads/{legacy}"),
        ])
        .env("GIT_TERMINAL_PROMPT", "0")
        .kill_on_drop(true)
        .output()
        .await
        .ok()?;
    if !ls.status.success() || ls.stdout.is_empty() {
        return None;
    }
    let out = String::from_utf8_lossy(&ls.stdout);
    let picked = if out.lines().any(|line| line.ends_with(&format!("\trefs/heads/{branch}"))) {
        branch
    } else if out.lines().any(|line| line.ends_with(&format!("\trefs/heads/{legacy}"))) {
        legacy
    } else {
        return None;
    };
    let remote_ref = format!("origin/{picked}");
    let fetched = tokio::process::Command::new("git")
        .arg("-C")
        .arg(path)
        .args([
            "fetch",
            "--filter=blob:none",
            "--depth",
            CLOUD_CLONE_DEPTH,
            "--no-tags",
            "origin",
            &format!("refs/heads/{picked}:refs/remotes/{remote_ref}"),
        ])
        .env("GIT_TERMINAL_PROMPT", "0")
        .kill_on_drop(true)
        .output()
        .await
        .ok()?;
    fetched
        .status
        .success()
        .then(|| (picked.to_owned(), remote_ref))
}

fn resolve_mirror_url(raw: &str, full_name: &str) -> Option<String> {
    let template = raw.trim();
    if template.is_empty() {
        return None;
    }
    if template.contains("{repo}") || template.contains("{owner}") || template.contains("{name}") {
        let (owner, name) = full_name.split_once('/')?;
        return Some(
            template
                .replace("{repo}", full_name)
                .replace("{owner}", owner)
                .replace("{name}", name),
        );
    }
    Some(template.to_owned())
}

async fn try_clone_from_mirror(
    session: &CloudSession,
    repo: &str,
    path: &Path,
    full_name: &str,
    clone_step: usize,
) -> bool {
    let Ok(raw_mirror) = std::env::var(REPO_MIRROR_ENV) else {
        return false;
    };
    let Some(mirror) = resolve_mirror_url(&raw_mirror, full_name) else {
        return false;
    };
    try_clone_from_mirror_source(&mirror, session, repo, path, full_name, Some(clone_step)).await
}

async fn try_clone_from_mirror_source(
    mirror: &str,
    session: &CloudSession,
    repo: &str,
    path: &Path,
    full_name: &str,
    clone_step: Option<usize>,
) -> bool {
    if let Some(step) = clone_step {
        progress_step(step, format!("Cloning {full_name} — regional mirror"));
    }
    let mut temp_bundle: Option<PathBuf> = None;
    let bundle_path = if mirror.starts_with("https://") || mirror.starts_with("http://") {
        let tmp = path
            .parent()
            .unwrap_or_else(|| Path::new("/tmp"))
            .join(format!(".cielon-mirror-{}.bundle", crate::new_id()));
        let downloaded = async {
            let client = reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(5))
                .timeout(Duration::from_secs(60))
                .build()
                .ok()?;
            let res = client.get(mirror).send().await.ok()?;
            if !res.status().is_success() {
                return None;
            }
            let bytes = res.bytes().await.ok()?;
            tokio::fs::write(&tmp, &bytes).await.ok()?;
            Some(())
        }
        .await;
        if downloaded.is_none() {
            let _ = std::fs::remove_file(&tmp);
            tracing::debug!(%mirror, "runner: regional repo mirror unavailable; falling back to origin");
            return false;
        }
        temp_bundle = Some(tmp.clone());
        tmp
    } else {
        let local = PathBuf::from(mirror);
        if !local.is_file() {
            return false;
        }
        local
    };

    let ok = async {
        let mut clone = tokio::process::Command::new("git");
        clone.args(["clone", "--no-tags", "-q"]);
        if let Some(branch) = session.branch.as_deref() {
            clone.args(["--branch", branch]);
        }
        clone.arg(&bundle_path).arg(path);
        let status = clone
            .env("GIT_TERMINAL_PROMPT", "0")
            .kill_on_drop(true)
            .output()
            .await
            .ok()?;
        if !status.status.success() {
            return None;
        }
        let set_url = tokio::process::Command::new("git")
            .arg("-C")
            .arg(path)
            .args(["remote", "set-url", "origin", repo])
            .kill_on_drop(true)
            .output()
            .await
            .ok()?;
        if !set_url.status.success() {
            return None;
        }
        // Fetch only the incremental delta since the regional bundle was built.
        let mut fetch = tokio::process::Command::new("git");
        fetch
            .arg("-C")
            .arg(path)
            .args(["fetch", "--filter=blob:none", "--no-tags", "origin"]);
        if let Some(branch) = session.branch.as_deref() {
            fetch.arg(format!("refs/heads/{branch}:refs/remotes/origin/{branch}"));
        }
        let fetched = fetch
            .env("GIT_TERMINAL_PROMPT", "0")
            .kill_on_drop(true)
            .output()
            .await
            .ok()?;
        if !fetched.status.success() {
            return None;
        }
        if let Some(branch) = session.branch.as_deref() {
            let ff = tokio::process::Command::new("git")
                .arg("-C")
                .arg(path)
                .args(["checkout", "-B", branch, &format!("origin/{branch}")])
                .kill_on_drop(true)
                .output()
                .await
                .ok()?;
            if !ff.status.success() {
                return None;
            }
        }
        Some(())
    }
    .await
    .is_some();

    if let Some(tmp) = temp_bundle {
        let _ = std::fs::remove_file(tmp);
    }
    if !ok {
        let _ = std::fs::remove_dir_all(path);
        tracing::warn!(%mirror, "runner: regional repo mirror failed; falling back to direct clone");
    }
    ok
}

async fn pushed_session_branch(path: &Path, branch: &str) -> Option<String> {
    let remote = format!("origin/{branch}");
    let found = tokio::process::Command::new("git")
        .arg("-C")
        .arg(path)
        .args(["rev-parse", "--verify", "--quiet"])
        .arg(format!("refs/remotes/{remote}"))
        .kill_on_drop(true)
        .output()
        .await;
    found
        .is_ok_and(|out| out.status.success())
        .then_some(remote)
}

async fn run_clone(
    mut clone: tokio::process::Command,
    index: usize,
    full_name: &str,
) -> Result<(), String> {
    use tokio::io::AsyncReadExt;
    let mut child = clone
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|err| err.to_string())?;
    let mut stderr = child.stderr.take().ok_or("git's output is unreadable")?;
    let mut said = String::new();
    let mut line = Vec::new();
    let mut shown: Option<(String, std::time::Instant)> = None;
    let mut chunk = [0u8; 4096];
    loop {
        let n = stderr.read(&mut chunk).await.unwrap_or(0);
        if n == 0 {
            break;
        }
        for &byte in &chunk[..n] {
            if byte != b'\r' && byte != b'\n' {
                line.push(byte);
                continue;
            }
            let text = String::from_utf8_lossy(&line).trim().to_string();
            line.clear();
            match clone_progress(&text) {
                Some(progress) => {
                    let due = shown.as_ref().is_none_or(|(last, at)| {
                        *last != progress && at.elapsed() >= Duration::from_secs(1)
                    });
                    if due {
                        progress_step(index, format!("Cloning {full_name} — {progress}"));
                        shown = Some((progress, std::time::Instant::now()));
                    }
                }
                None if !text.is_empty() && !text.starts_with("remote:") => {
                    said.push_str(&text);
                    said.push('\n');
                }
                None => {}
            }
        }
    }
    said.push_str(String::from_utf8_lossy(&line).trim());
    match child.wait().await {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(match said.trim() {
            "" => format!("git exited with {status}"),
            said => said.to_string(),
        }),
        Err(err) => Err(err.to_string()),
    }
}

fn clone_progress(line: &str) -> Option<String> {
    let percent = |rest: &str| {
        rest.split_whitespace()
            .find(|word| word.ends_with('%'))
            .map(str::to_owned)
    };
    if let Some(rest) = line.strip_prefix("Receiving objects:") {
        let percent = percent(rest)?;
        let size = rest
            .split(", ")
            .nth(1)
            .and_then(|part| part.split(" | ").next())
            .map(str::trim)
            .filter(|size| size.ends_with("iB"));
        return Some(match size {
            Some(size) => format!("downloading, {percent} ({size})"),
            None => format!("downloading, {percent}"),
        });
    }
    if let Some(rest) = line.strip_prefix("Resolving deltas:") {
        return Some(format!("unpacking, {}", percent(rest)?));
    }
    if let Some(rest) = line.strip_prefix("Updating files:") {
        return Some(format!("writing files, {}", percent(rest)?));
    }
    None
}

fn progress_step(index: usize, name: String) {
    update_setup(|setup| {
        if let Some(step) = setup.steps.get_mut(index)
            && step.running
        {
            step.name = name;
        }
    });
}

struct SetupStep {
    step: &'static str,
    name: String,
    command: Option<String>,
    output: Option<String>,
    ok: bool,
    running: bool,
}

#[derive(Default)]
struct SetupState {
    active: bool,
    steps: Vec<SetupStep>,
    done: bool,
    shown: bool,
}

static SETUP: Mutex<SetupState> = Mutex::new(SetupState {
    active: false,
    steps: Vec::new(),
    done: false,
    shown: false,
});
static SETUP_CHANGED: std::sync::OnceLock<tokio::sync::watch::Sender<u64>> =
    std::sync::OnceLock::new();

fn setup_changed() -> &'static tokio::sync::watch::Sender<u64> {
    SETUP_CHANGED.get_or_init(|| tokio::sync::watch::channel(0).0)
}

fn update_setup<T>(change: impl FnOnce(&mut SetupState) -> T) -> T {
    let out = change(&mut SETUP.lock().unwrap_or_else(PoisonError::into_inner));
    setup_changed().send_modify(|n| *n = n.wrapping_add(1));
    out
}

pub fn begin_setup() {
    update_setup(|setup| {
        *setup = SetupState {
            active: true,
            ..SetupState::default()
        };
    });
}

fn begin_step(step: &'static str, name: String, command: Option<String>) -> usize {
    update_setup(|setup| {
        setup.steps.push(SetupStep {
            step,
            name,
            command,
            output: None,
            ok: true,
            running: true,
        });
        setup.steps.len() - 1
    })
}

fn finish_step(index: usize, name: String, output: Option<String>, ok: bool) {
    update_setup(|setup| {
        if let Some(step) = setup.steps.get_mut(index) {
            step.name = name;
            step.output = output;
            step.ok = ok;
            step.running = false;
        }
    });
}

fn record_setup(step: &'static str, name: String) {
    let index = begin_step(step, name.clone(), None);
    finish_step(index, name, None, true);
}

fn finish_setup() {
    update_setup(|setup| setup.done = true);
}

pub fn setup_pending() -> bool {
    let setup = SETUP.lock().unwrap_or_else(PoisonError::into_inner);
    setup.active && !setup.shown
}

pub fn watch_setup() -> tokio::sync::watch::Receiver<u64> {
    setup_changed().subscribe()
}

pub fn mark_setup_shown() {
    update_setup(|setup| setup.shown = true);
}

pub fn setup_snapshot(
    scope: &str,
    waited: Option<Duration>,
) -> (Vec<cielon_doc::MessagePart>, bool) {
    let setup = SETUP.lock().unwrap_or_else(PoisonError::into_inner);
    (setup_parts(scope, &setup.steps, waited), setup.done)
}

fn setup_parts(
    scope: &str,
    steps: &[SetupStep],
    waited: Option<Duration>,
) -> Vec<cielon_doc::MessagePart> {
    steps
        .iter()
        .map(|step| {
            let mut input = serde_json::json!({ cielon_proto::CLOUD_SETUP_KEY: step.step });
            if let Some(command) = &step.command {
                input["command"] = serde_json::Value::String(command.clone());
            }
            let output = match (step.step, waited) {
                ("start" | "wake", Some(waited)) => {
                    Some(format!("ready after {}", format_wait(waited)))
                }
                _ => step.output.clone(),
            };
            let slot = match step.step {
                "start" | "wake" => "machine",
                other => other,
            };
            cielon_doc::MessagePart::Tool {
                id: cielon_proto::cloud_setup_part_id(scope, slot),
                call: cielon_proto::ToolCall::Unknown {
                    name: step.name.clone(),
                    input: Some(input),
                },
                is_error: !step.ok,
                resolved: !step.running,
                output,
                diff: None,
                output_ref: None,
                output_bytes: None,
                diff_ref: None,
                diff_stats: None,
                subagent_ref: None,
                subagent_status: None,
                subagent_tail: None,
                preview_paths: Vec::new(),
                exit_code: None,
                output_truncated: false,
                output_lines: None,
                review: None,
                chats: Vec::new(),
                privacy_suppressed: false,
                execution_key: None,
            }
        })
        .collect()
}

fn format_wait(waited: Duration) -> String {
    let secs = waited.as_secs();
    if secs >= 60 {
        format!("{}m {}s", secs / 60, secs % 60)
    } else {
        format!("{:.1}s", waited.as_secs_f64())
    }
}

pub const RUNNER_FILE: &str = "runner.json";
pub const RUNNER_KEY_FILE: &str = "runner-key";
pub const ENROLL_ENV: &str = "ZERON_RUNNER_ENROLL";
pub const PLATFORM_ENV: &str = "ZERON_DEVICE_PLATFORM";
pub const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(60);
pub const CLOUD_BOOT_SETTLE: Duration = Duration::from_secs(120);
pub const HEARTBEAT_BUSY_INTERVAL: Duration = Duration::from_secs(15);
const HEARTBEAT_LOOK: Duration = Duration::from_secs(2);

const HTTP_TIMEOUT: Duration = Duration::from_secs(15);
const ENROLL_RETRY_BASE: Duration = Duration::from_secs(1);
const ENROLL_RETRY_CAP: Duration = Duration::from_secs(60);
const TOKEN_DOMAIN: &str = "zeron-runner-token";
const GRANT_DOMAIN: &str = "zeron-vault-grant";

pub fn device_platform() -> String {
    platform_from(std::env::var(PLATFORM_ENV).ok())
}

fn platform_from(value: Option<String>) -> String {
    value
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| std::env::consts::OS.to_string())
}

pub fn is_cloud_platform() -> bool {
    device_platform() == cielon_proto::CLOUD_PLATFORM
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunnerConfig {
    pub org_id: String,
    pub user_id: String,
    pub device_id: String,
    pub edge_url: String,
}

#[derive(Clone, PartialEq, Eq)]
pub struct EnrollCode {
    pub org_id: String,
    pub user_id: String,
    pub device_id: String,
    code: String,
}

impl std::fmt::Debug for EnrollCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EnrollCode")
            .field("org_id", &self.org_id)
            .field("user_id", &self.user_id)
            .field("device_id", &self.device_id)
            .field("code", &"<redacted>")
            .finish()
    }
}

impl EnrollCode {
    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        let mut parts = raw.trim().splitn(4, '.');
        let mut next = || parts.next().map(str::trim).filter(|s| !s.is_empty());
        match (next(), next(), next(), next()) {
            (Some(org_id), Some(user_id), Some(device_id), Some(code)) => Ok(Self {
                org_id: org_id.into(),
                user_id: user_id.into(),
                device_id: device_id.into(),
                code: code.into(),
            }),
            _ => Err(EngineError::Other(format!(
                "{ENROLL_ENV} must be {{orgId}}.{{userId}}.{{deviceId}}.{{code}}"
            ))),
        }
    }
}

pub struct RunnerIdentity {
    config: RunnerConfig,
    key: Ed25519KeyPair,
    last_ts: Mutex<i64>,
    grant_lock: tokio::sync::Mutex<()>,
}

impl std::fmt::Debug for RunnerIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunnerIdentity")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenRequest {
    pub org_id: String,
    pub user_id: String,
    pub device_id: String,
    pub ts: i64,
    pub sig: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GrantRequest {
    pub supports_claude_base_url: bool,
    pub provider: String,
    pub device_id: String,
    pub ts: i64,
    pub sig: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub force_refresh: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slot: Option<String>,
}

impl RunnerIdentity {
    pub fn load(data_dir: &Path) -> Result<Option<Self>, EngineError> {
        let path = data_dir.join(RUNNER_FILE);
        let raw = match std::fs::read(&path) {
            Ok(raw) => raw,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err.into()),
        };
        let config: RunnerConfig = serde_json::from_slice(&raw).map_err(|err| {
            EngineError::Other(format!("invalid runner identity {}: {err}", path.display()))
        })?;
        let key_path = data_dir.join(RUNNER_KEY_FILE);
        let pkcs8 = std::fs::read(&key_path).map_err(|err| {
            EngineError::Other(format!(
                "runner key {} is unreadable ({err}); this Cloud device must be re-provisioned",
                key_path.display()
            ))
        })?;
        Self::from_parts(config, &pkcs8).map(Some)
    }

    fn from_parts(config: RunnerConfig, pkcs8: &[u8]) -> Result<Self, EngineError> {
        let key = Ed25519KeyPair::from_pkcs8(pkcs8)
            .map_err(|err| EngineError::Other(format!("invalid runner key: {err}")))?;
        Ok(Self {
            config,
            key,
            last_ts: Mutex::new(0),
            grant_lock: tokio::sync::Mutex::new(()),
        })
    }

    #[cfg(test)]
    pub(crate) fn generate_for_test(
        org_id: &str,
        user_id: &str,
        device_id: &str,
        edge_url: &str,
    ) -> Self {
        let rng = ring::rand::SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        Self::from_parts(
            RunnerConfig {
                org_id: org_id.into(),
                user_id: user_id.into(),
                device_id: device_id.into(),
                edge_url: edge_url.into(),
            },
            pkcs8.as_ref(),
        )
        .unwrap()
    }

    pub fn config(&self) -> &RunnerConfig {
        &self.config
    }

    pub fn org_id(&self) -> &str {
        &self.config.org_id
    }

    pub fn user_id(&self) -> &str {
        &self.config.user_id
    }

    pub fn device_id(&self) -> &str {
        &self.config.device_id
    }

    pub fn edge_url(&self) -> &str {
        self.config.edge_url.trim_end_matches('/')
    }

    pub fn is_org_cloud(&self) -> bool {
        cielon_proto::is_org_cloud_device(self.device_id())
    }

    pub fn vault_principal(&self) -> &str {
        if self.is_org_cloud() {
            self.org_id()
        } else {
            self.user_id()
        }
    }

    pub fn vault_base_url(&self) -> String {
        if self.is_org_cloud() {
            format!("{}/vault/org/{}", self.edge_url(), self.org_id())
        } else {
            format!("{}/vault/{}", self.edge_url(), self.org_id())
        }
    }

    pub fn public_key(&self) -> String {
        B64URL.encode(self.key.public_key().as_ref())
    }

    pub async fn lock_grant(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.grant_lock.lock().await
    }

    pub fn next_ts(&self) -> i64 {
        self.next_ts_at(crate::now_ms())
    }

    pub(crate) fn next_ts_at(&self, now: i64) -> i64 {
        let mut last = self.last_ts.lock().unwrap_or_else(PoisonError::into_inner);
        let ts = now.max(*last + 1);
        *last = ts;
        ts
    }

    pub fn sign(&self, message: &str) -> String {
        B64URL.encode(self.key.sign(message.as_bytes()).as_ref())
    }

    pub fn token_message(org_id: &str, user_id: &str, device_id: &str, ts: i64) -> String {
        format!("{TOKEN_DOMAIN}\n{org_id}\n{user_id}\n{device_id}\n{ts}")
    }

    pub fn grant_message(user_id: &str, device_id: &str, provider: &str, ts: i64) -> String {
        format!("{GRANT_DOMAIN}\n{user_id}\n{device_id}\n{provider}\n{ts}")
    }

    pub fn token_request(&self) -> TokenRequest {
        let ts = self.next_ts();
        let message = Self::token_message(self.org_id(), self.user_id(), self.device_id(), ts);
        TokenRequest {
            org_id: self.org_id().into(),
            user_id: self.user_id().into(),
            device_id: self.device_id().into(),
            ts,
            sig: self.sign(&message),
        }
    }

    pub fn grant_request(&self, provider: &str, repo: Option<&str>) -> GrantRequest {
        self.grant_request_with_refresh(provider, repo, false, None)
    }

    pub fn grant_request_with_refresh(
        &self,
        provider: &str,
        repo: Option<&str>,
        force_refresh: bool,
        expected_slot: Option<&str>,
    ) -> GrantRequest {
        let ts = self.next_ts();
        let subject = match (force_refresh, expected_slot) {
            (true, Some(slot)) => format!("{provider}:refresh:{slot}"),
            (true, None) => format!("{provider}:refresh"),
            (false, Some(slot)) => format!("{provider}:slot:{slot}"),
            (false, None) => provider.to_owned(),
        };
        let message = Self::grant_message(self.vault_principal(), self.device_id(), &subject, ts);
        GrantRequest {
            supports_claude_base_url: true,
            provider: provider.into(),
            device_id: self.device_id().into(),
            ts,
            sig: self.sign(&message),
            repo: repo.map(str::to_owned),
            force_refresh: force_refresh.then_some(true),
            slot: expected_slot.map(str::to_owned),
        }
    }

    pub fn grants_request(&self, providers: &[&str]) -> GrantsRequest {
        self.grants_request_with_repo(providers, None)
    }

    pub fn grants_request_with_repo(&self, providers: &[&str], repo: Option<&str>) -> GrantsRequest {
        let mut providers: Vec<String> = providers.iter().map(|p| (*p).to_owned()).collect();
        providers.sort();
        providers.dedup();
        let ts = self.next_ts();
        let message = Self::grant_message(
            self.vault_principal(),
            self.device_id(),
            &providers.join(","),
            ts,
        );
        GrantsRequest {
            supports_claude_base_url: true,
            providers,
            device_id: self.device_id().into(),
            ts,
            sig: self.sign(&message),
            repo: repo.map(str::to_owned),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GrantsRequest {
    pub supports_claude_base_url: bool,
    pub providers: Vec<String>,
    pub device_id: String,
    pub ts: i64,
    pub sig: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InitialRunnerToken {
    pub access_token: String,
    #[serde(default)]
    pub expires_at: Option<i64>,
}

static INITIAL_TOKEN: Mutex<Option<(String, InitialRunnerToken)>> = Mutex::new(None);

fn store_initial_token(device_id: &str, token: InitialRunnerToken) {
    if token.access_token.is_empty() {
        return;
    }
    *INITIAL_TOKEN.lock().unwrap_or_else(PoisonError::into_inner) =
        Some((device_id.to_owned(), token));
}

pub fn take_initial_token(device_id: &str) -> Option<InitialRunnerToken> {
    let mut slot = INITIAL_TOKEN.lock().unwrap_or_else(PoisonError::into_inner);
    if slot.as_ref().is_some_and(|(id, _)| id == device_id) {
        slot.take().map(|(_, token)| token)
    } else {
        None
    }
}

pub(crate) fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(HTTP_TIMEOUT)
        .user_agent(concat!("cielon/", env!("CARGO_PKG_VERSION")))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

pub async fn bootstrap(
    data_dir: &Path,
    edge_url: &str,
) -> Result<Option<RunnerIdentity>, EngineError> {
    let enroll = std::env::var(ENROLL_ENV)
        .ok()
        .filter(|value| !value.trim().is_empty());
    bootstrap_with(
        data_dir,
        edge_url,
        enroll.as_deref(),
        &http_client(),
        &crate::credentials::BrokerConfig::detect(data_dir),
    )
    .await
}

pub async fn bootstrap_with(
    data_dir: &Path,
    edge_url: &str,
    enroll: Option<&str>,
    http: &reqwest::Client,
    credentials: &crate::credentials::BrokerConfig,
) -> Result<Option<RunnerIdentity>, EngineError> {
    let persisted = RunnerIdentity::load(data_dir);
    let code = match enroll.map(EnrollCode::parse) {
        None => None,
        Some(Ok(code)) => Some(code),
        Some(Err(err)) if matches!(persisted, Ok(Some(_))) => {
            tracing::warn!(error = %err, "runner: ignoring a malformed {ENROLL_ENV}");
            None
        }
        Some(Err(err)) => return Err(err),
    };
    match (persisted, code) {
        (Ok(Some(identity)), Some(code)) if identity.device_id() == code.device_id => {
            tracing::info!(device = %identity.device_id(),
                "runner: already enrolled as this device; ignoring {ENROLL_ENV}");
            ensure_device_id(data_dir, identity.device_id())?;
            Ok(Some(identity))
        }
        (Ok(Some(identity)), None) => {
            ensure_device_id(data_dir, identity.device_id())?;
            Ok(Some(identity))
        }
        (Ok(None), None) => Ok(None),
        (Err(err), None) => Err(err),
        (persisted, Some(code)) => {
            if let Ok(Some(old)) = &persisted {
                tracing::warn!(previous = %old.device_id(), device = %code.device_id,
                    "runner: this disk carries another Cloud device's identity; \
                     discarding it and enrolling as the new device");
            }
            discard_identity(data_dir, credentials);
            enroll_with_retry(data_dir, edge_url, &code, http)
                .await
                .map(Some)
        }
    }
}

fn discard_identity(data_dir: &Path, credentials: &crate::credentials::BrokerConfig) {
    for name in [RUNNER_FILE, RUNNER_KEY_FILE, SESSION_FILE] {
        match std::fs::remove_file(data_dir.join(name)) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => tracing::warn!(file = name, error = %err, "runner: discard failed"),
        }
    }
    crate::credentials::discard_managed_credentials(credentials);
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct EdgeErrorBody {
    #[serde(default)]
    pub error: String,
    #[serde(default)]
    pub message: String,
}

impl EdgeErrorBody {
    pub(crate) async fn read(res: reqwest::Response) -> Self {
        res.json::<Self>().await.unwrap_or_default()
    }

    pub(crate) fn describe(&self) -> String {
        match (self.error.is_empty(), self.message.is_empty()) {
            (true, true) => "no detail".into(),
            (false, true) => self.error.clone(),
            (true, false) => self.message.clone(),
            (false, false) => format!("{}: {}", self.error, self.message),
        }
    }
}

async fn enroll_with_retry(
    data_dir: &Path,
    edge_url: &str,
    code: &EnrollCode,
    http: &reqwest::Client,
) -> Result<RunnerIdentity, EngineError> {
    std::fs::create_dir_all(data_dir)?;
    let pkcs8 = generate_key(data_dir)?;
    let key = Ed25519KeyPair::from_pkcs8(&pkcs8)
        .map_err(|err| EngineError::Other(format!("invalid runner key: {err}")))?;
    let edge = edge_url.trim_end_matches('/');
    let url = format!("{edge}/runner/enroll");
    let body = serde_json::json!({
        "orgId": code.org_id,
        "userId": code.user_id,
        "deviceId": code.device_id,
        "code": code.code,
        "publicKey": B64URL.encode(key.public_key().as_ref()),
    });
    tracing::info!(device = %code.device_id, org = %code.org_id, %edge, "runner: enrolling this Cloud device");
    let mut delay = ENROLL_RETRY_BASE;
    let mut attempt = 0u32;
    let enrolled_token = loop {
        attempt += 1;
        match http.post(&url).json(&body).send().await {
            Ok(res) if res.status().is_success() => {
                #[derive(Deserialize)]
                struct EnrollReply {
                    #[serde(default)]
                    token: Option<InitialRunnerToken>,
                }
                break res
                    .json::<EnrollReply>()
                    .await
                    .ok()
                    .and_then(|reply| reply.token);
            }
            Ok(res) => {
                let status = res.status().as_u16();
                let detail = EdgeErrorBody::read(res).await.describe();
                if (400..500).contains(&status) && !matches!(status, 408 | 429) {
                    tracing::error!(
                        status,
                        %detail,
                        device = %code.device_id,
                        "runner: enrollment REJECTED by the edge — the one-time code is invalid, \
                         expired or already used. Re-provision this Cloud device (Settings → Cloud)."
                    );
                    return Err(EngineError::Other(format!(
                        "runner enrollment rejected by the edge ({status}): {detail}"
                    )));
                }
                tracing::warn!(status, %detail, attempt, retry_s = delay.as_secs(),
                    "runner: enrollment failed; retrying");
            }
            Err(err) => {
                tracing::warn!(error = %describe_http_error(err), attempt, retry_s = delay.as_secs(),
                    "runner: edge unreachable during enrollment; retrying");
            }
        }
        tokio::time::sleep(delay).await;
        delay = (delay * 2).min(ENROLL_RETRY_CAP);
    };
    if let Some(token) = enrolled_token {
        store_initial_token(&code.device_id, token);
    }
    let config = RunnerConfig {
        org_id: code.org_id.clone(),
        user_id: code.user_id.clone(),
        device_id: code.device_id.clone(),
        edge_url: edge.to_string(),
    };
    let bytes = serde_json::to_vec_pretty(&config)
        .map_err(|err| EngineError::Other(format!("serialize runner identity: {err}")))?;
    write_private_atomic(&data_dir.join(RUNNER_FILE), &bytes)?;
    ensure_device_id(data_dir, &config.device_id)?;
    tracing::info!(device = %config.device_id, "runner: enrolled");
    RunnerIdentity::from_parts(config, &pkcs8)
}

fn generate_key(data_dir: &Path) -> Result<Vec<u8>, EngineError> {
    let rng = ring::rand::SystemRandom::new();
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng)
        .map_err(|err| EngineError::Other(format!("generate runner key: {err}")))?;
    write_private_atomic(&data_dir.join(RUNNER_KEY_FILE), pkcs8.as_ref())?;
    Ok(pkcs8.as_ref().to_vec())
}

fn ensure_device_id(data_dir: &Path, device_id: &str) -> Result<(), EngineError> {
    let path = data_dir.join("device-id");
    match std::fs::read_to_string(&path) {
        Ok(current) if current.trim() == device_id => return Ok(()),
        Ok(current) if !current.trim().is_empty() => tracing::warn!(
            previous = %current.trim(),
            device = %device_id,
            "runner: replacing the local device id with the enrolled Cloud device id"
        ),
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(err.into()),
    }
    write_atomic(&path, device_id.as_bytes(), None)
}

pub(crate) fn write_private_atomic(path: &Path, bytes: &[u8]) -> Result<(), EngineError> {
    write_atomic(path, bytes, Some(0o600))
}

fn write_atomic(path: &Path, bytes: &[u8], mode: Option<u32>) -> Result<(), EngineError> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(dir)?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let temp: PathBuf = dir.join(format!(
        ".{name}.tmp-{}-{}",
        std::process::id(),
        crate::new_id()
    ));
    let result = (|| -> std::io::Result<()> {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        if let Some(mode) = mode {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(mode);
        }
        #[cfg(not(unix))]
        let _ = mode;
        let mut file = options.open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result.map_err(Into::into)
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct HeartbeatBody {
    active_runs: usize,
    clients: usize,
    background_runs: usize,
    waiting_runs: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    disk_used_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    disk_total_bytes: Option<u64>,
    every_secs: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    store_recovered_at: Option<i64>,
}

static STORE_RECOVERED_AT: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

pub fn note_store_recovered(at_ms: i64) {
    STORE_RECOVERED_AT.store(at_ms, std::sync::atomic::Ordering::SeqCst);
}

fn store_recovered_at() -> Option<i64> {
    Some(STORE_RECOVERED_AT.load(std::sync::atomic::Ordering::SeqCst)).filter(|at| *at > 0)
}

#[derive(Debug, Default, Deserialize)]
struct HeartbeatReply {
    #[serde(default, rename = "diskCapacityGiB")]
    disk_capacity_gib: Option<f64>,
}

pub type DiskReader = Arc<dyn Fn() -> Option<crate::cloud_disk::DiskUsage> + Send + Sync>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RunCounts {
    pub active: usize,
    pub waiting: usize,
    pub background: usize,
}

impl RunCounts {
    pub fn working(&self) -> bool {
        self.active > self.waiting || self.background > 0
    }
}

fn beat_due(last: Option<(Duration, bool)>, working: bool, idle: Duration, busy: Duration) -> bool {
    match last {
        None => true,
        Some((since, was_working)) => {
            was_working != working || since >= if working { busy } else { idle }
        }
    }
}

pub type ActiveRuns = Arc<dyn Fn() -> RunCounts + Send + Sync>;

#[derive(Clone, Default)]
pub struct RelayActivity {
    served: Arc<std::sync::atomic::AtomicUsize>,
}

impl RelayActivity {
    pub fn wrap(&self, inner: Arc<dyn cielon_rpc::RpcService>) -> Arc<dyn cielon_rpc::RpcService> {
        Arc::new(CountingService {
            inner,
            activity: self.clone(),
        })
    }

    fn note(&self) {
        self.served
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    fn take(&self) -> usize {
        self.served.swap(0, std::sync::atomic::Ordering::Relaxed)
    }

    fn restore(&self, count: usize) {
        self.served
            .fetch_add(count, std::sync::atomic::Ordering::Relaxed);
    }
}

struct CountingService {
    inner: Arc<dyn cielon_rpc::RpcService>,
    activity: RelayActivity,
}

#[async_trait::async_trait]
impl cielon_rpc::RpcService for CountingService {
    async fn handle(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<cielon_rpc::RpcReply, cielon_rpc::RpcError> {
        if !cielon_rpc::is_liveness_probe(method, &params) && !passive(method) {
            self.activity.note();
        }
        self.inner.handle(method, params).await
    }
}

pub fn passive(method: &str) -> bool {
    const LOOKS: &[&str] = &[
        "List",
        "Watch",
        "Get",
        "Search",
        "Read",
        "Probe",
        "Sync",
        "Engine",
        "Local",
        "Fetch",
        "Resolve",
        "Warm",
        "Check",
        "Subscribe",
        "Auth",
        "Release",
        "Focus",
        "UpdateStatus",
    ];
    LOOKS.iter().any(|prefix| method.starts_with(prefix))
        || method == cielon_rpc::methods::SET_VIEWPORT_FOCUS
}

pub fn spawn_heartbeat(
    edge_url: &str,
    tokens: Arc<dyn cielon_rpc::TokenSource>,
    active_runs: ActiveRuns,
    disk: DiskReader,
    activity: RelayActivity,
    every: Duration,
    busy_every: Duration,
) -> tokio::task::JoinHandle<()> {
    let url = format!("{}/runner/heartbeat", edge_url.trim_end_matches('/'));
    let look = HEARTBEAT_LOOK.min(busy_every).min(every);
    tokio::spawn(async move {
        let http = http_client();
        let mut wake_rx = cielon_sync::wake::subscribe();
        let mut last: Option<(tokio::time::Instant, bool)> = None;
        let mut post_wake_retry = false;
        loop {
            let runs = active_runs();
            let working = runs.working();
            let since = last.map(|(at, was)| (at.elapsed(), was));
            if !beat_due(since, working, every, busy_every) {
                tokio::select! {
                    _ = tokio::time::sleep(look) => {}
                    res = wake_rx.recv() => {
                        match res {
                            Ok(()) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                                tracing::info!("runner: system resumed from suspend; sending immediate heartbeat");
                                last = None;
                                post_wake_retry = true;
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => {}
                        }
                    }
                }
                continue;
            }
            // Drain any resume event that arrived while the previous beat ran.
            while let Ok(()) | Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) =
                wake_rx.try_recv()
            {
                post_wake_retry = true;
            }
            last = Some((tokio::time::Instant::now(), working));
            let token = match tokens.token().await {
                Ok(token) => token,
                Err(err) => {
                    tracing::debug!(error = %err, "runner: heartbeat skipped (no token)");
                    if post_wake_retry {
                        post_wake_retry = false;
                        last = None;
                        tokio::time::sleep(Duration::from_millis(500)).await;
                    }
                    continue;
                }
            };
            let cadence = if working { busy_every } else { every };
            let usage = disk();
            let body = HeartbeatBody {
                disk_used_bytes: usage.map(|usage| usage.used_bytes),
                disk_total_bytes: usage.map(|usage| usage.total_bytes),
                active_runs: runs.active,
                clients: activity.take(),
                background_runs: runs.background,
                waiting_runs: runs.waiting,
                every_secs: cadence.as_secs().max(1),
                store_recovered_at: store_recovered_at(),
            };
            match http.post(&url).bearer_auth(token).json(&body).send().await {
                Ok(res) if res.status().is_success() => {
                    post_wake_retry = false;
                    if let Ok(reply) = res.json::<HeartbeatReply>().await
                        && let Some(capacity) = reply.disk_capacity_gib
                    {
                        crate::cloud_disk::set_capacity_gib(capacity);
                    }
                    tracing::debug!(
                        active_runs = body.active_runs,
                        clients = body.clients,
                        background_runs = body.background_runs,
                        waiting_runs = body.waiting_runs,
                        "runner: heartbeat"
                    );
                }
                Ok(res) => {
                    activity.restore(body.clients);
                    let status = res.status().as_u16();
                    let detail = EdgeErrorBody::read(res).await.describe();
                    tracing::warn!(status, %detail, "runner: heartbeat rejected");
                }
                Err(err) => {
                    activity.restore(body.clients);
                    tracing::debug!(error = %describe_http_error(err), "runner: heartbeat failed");
                    // Right after VM suspend/resume the first pooled keep-alive socket
                    // may reset; retry once promptly instead of waiting HEARTBEAT_INTERVAL.
                    if post_wake_retry {
                        post_wake_retry = false;
                        last = None;
                        tokio::time::sleep(Duration::from_millis(500)).await;
                    }
                }
            }
        }
    })
}

pub struct CloudRunner {
    broker: crate::credentials::CredentialBroker,
    activity: RelayActivity,
    heartbeat: tokio::task::JoinHandle<()>,
}

impl CloudRunner {
    pub fn new(
        broker: crate::credentials::CredentialBroker,
        activity: RelayActivity,
        heartbeat: tokio::task::JoinHandle<()>,
    ) -> Self {
        Self {
            broker,
            activity,
            heartbeat,
        }
    }

    pub fn broker(&self) -> &crate::credentials::CredentialBroker {
        &self.broker
    }

    pub fn activity(&self) -> &RelayActivity {
        &self.activity
    }
}

impl Drop for CloudRunner {
    fn drop(&mut self) {
        self.heartbeat.abort();
        self.broker.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn beats_fast_while_work_runs_and_at_once_when_it_starts_or_stops() {
        let (idle, busy) = (Duration::from_secs(60), Duration::from_secs(15));
        let after = |secs, was| Some((Duration::from_secs(secs), was));
        assert!(beat_due(None, false, idle, busy), "the first beat");
        assert!(!beat_due(after(14, true), true, idle, busy));
        assert!(beat_due(after(15, true), true, idle, busy), "busy cadence");
        assert!(!beat_due(after(59, false), false, idle, busy));
        assert!(beat_due(after(60, false), false, idle, busy), "idle cadence");
        assert!(beat_due(after(1, false), true, idle, busy), "a turn started");
        assert!(beat_due(after(1, true), false, idle, busy), "it ended");
    }

    #[test]
    fn a_turn_parked_on_a_question_isnt_work_but_background_work_is() {
        let counts = |active, waiting, background| RunCounts {
            active,
            waiting,
            background,
        };
        assert!(!counts(0, 0, 0).working());
        assert!(counts(1, 0, 0).working());
        assert!(!counts(1, 1, 0).working());
        assert!(counts(2, 1, 0).working());
        assert!(counts(0, 0, 1).working());
    }

    fn session_vars(name: &str) -> Option<String> {
        match name {
            "ZERON_CLOUD_ACCOUNT" => Some("cloud-acct".into()),
            "ZERON_CLOUD_CHAT" => Some("0123456789abcdef".into()),
            "ZERON_CLOUD_REPO" => Some("https://github.com/acme/app.git".into()),
            "ZERON_CLOUD_PATH" => Some("/home/user/app".into()),
            "ZERON_CLOUD_BRANCH" => Some("main".into()),
            _ => None,
        }
    }

    #[test]
    fn a_session_resolves_from_env_and_survives_a_restart_without_it() {
        let dir = tempfile::tempdir().unwrap();
        let session = CloudSession::resolve_with(dir.path(), session_vars).unwrap();
        assert_eq!(session.chat_id, "0123456789abcdef");
        assert_eq!(session.session_branch(), "cielon/cloud-0123456789ab");
        assert_eq!(
            CloudSession::resolve_with(dir.path(), |_| None),
            Some(session)
        );
        let laptop = tempfile::tempdir().unwrap();
        assert_eq!(CloudSession::resolve_with(laptop.path(), |_| None), None);
        assert_eq!(
            CloudSession::resolve_with(laptop.path(), |name| (name == "ZERON_CLOUD_CHAT")
                .then(|| "c".into())),
            None
        );
    }

    #[test]
    fn a_clone_says_how_far_it_has_got() {
        assert_eq!(
            clone_progress("Receiving objects:  45% (2061/4580), 51.00 MiB | 210.00 KiB/s").as_deref(),
            Some("downloading, 45% (51.00 MiB)")
        );
        assert_eq!(
            clone_progress("Receiving objects: 100% (4580/4580), 74.20 MiB | 1.10 MiB/s, done.").as_deref(),
            Some("downloading, 100% (74.20 MiB)")
        );
        assert_eq!(clone_progress("Receiving objects:   3% (12/400)").as_deref(), Some("downloading, 3%"));
        assert_eq!(clone_progress("Resolving deltas:  60% (300/500)").as_deref(), Some("unpacking, 60%"));
        assert_eq!(clone_progress("Updating files:  10% (5/50)").as_deref(), Some("writing files, 10%"));
        for other in ["Cloning into '/home/user/petalwick'...", "remote: Enumerating objects: 4580, done.", "fatal: repository not found", ""] {
            assert_eq!(clone_progress(other), None, "{other}");
        }
    }

    #[test]
    fn setup_steps_become_cloud_tool_chips() {
        let step = |step, name: &str, command: Option<&str>, output: Option<&str>, ok, running| {
            SetupStep {
                step,
                name: name.into(),
                command: command.map(str::to_string),
                output: output.map(str::to_string),
                ok,
                running,
            }
        };
        let steps = vec![
            step("start", "Started a machine", None, None, true, false),
            step(
                "clone",
                "Cloned acme/app",
                Some("git clone https://github.com/acme/app.git /home/user/app"),
                Some("in 3.2s"),
                true,
                false,
            ),
            step(
                "branch",
                "Couldn't check out cielon/cloud-x",
                Some("git checkout -B cielon/cloud-x"),
                Some("fatal: nope"),
                false,
                false,
            ),
            step(
                "branch",
                "Checking out cielon/cloud-y",
                None,
                None,
                true,
                true,
            ),
        ];
        let parts = setup_parts("m1", &steps, Some(Duration::from_secs(72)));
        let summary: Vec<(String, String, Option<String>, bool, bool, Option<String>)> = parts
            .iter()
            .map(|part| match part {
                cielon_doc::MessagePart::Tool {
                    id,
                    call,
                    output,
                    is_error,
                    resolved,
                    ..
                } => {
                    let cielon_proto::ToolCall::Unknown { name, .. } = call else {
                        panic!("{call:?}")
                    };
                    (
                        id.clone(),
                        name.clone(),
                        cielon_proto::cloud_setup_step(call).map(str::to_string),
                        *is_error,
                        *resolved,
                        output.clone(),
                    )
                }
                other => panic!("{other:?}"),
            })
            .collect();
        let row = |id: &str, name: &str, step: &str, error, resolved, output: Option<&str>| {
            (
                id.to_string(),
                name.to_string(),
                Some(step.to_string()),
                error,
                resolved,
                output.map(str::to_string),
            )
        };
        assert_eq!(
            summary,
            [
                row(
                    "m1.cloud-machine",
                    "Started a machine",
                    "start",
                    false,
                    true,
                    Some("ready after 1m 12s")
                ),
                row(
                    "m1.cloud-clone",
                    "Cloned acme/app",
                    "clone",
                    false,
                    true,
                    Some("in 3.2s")
                ),
                row(
                    "m1.cloud-branch",
                    "Couldn't check out cielon/cloud-x",
                    "branch",
                    true,
                    true,
                    Some("fatal: nope")
                ),
                row(
                    "m1.cloud-branch",
                    "Checking out cielon/cloud-y",
                    "branch",
                    false,
                    false,
                    None
                ),
            ]
        );
        assert_eq!(format_wait(Duration::from_millis(4_200)), "4.2s");
    }

    #[test]
    fn github_grants_name_the_session_repository_as_owner_slash_name() {
        let dir = tempfile::tempdir().unwrap();
        let session = CloudSession::resolve_with(dir.path(), session_vars).unwrap();
        assert_eq!(session.github_repo().as_deref(), Some("acme/app"));
        for (url, want) in [
            (
                "https://github.com/octocat/Hello-World",
                Some("octocat/Hello-World"),
            ),
            (
                "https://github.com/octocat/app.js.git/",
                Some("octocat/app.js"),
            ),
            (
                "git@github.com:acme-inc/repo_1.git",
                Some("acme-inc/repo_1"),
            ),
            ("ssh://git@github.com/acme/app.git", Some("acme/app")),
            ("https://gitlab.com/acme/app.git", None),
            ("https://github.com/acme", None),
            ("https://github.com/acme/app/tree/main", None),
            ("https://github.com.evil.example/acme/app", None),
        ] {
            assert_eq!(github_full_name(url).as_deref(), want, "{url}");
        }
    }

    fn git(dir: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[tokio::test]
    async fn the_checkout_clones_once_on_the_session_branch() {
        let dir = tempfile::tempdir().unwrap();
        let origin = dir.path().join("origin");
        std::fs::create_dir_all(&origin).unwrap();
        git(&origin, &["init", "-q", "-b", "main"]);
        git(
            &origin,
            &[
                "-c",
                "user.email=t@t",
                "-c",
                "user.name=t",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "init",
            ],
        );
        let path = dir.path().join("work").join("app");
        let session = CloudSession {
            account: "cloud-acct".into(),
            chat_id: "abcdef0123".into(),
            repo: Some(origin.to_string_lossy().into_owned()),
            path: Some(path.to_string_lossy().into_owned()),
            branch: Some("main".into()),
        };
        prepare_checkout(&session, None).await.unwrap();
        let head = std::process::Command::new("git")
            .arg("-C")
            .arg(&path)
            .args(["rev-parse", "--abbrev-ref", "HEAD"])
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&head.stdout).trim(),
            "cielon/cloud-abcdef0123"
        );
        std::fs::write(path.join("notes.txt"), "work in progress").unwrap();
        prepare_checkout(&session, None).await.unwrap();
        assert_eq!(
            std::fs::read_to_string(path.join("notes.txt")).unwrap(),
            "work in progress"
        );
        assert_eq!(pushed_session_branch(&path, "cielon/cloud-abcdef0123").await, None);
        git(&origin, &["branch", "cielon/cloud-abcdef0123"]);
        git(&path, &["fetch", "-q", "origin"]);
        assert_eq!(
            pushed_session_branch(&path, "cielon/cloud-abcdef0123")
                .await
                .as_deref(),
            Some("origin/cielon/cloud-abcdef0123")
        );
        let broken = CloudSession {
            repo: Some(dir.path().join("missing").to_string_lossy().into_owned()),
            path: Some(dir.path().join("other").to_string_lossy().into_owned()),
            branch: None,
            ..session
        };
        let err = prepare_checkout_with(&broken, None, Duration::from_millis(1))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("couldn't clone"), "{err}");
        assert!(!dir.path().join("other").exists());
        let (parts, done) = setup_snapshot("m", None);
        assert!(done);
        let steps: Vec<(String, bool, bool)> = parts
            .iter()
            .map(|part| match part {
                cielon_doc::MessagePart::Tool {
                    call: cielon_proto::ToolCall::Unknown { name, .. },
                    is_error,
                    resolved,
                    ..
                } => (name.clone(), *is_error, *resolved),
                other => panic!("{other:?}"),
            })
            .collect();
        let step = |name: &str, error| (name.to_string(), error, true);
        let origin_name = origin.to_string_lossy();
        assert_eq!(
            steps,
            [
                step("Started a machine", false),
                step(&format!("Cloned {origin_name}"), false),
                step("Checked out cielon/cloud-abcdef0123", false),
                step("Woke the machine", false),
                step("Started a machine", false),
                step(
                    &format!(
                        "Couldn't clone {}",
                        dir.path().join("missing").to_string_lossy()
                    ),
                    true
                ),
            ]
        );

        // Pre-upgrade sessions that pushed zeron/cloud-{short} recover that branch when replaced.
        git(&origin, &["checkout", "-q", "-b", "zeron/cloud-legacy1234"]);
        std::fs::write(origin.join("legacy.txt"), "recovered").unwrap();
        git(&origin, &["add", "legacy.txt"]);
        git(
            &origin,
            &[
                "-c",
                "user.email=t@t",
                "-c",
                "user.name=t",
                "commit",
                "-q",
                "-m",
                "legacy commit",
            ],
        );
        git(&origin, &["checkout", "-q", "main"]);
        let legacy_path = dir.path().join("legacy-work").join("app");
        let legacy_session = CloudSession {
            account: "cloud-acct".into(),
            chat_id: "legacy1234".into(),
            repo: Some(origin.to_string_lossy().into_owned()),
            path: Some(legacy_path.to_string_lossy().into_owned()),
            branch: Some("main".into()),
        };
        prepare_checkout(&legacy_session, None).await.unwrap();
        let legacy_head = std::process::Command::new("git")
            .arg("-C")
            .arg(&legacy_path)
            .args(["rev-parse", "--abbrev-ref", "HEAD"])
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&legacy_head.stdout).trim(),
            "zeron/cloud-legacy1234"
        );
        assert_eq!(
            std::fs::read_to_string(legacy_path.join("legacy.txt")).unwrap(),
            "recovered"
        );
    }

    fn identity(dir: &Path) -> RunnerIdentity {
        let rng = ring::rand::SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        std::fs::write(dir.join(RUNNER_KEY_FILE), pkcs8.as_ref()).unwrap();
        let config = RunnerConfig {
            org_id: "org_1".into(),
            user_id: "user_1".into(),
            device_id: "cloud-1".into(),
            edge_url: "https://edge.example/".into(),
        };
        std::fs::write(dir.join(RUNNER_FILE), serde_json::to_vec(&config).unwrap()).unwrap();
        RunnerIdentity::load(dir).unwrap().unwrap()
    }

    #[test]
    fn enroll_code_parses_four_parts_and_redacts_the_code() {
        let code = EnrollCode::parse(" org_1.user_1.cloud-abc.c0de-_x ").unwrap();
        assert_eq!(code.org_id, "org_1");
        assert_eq!(code.user_id, "user_1");
        assert_eq!(code.device_id, "cloud-abc");
        assert_eq!(code.code, "c0de-_x");
        assert!(!format!("{code:?}").contains("c0de"));
        for bad in ["", "a.b.c", "a..c.d", "a.b.c."] {
            assert!(EnrollCode::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn ts_is_strictly_increasing_even_when_the_clock_repeats_or_rewinds() {
        let dir = tempfile::tempdir().unwrap();
        let id = identity(dir.path());
        assert_eq!(id.next_ts_at(1_000), 1_000);
        assert_eq!(id.next_ts_at(1_000), 1_001);
        assert_eq!(id.next_ts_at(500), 1_002);
        assert_eq!(id.next_ts_at(5_000), 5_000);
        let a = id.next_ts();
        let b = id.next_ts();
        assert!(b > a);
    }

    #[test]
    fn token_and_grant_signatures_verify_with_the_published_key() {
        use ring::signature::{ED25519, UnparsedPublicKey};
        let dir = tempfile::tempdir().unwrap();
        let id = identity(dir.path());
        assert_eq!(id.edge_url(), "https://edge.example");
        let public = B64URL.decode(id.public_key()).unwrap();
        assert_eq!(public.len(), 32);
        let key = UnparsedPublicKey::new(&ED25519, public);

        let token = id.token_request();
        let message = format!("zeron-runner-token\norg_1\nuser_1\ncloud-1\n{}", token.ts);
        key.verify(message.as_bytes(), &B64URL.decode(&token.sig).unwrap())
            .expect("token signature verifies");

        let grant = id.grant_request("codex", None);
        assert!(grant.ts > token.ts);
        let message = format!("zeron-vault-grant\nuser_1\ncloud-1\ncodex\n{}", grant.ts);
        key.verify(message.as_bytes(), &B64URL.decode(&grant.sig).unwrap())
            .expect("grant signature verifies");
        let forged = format!("zeron-runner-token\nuser_1\ncloud-1\ncodex\n{}", grant.ts);
        assert!(
            key.verify(forged.as_bytes(), &B64URL.decode(&grant.sig).unwrap())
                .is_err()
        );

        let refresh_slot = id.grant_request_with_refresh("antigravity", None, true, Some("slot-a"));
        assert_eq!(refresh_slot.force_refresh, Some(true));
        assert_eq!(refresh_slot.slot.as_deref(), Some("slot-a"));
        let msg_slot = format!(
            "zeron-vault-grant\nuser_1\ncloud-1\nantigravity:refresh:slot-a\n{}",
            refresh_slot.ts
        );
        key.verify(
            msg_slot.as_bytes(),
            &B64URL.decode(&refresh_slot.sig).unwrap(),
        )
        .expect("slot-bound forced refresh signature verifies");
        let msg_no_slot = format!(
            "zeron-vault-grant\nuser_1\ncloud-1\nantigravity:refresh\n{}",
            refresh_slot.ts
        );
        assert!(
            key.verify(
                msg_no_slot.as_bytes(),
                &B64URL.decode(&refresh_slot.sig).unwrap()
            )
            .is_err()
        );

        let org_runner = RunnerIdentity::generate_for_test(
            "org_1",
            "user_1",
            "org-cloud-1",
            "https://edge.example",
        );
        assert!(org_runner.is_org_cloud());
        assert_eq!(org_runner.vault_principal(), "org_1");
        assert_eq!(org_runner.vault_base_url(), "https://edge.example/vault/org/org_1");
        let org_key = UnparsedPublicKey::new(
            &ED25519,
            B64URL.decode(org_runner.public_key()).unwrap(),
        );
        let org_grant = org_runner.grant_request("codex", None);
        let org_msg = format!(
            "zeron-vault-grant\norg_1\norg-cloud-1\ncodex\n{}",
            org_grant.ts
        );
        org_key
            .verify(org_msg.as_bytes(), &B64URL.decode(&org_grant.sig).unwrap())
            .expect("org-cloud runner signs grant with org_id as principal");
        let wrong_user_msg = format!(
            "zeron-vault-grant\nuser_1\norg-cloud-1\ncodex\n{}",
            org_grant.ts
        );
        assert!(
            org_key
                .verify(
                    wrong_user_msg.as_bytes(),
                    &B64URL.decode(&org_grant.sig).unwrap()
                )
                .is_err()
        );
        let org_batch = org_runner.grants_request(&["claude", "codex"]);
        let org_batch_msg = format!(
            "zeron-vault-grant\norg_1\norg-cloud-1\nclaude,codex\n{}",
            org_batch.ts
        );
        org_key
            .verify(
                org_batch_msg.as_bytes(),
                &B64URL.decode(&org_batch.sig).unwrap(),
            )
            .expect("org-cloud runner signs batch grants with org_id as principal");
    }

    #[test]
    fn only_doing_something_keeps_a_cloud_machine_awake() {
        use cielon_rpc::methods;
        for method in [
            methods::LIST_REFS,
            methods::WATCH_DOC_MESSAGES,
            methods::WATCH_WORKSPACE_GIT_STATUS,
            methods::READ_WORKSPACE_FILE,
            methods::SEARCH_WORKSPACE_FILES,
            methods::GET_CHECKOUT_DIFF,
            methods::LIST_MODELS,
            methods::SUBSCRIBE_TERMINAL,
            methods::FETCH_TOOL_BLOB,
            methods::SET_VIEWPORT_FOCUS,
            methods::ENGINE_INFO,
        ] {
            assert!(passive(method), "{method} only looks");
        }
        for method in [
            methods::QUEUE_MESSAGE,
            methods::QUEUE_COMMAND,
            methods::SEND_QUEUED_MESSAGE_NOW,
            methods::MUTATE,
            methods::WRITE_TERMINAL,
            methods::OPEN_TERMINAL,
            methods::WRITE_WORKSPACE_FILE,
            methods::RUN_PROJECT_ACTION,
            methods::SWITCH_REF,
            methods::UPLOAD_CHUNK,
        ] {
            assert!(!passive(method), "{method} is someone doing something");
        }
    }

    #[test]
    fn platform_override_is_trimmed_and_falls_back_to_the_os() {
        assert_eq!(platform_from(Some(" cloud ".into())), "cloud");
        assert_eq!(platform_from(Some("  ".into())), std::env::consts::OS);
        assert_eq!(platform_from(None), std::env::consts::OS);
    }

    #[test]
    fn a_runner_json_without_a_usable_key_is_an_error_not_a_fallback() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(RUNNER_FILE),
            r#"{"orgId":"o","userId":"u","deviceId":"d","edgeUrl":"http://e"}"#,
        )
        .unwrap();
        assert!(RunnerIdentity::load(dir.path()).is_err());
        let empty = tempfile::tempdir().unwrap();
        assert!(RunnerIdentity::load(empty.path()).unwrap().is_none());
    }

    #[test]
    fn resolve_mirror_url_substitutes_repo_placeholders() {
        assert_eq!(resolve_mirror_url("   ", "acme/demo"), None);
        assert_eq!(
            resolve_mirror_url(
                "https://storage.googleapis.com/bucket/{owner}/{name}.bundle",
                "acme/demo"
            )
            .as_deref(),
            Some("https://storage.googleapis.com/bucket/acme/demo.bundle")
        );
        assert_eq!(
            resolve_mirror_url("https://mirror.local/{repo}.bundle", "acme/demo").as_deref(),
            Some("https://mirror.local/acme/demo.bundle")
        );
        assert_eq!(
            resolve_mirror_url("/var/cache/demo.bundle", "acme/demo").as_deref(),
            Some("/var/cache/demo.bundle")
        );
        assert_eq!(
            resolve_mirror_url("https://mirror.local/{owner}/{name}.bundle", "not-a-slug"),
            None
        );
    }

    #[test]
    fn initial_token_from_enroll_is_consumed_once() {
        let token = InitialRunnerToken {
            access_token: "jwt-initial".into(),
            expires_at: Some(crate::now_ms() + 600_000),
        };
        store_initial_token("cloud-test-dev-1", token.clone());
        assert_eq!(take_initial_token("cloud-other"), None);
        assert_eq!(take_initial_token("cloud-test-dev-1"), Some(token));
        assert_eq!(take_initial_token("cloud-test-dev-1"), None);
    }

    #[tokio::test]
    async fn mirror_bundle_seeds_checkout_and_fetches_incremental_delta() {
        let root = tempfile::tempdir().unwrap();
        let origin_bare = root.path().join("origin.git");
        let work = root.path().join("work");
        let bundle = root.path().join("mirror.bundle");
        let dest = root.path().join("checkout");

        let run_git = |cwd: &Path, args: &[&str]| {
            let out = std::process::Command::new("git")
                .current_dir(cwd)
                .args(args)
                .env("GIT_AUTHOR_NAME", "Test")
                .env("GIT_AUTHOR_EMAIL", "test@example.com")
                .env("GIT_COMMITTER_NAME", "Test")
                .env("GIT_COMMITTER_EMAIL", "test@example.com")
                .output()
                .expect("git runs");
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };

        run_git(root.path(), &["init", "--bare", origin_bare.to_str().unwrap()]);
        run_git(root.path(), &["init", "-b", "main", work.to_str().unwrap()]);
        std::fs::write(work.join("README.md"), "v1\n").unwrap();
        run_git(&work, &["add", "README.md"]);
        run_git(&work, &["commit", "-m", "v1"]);
        run_git(&work, &["remote", "add", "origin", origin_bare.to_str().unwrap()]);
        run_git(&work, &["push", "-u", "origin", "main"]);
        // Create regional bundle at v1.
        run_git(&work, &["bundle", "create", bundle.to_str().unwrap(), "refs/heads/main"]);
        // Advance origin to v2 after the bundle was built.
        std::fs::write(work.join("README.md"), "v2\n").unwrap();
        run_git(&work, &["add", "README.md"]);
        run_git(&work, &["commit", "-m", "v2"]);
        run_git(&work, &["push", "origin", "main"]);

        let session = CloudSession {
            account: "cloud-acct-1".into(),
            chat_id: "chat-1".into(),
            repo: Some(origin_bare.to_string_lossy().into_owned()),
            path: Some(dest.to_string_lossy().into_owned()),
            branch: Some("main".into()),
        };
        let ok = try_clone_from_mirror_source(
            bundle.to_str().unwrap(),
            &session,
            origin_bare.to_str().unwrap(),
            &dest,
            "acme/demo",
            None,
        )
        .await;
        assert!(ok, "mirror bundle + delta fetch should succeed");
        assert_eq!(std::fs::read_to_string(dest.join("README.md")).unwrap(), "v2\n");
    }
}
