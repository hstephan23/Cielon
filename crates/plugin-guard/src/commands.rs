use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use serde_json::{Value as Json, json};

pub const MAX_OUTPUT: u64 = 16 * 1024 * 1024;
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);
pub const MAX_TIMEOUT: Duration = Duration::from_secs(300);

#[cfg(windows)]
const SEPARATOR: char = ';';
#[cfg(not(windows))]
const SEPARATOR: char = ':';

pub fn valid_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    (1..=64).contains(&bytes.len())
        && bytes[0].is_ascii_alphanumeric()
        && !name.ends_with('.')
        && bytes.iter().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'+' | b'-'))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Risk {
    Contained,
    Anything,
}

const CONTAINED: &[&str] = &[
    "basename", "cat", "cksum", "cut", "date", "df", "dirname", "du", "echo", "false", "file", "grep", "head",
    "hostname", "id", "jq", "ls", "md5", "md5sum", "nproc", "printf", "ps", "pwd", "readlink",
    "realpath", "sha1sum", "sha256sum", "shasum", "sleep", "stat", "sw_vers", "tail", "tr", "true", "uname",
    "uptime", "wc", "which", "whoami",
];

pub fn risk(program: &str) -> Risk {
    if CONTAINED.contains(&normalized(program).as_str()) { Risk::Contained } else { Risk::Anything }
}

pub fn any_can_do_anything(commands: &[String]) -> bool {
    commands.iter().any(|c| risk(c) == Risk::Anything)
}

const FULL_CONTROL: &[&str] = &[
    "ash", "bash", "bun", "cmd", "csh", "dash", "deno", "elixir", "erl", "fish", "ksh", "lua", "luajit", "node", "nodejs",
    "osascript", "perl", "php", "powershell", "pwsh", "python", "pypy", "ruby", "sh", "swift", "tclsh",
    "tcsh", "wscript", "cscript", "zsh",
];

pub fn full_control(program: &str) -> bool {
    let name = normalized(program);
    FULL_CONTROL.contains(&name.as_str()) || FULL_CONTROL.contains(&name.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.'))
}

pub fn held_to_its_own_rules(program: &str) -> bool {
    matches!(family(program), Family::Git | Family::Gh)
}

pub fn normalized(program: &str) -> String {
    let lower = program.to_ascii_lowercase();
    let mut trimmed = lower.trim_end_matches(['.', ' ']);
    for ext in [".exe", ".cmd", ".bat", ".com"] {
        if let Some(stem) = trimmed.strip_suffix(ext) {
            trimmed = stem.trim_end_matches(['.', ' ']);
            break;
        }
    }
    trimmed.to_owned()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Family {
    Git,
    GitTool,
    Gh,
    Other,
}

fn family(name: &str) -> Family {
    match normalized(name).as_str() {
        "git" => Family::Git,
        "gh" => Family::Gh,
        "scalar" => Family::GitTool,
        n if n.starts_with("git-") => Family::GitTool,
        _ => Family::Other,
    }
}

pub const ENV_ALLOWED: &[&str] = &[
    "LANG",
    "LANGUAGE",
    "LC_ALL",
    "LC_COLLATE",
    "LC_CTYPE",
    "LC_MESSAGES",
    "LC_MONETARY",
    "LC_NUMERIC",
    "LC_TIME",
    "TZ",
    "TERM",
    "NO_COLOR",
    "FORCE_COLOR",
    "CLICOLOR",
    "CLICOLOR_FORCE",
    "COLUMNS",
    "LINES",
    "CI",
    "GIT_TERMINAL_PROMPT",
    "GIT_OPTIONAL_LOCKS",
    "GIT_LITERAL_PATHSPECS",
    "GIT_MERGE_AUTOEDIT",
    "GIT_AUTHOR_NAME",
    "GIT_AUTHOR_EMAIL",
    "GIT_AUTHOR_DATE",
    "GIT_COMMITTER_NAME",
    "GIT_COMMITTER_EMAIL",
    "GIT_COMMITTER_DATE",
    "GIT_INDEX_FILE",
    "GH_PROMPT_DISABLED",
    "GH_NO_UPDATE_NOTIFIER",
    "GH_SPINNER_DISABLED",
    "GH_REPO",
];

pub const ENV_OWN_PREFIX: &str = "CIELON_PLUGIN_";
pub const LEGACY_ENV_OWN_PREFIX: &str = "ZERON_PLUGIN_";

pub fn env_of(asked: &Json) -> Result<Vec<(String, String)>, String> {
    let Some(env) = asked.get("env").filter(|e| !e.is_null()) else {
        return Ok(Vec::new());
    };
    let Some(env) = env.as_object() else {
        return Err("A run's env is a table of names and their text".into());
    };
    let mut out = Vec::with_capacity(env.len());
    for (key, value) in env {
        let named = !key.is_empty()
            && key.len() <= 64
            && !key.as_bytes()[0].is_ascii_digit()
            && key.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_');
        if !named {
            return Err(format!("\"{key}\" isn't an environment variable's name (capitals, digits and _)"));
        }
        let is_own_env = [ENV_OWN_PREFIX, LEGACY_ENV_OWN_PREFIX]
            .iter()
            .any(|prefix| key.starts_with(prefix) && key.len() > prefix.len());
        if !(ENV_ALLOWED.contains(&key.as_str()) || is_own_env) {
            return Err(format!(
                "A run can't set {key}: a plugin sets only harmless variables (LANG, LC_…, TZ, NO_COLOR, git's identity, …) and its own ({ENV_OWN_PREFIX}…)"
            ));
        }
        let Some(value) = value.as_str() else {
            return Err(format!("{key}'s value is text"));
        };
        if value.len() > 4096 || value.contains('\0') {
            return Err(format!("{key}'s value is too long, or holds a NUL"));
        }
        if key == "GIT_INDEX_FILE" {
            let cwd = asked["cwd"].as_str().filter(|c| !c.is_empty()).map(Path::new);
            let ok = match cwd {
                Some(base) => git_index_path_in(value, Some(base)),
                None => git_index_path(value),
            };
            if !ok {
                return Err("GIT_INDEX_FILE is a .index file in a repository's git folder".into());
            }
        }
        out.push((key.clone(), value.to_owned()));
    }
    Ok(out)
}

fn has_symlink_component_inside(canon_base: &Path, target: &Path) -> bool {
    let Ok(rel) = target.strip_prefix(canon_base) else {
        return true;
    };
    let mut cur = canon_base.to_path_buf();
    for component in rel.components() {
        let Component::Normal(part) = component else {
            return true;
        };
        cur.push(part);
        if let Ok(meta) = std::fs::symlink_metadata(&cur)
            && meta.file_type().is_symlink()
        {
            return true;
        }
    }
    false
}

fn git_index_path(value: &str) -> bool {
    if value.is_empty() || value.ends_with('/') || value.ends_with('\\') {
        return false;
    }
    let path = Path::new(value);
    if !path.is_absolute()
        || value.split(std::path::is_separator).any(|part| part == ".")
        || !path
            .components()
            .all(|c| !matches!(c, Component::ParentDir | Component::CurDir))
    {
        return false;
    }
    if !path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.ends_with(".index") && n.len() > ".index".len())
    {
        return false;
    }
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() || !meta.is_file() {
            return false;
        }
    }
    let Some(parent) = path.parent() else {
        return false;
    };
    let Ok(parent_meta) = std::fs::symlink_metadata(parent) else {
        return false;
    };
    if parent_meta.file_type().is_symlink() || !parent_meta.is_dir() {
        return false;
    }
    let head = parent.join("HEAD");
    let Ok(head_meta) = std::fs::symlink_metadata(&head) else {
        return false;
    };
    if head_meta.file_type().is_symlink() || !head_meta.is_file() {
        return false;
    }
    canonicalize_allowing_missing_tail(path).is_some()
}

fn git_pointer(path: &Path) -> Option<String> {
    const LIMIT: u64 = 4096;
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() > LIMIT {
        return None;
    }
    let mut text = String::new();
    std::fs::File::open(path).ok()?.take(LIMIT + 1).read_to_string(&mut text).ok()?;
    if text.len() > LIMIT as usize || text.lines().count() != 1 || text.trim().is_empty() {
        return None;
    }
    Some(text)
}

fn enclosing_git_dir(base: &Path) -> Option<PathBuf> {
    for dir in base.ancestors() {
        let dot_git = dir.join(".git");
        // Only an absent marker allows lookup to continue into a parent repository.
        let meta = match dot_git.symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            result => result.ok()?,
        };
        let git_dir = if meta.is_dir() {
            dot_git.canonicalize().ok()?
        } else if meta.is_file() {
            let pointer = git_pointer(&dot_git)?;
            let target = pointer.strip_prefix("gitdir:")?.trim();
            if target.is_empty() {
                return None;
            }
            // Strip trailing separators before checking the directory for symlinks.
            let target: PathBuf = dir.join(target).components().collect();
            if !target.symlink_metadata().ok()?.is_dir() {
                return None;
            }
            let git_dir = target.canonicalize().ok()?;
            // A worktree cannot grant itself access to another repository's index.
            let back = git_pointer(&git_dir.join("gitdir"))?;
            if git_dir.join(back.trim()).canonicalize().ok()? != dot_git.canonicalize().ok()? {
                return None;
            }
            git_dir
        } else {
            return None;
        };
        return git_dir.join("HEAD").symlink_metadata().ok()?.is_file().then_some(git_dir);
    }
    None
}

fn git_metadata_root(git_dir: &Path) -> PathBuf {
    if let Some(commondir) = git_pointer(&git_dir.join("commondir"))
        && let Ok(common) = git_dir.join(commondir.trim()).canonicalize()
        && path_starts_with_for(git_dir, &common, cfg!(windows))
    {
        return common;
    }
    for ancestor in git_dir.ancestors().skip(1) {
        if ancestor
            .join("HEAD")
            .symlink_metadata()
            .is_ok_and(|m| m.is_file())
            && path_starts_with_for(git_dir, &ancestor.join("worktrees"), cfg!(windows))
        {
            return ancestor.to_path_buf();
        }
    }
    git_dir.to_path_buf()
}

fn has_symlink_at_or_inside_git_root(git_dir: &Path, raw_target: &Path) -> bool {
    if raw_target
        .symlink_metadata()
        .is_ok_and(|m| m.file_type().is_symlink())
    {
        return true;
    }
    let Some(raw_parent) = raw_target.parent() else {
        return true;
    };
    let git_root = git_metadata_root(git_dir);
    let mut cur = PathBuf::new();
    for component in raw_parent.components() {
        cur.push(component.as_os_str());
        if matches!(component, Component::Prefix(_) | Component::RootDir) {
            continue;
        }
        if !matches!(component, Component::Normal(_)) {
            return true;
        }
        let Ok(meta) = std::fs::symlink_metadata(&cur) else {
            return true;
        };
        if meta.file_type().is_symlink() {
            let Ok(resolved) = std::fs::canonicalize(&cur) else {
                return true;
            };
            let strictly_above_git_root =
                path_starts_with_for(&git_root, &resolved, cfg!(windows))
                    && !path_starts_with_for(&resolved, &git_root, cfg!(windows));
            if !strictly_above_git_root {
                return true;
            }
        }
    }
    false
}

fn git_index_path_in(value: &str, cwd: Option<&Path>) -> bool {
    if !git_index_path(value) {
        return false;
    }
    let Some(base) = cwd else {
        return false;
    };
    let Ok(canon_base) = std::fs::canonicalize(base) else {
        return false;
    };
    let Some(canon_target) = canonicalize_allowing_missing_tail(Path::new(value)) else {
        return false;
    };
    let raw_target = Path::new(value);
    if raw_target.starts_with(base) && has_symlink_component_inside(base, raw_target) {
        return false;
    }
    if raw_target.starts_with(&canon_base) && has_symlink_component_inside(&canon_base, raw_target) {
        return false;
    }
    if path_starts_with_for(&canon_target, &canon_base, cfg!(windows)) {
        return !has_symlink_component_inside(&canon_base, &canon_target);
    }
    enclosing_git_dir(&canon_base).is_some_and(|git_dir| {
        canon_target.parent() == Some(git_dir.as_path())
            && raw_target
                .parent()
                .and_then(|parent| std::fs::canonicalize(parent).ok())
                .as_deref()
                == Some(git_dir.as_path())
            && !has_symlink_at_or_inside_git_root(&git_dir, raw_target)
            && !has_symlink_component_inside(&git_dir, &canon_target)
    })
}

pub const GIT_HARDENED: &[(&str, &str)] = &[
    ("core.fsmonitor", "false"),
    ("protocol.ext.allow", "never"),
    ("protocol.fd.allow", "never"),
    ("core.pager", "cat"),
    ("core.sshCommand", "/bin/false"),
    ("core.askPass", ""),
    ("core.editor", "true"),
    ("sequence.editor", "true"),
    ("credential.helper", ""),
    ("diff.external", ""),
    ("core.gitProxy", ""),
    ("gpg.program", ""),
    ("gpg.ssh.program", ""),
    ("gpg.openpgp.program", ""),
    ("gpg.x509.program", ""),
    ("core.alternateRefsCommand", ""),
    ("core.attributesFile", "/dev/null"),
    ("uploadpack.packObjectsHook", ""),
];

pub const GIT_NO_HOOKS: (&str, &str) = ("core.hooksPath", "/dev/null");

pub const GIT_HOOKED: &[&str] =
    &["commit", "merge", "pull", "push", "rebase", "cherry-pick", "revert", "am", "switch", "checkout"];

const GIT_SCRUBBED_ENV: &[&str] = &[
    "GIT_SSH_COMMAND",
    "GIT_SSH",
    "GIT_EXTERNAL_DIFF",
    "GIT_ASKPASS",
    "SSH_ASKPASS",
    "SSH_ASKPASS_REQUIRE",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
    "GIT_PROXY_COMMAND",
    "GIT_EXEC_PATH",
    "GIT_TEMPLATE_DIR",
    "GIT_CONFIG",
    "GIT_EDITOR",
    "GIT_SEQUENCE_EDITOR",
    "GIT_PAGER",
    "PAGER",
    "EDITOR",
    "VISUAL",
    "BROWSER",
    "GH_BROWSER",
    "GH_PAGER",
    "GH_EDITOR",
];

fn scrub_git_env(command: &mut Command) {
    for key in GIT_SCRUBBED_ENV {
        command.env_remove(key);
    }
    for (key, _) in std::env::vars_os() {
        if let Some(name) = key.to_str()
            && (name.starts_with("GIT_CONFIG_KEY_") || name.starts_with("GIT_CONFIG_VALUE_"))
        {
            command.env_remove(&key);
        }
    }
}

fn git_env(hooks: bool, extra_overrides: &[(String, String)]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut config: Vec<(String, String)> = GIT_HARDENED
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .chain((!hooks).then(|| (GIT_NO_HOOKS.0.to_owned(), GIT_NO_HOOKS.1.to_owned())))
        .collect();
    config.extend(extra_overrides.iter().cloned());
    for (i, (key, value)) in config.iter().enumerate() {
        out.push((format!("GIT_CONFIG_KEY_{i}"), key.clone()));
        out.push((format!("GIT_CONFIG_VALUE_{i}"), value.clone()));
    }
    out.push(("GIT_CONFIG_COUNT".into(), config.len().to_string()));
    for (key, value) in [
        ("GIT_CONFIG_NOSYSTEM", "1"),
        ("GIT_TERMINAL_PROMPT", "0"),
        ("GIT_PAGER", "cat"),
        ("PAGER", "cat"),
        ("GIT_EDITOR", "true"),
        ("GIT_SEQUENCE_EDITOR", "true"),
        ("GH_PAGER", "cat"),
        ("GH_BROWSER", "/bin/false"),
    ] {
        out.push((key.into(), value.into()));
    }
    out
}

struct GitConfigInspection {
    overrides: Vec<(String, String)>,
    unsafe_remote_keys: Vec<String>,
}

fn git_prefix_dir_args(args: &[String]) -> Vec<String> {
    let mut prefix = Vec::new();
    let mut i = 0;
    while let Some(arg) = args.get(i) {
        let s = arg.as_str();
        if !s.starts_with('-') {
            break;
        }
        i += 1;
        let (flag, attached) = match s.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f, Some(v)),
            _ => (s, None),
        };
        match flag {
            "-C" | "--git-dir" | "--work-tree" => {
                prefix.push(s.to_owned());
                if attached.is_none()
                    && let Some(val) = args.get(i)
                {
                    prefix.push(val.clone());
                    i += 1;
                }
            }
            "--namespace" | "-c" => {
                if attached.is_none() {
                    i += 1;
                }
            }
            _ => {}
        }
    }
    prefix
}

fn inspect_git_config(
    git_bin: &Path,
    prefix_args: &[String],
    cwd: Option<&Path>,
    path: &str,
) -> GitConfigInspection {
    let mut out = GitConfigInspection {
        overrides: Vec::new(),
        unsafe_remote_keys: Vec::new(),
    };
    let mut cmd = Command::new(git_bin);
    scrub_git_env(&mut cmd);
    cmd.args(prefix_args)
        .args(["config", "--list", "--null"])
        .env("PATH", path)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_COUNT", "2")
        .env("GIT_CONFIG_KEY_0", "core.fsmonitor")
        .env("GIT_CONFIG_VALUE_0", "false")
        .env("GIT_CONFIG_KEY_1", "core.hooksPath")
        .env("GIT_CONFIG_VALUE_1", "/dev/null")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    let Ok(output) = cmd.output() else {
        return out;
    };
    if !output.status.success() {
        return out;
    }
    let mut seen_overrides = std::collections::HashSet::new();
    let mut push_override = |k: String, v: &str| {
        if seen_overrides.insert(k.clone()) {
            out.overrides.push((k, v.to_owned()));
        }
    };
    for entry in output.stdout.split(|&b| b == 0) {
        if entry.is_empty() {
            continue;
        }
        let Ok(text) = std::str::from_utf8(entry) else {
            continue;
        };
        let (key, value) = match text.split_once('\n') {
            Some((k, v)) => (k, v),
            None => (text, ""),
        };
        let Some((section, rest)) = key.split_once('.') else {
            continue;
        };
        let (subsection, var) = match rest.rsplit_once('.') {
            Some((sub, var)) => (Some(sub), var),
            None => (None, rest),
        };
        match (section, subsection, var) {
            ("filter", Some(sub), "clean" | "smudge" | "process") => {
                push_override(key.to_owned(), "");
                push_override(format!("filter.{sub}.required"), "false");
            }
            ("diff", Some(_), "command" | "textconv") => {
                push_override(key.to_owned(), "");
            }
            ("merge", Some(_), "driver") => {
                push_override(key.to_owned(), "");
            }
            ("credential", Some(_), "helper") => {
                push_override(key.to_owned(), "");
            }
            ("gpg", Some(_), "program") => {
                push_override(key.to_owned(), "");
            }
            ("difftool" | "mergetool" | "browser" | "man" | "sendemail", _, "cmd" | "path" | "command") => {
                push_override(key.to_owned(), "");
            }
            ("pager", None, _) => {
                push_override(key.to_owned(), "false");
            }
            ("remote", Some(_), "uploadpack") => {
                let trimmed = value.trim();
                if !trimmed.is_empty() && trimmed != "git-upload-pack" {
                    out.unsafe_remote_keys.push(key.to_owned());
                }
            }
            ("remote", Some(_), "receivepack") => {
                let trimmed = value.trim();
                if !trimmed.is_empty() && trimmed != "git-receive-pack" {
                    out.unsafe_remote_keys.push(key.to_owned());
                }
            }
            ("remote", Some(_), "proxy") => {
                if !value.trim().is_empty() {
                    out.unsafe_remote_keys.push(key.to_owned());
                }
            }
            _ => {}
        }
    }
    out
}

const GIT_COMMANDS: &[&str] = &[
    "add", "am", "annotate", "apply", "bisect", "blame", "branch", "cat-file", "check-attr", "check-ignore",
    "check-mailmap", "check-ref-format", "checkout", "cherry", "cherry-pick", "clean", "clone", "commit",
    "commit-graph", "commit-tree", "config", "count-objects", "describe", "diff", "diff-files", "diff-index",
    "diff-tree", "fetch", "for-each-ref", "format-patch", "fsck", "gc", "grep", "hash-object", "init",
    "interpret-trailers", "log", "ls-files", "ls-remote", "ls-tree", "merge", "merge-base", "merge-file",
    "merge-tree", "mktag", "mktree", "mv", "name-rev", "notes", "prune", "pull", "push", "range-diff",
    "read-tree", "rebase", "reflog", "remote", "repack", "replace", "rerere", "reset", "restore", "rev-list",
    "rev-parse", "revert", "rm", "shortlog", "show", "show-branch", "show-ref", "sparse-checkout", "stash",
    "status", "stripspace", "submodule", "switch", "symbolic-ref", "tag", "update-index", "update-ref", "var",
    "verify-commit", "verify-pack", "verify-tag", "version", "whatchanged", "worktree", "write-tree",
];

const GIT_REFUSED_LONG: &[&str] = &[
    "upload-pack",
    "receive-pack",
    "exec",
    "output",
    "output-directory",
    "config",
    "config-env",
    "template",
    "separate-git-dir",
    "extcmd",
    "open-files-in-pager",
    "exec-path",
    "export-marks",
    "import-marks",
    "unsafe-paths",
    "build-fake-ancestor",
];

fn git_refused_short(command: &str) -> &'static [char] {
    match command {
        "clone" => &['c', 'u'],
        "ls-remote" => &['u'],
        "format-patch" => &['o'],
        "grep" => &['O'],
        "rebase" => &['x'],
        _ => &[],
    }
}

fn git_safe_config(key: &str, value: &str) -> bool {
    let key = key.to_ascii_lowercase();
    if value.contains(['\n', '\0']) {
        return false;
    }
    match key.as_str() {
        "core.quotepath" | "core.abbrev" | "core.autocrlf" | "core.safecrlf" | "core.longpaths" | "color.ui"
        | "column.ui" | "i18n.logoutputencoding" | "i18n.commitencoding" | "log.showsignature" | "log.decorate"
        | "diff.renames" | "diff.noprefix" | "diff.mnemonicprefix" | "diff.relative" | "status.showuntrackedfiles"
        | "status.renames" | "user.name" | "user.email" | "commit.gpgsign" | "tag.gpgsign" | "init.defaultbranch"
        | "merge.conflictstyle" | "pull.rebase" | "pull.ff" | "rebase.autostash" | "fetch.prune" | "gc.auto"
        | "maintenance.auto" | "advice.detachedhead" => true,
        "core.pager" => value == "cat",
        "core.fsmonitor" => value == "false",
        "core.hookspath" => value == "/dev/null",
        "protocol.ext.allow" => value == "never",
        _ => key.starts_with("color.") || key.starts_with("advice."),
    }
}

fn resolved(base: Option<&Path>, path: &str) -> Option<PathBuf> {
    let joined = match base {
        _ if Path::new(path).is_absolute() => PathBuf::from(path),
        Some(base) => base.join(path),
        None => return None,
    };
    let mut out: Vec<Component> = Vec::new();
    for c in joined.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if !matches!(out.last(), Some(Component::Normal(_))) {
                    return None;
                }
                out.pop();
            }
            c => out.push(c),
        }
    }
    Some(out.iter().collect())
}

fn has_parent_dir(path: &Path, windows: bool) -> bool {
    if windows {
        let s = path.to_string_lossy().replace('/', "\\");
        s.split('\\').any(|part| part == "..")
    } else {
        path.components().any(|c| matches!(c, Component::ParentDir))
    }
}

fn strip_trailing_seps_and_curdir(path: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::ParentDir => return None,
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

fn canonicalize_allowing_missing_tail(path: &Path) -> Option<PathBuf> {
    let normalized = strip_trailing_seps_and_curdir(path)?;
    if let Ok(canon) = std::fs::canonicalize(&normalized) {
        return Some(canon);
    }
    if normalized
        .symlink_metadata()
        .is_ok_and(|m| m.file_type().is_symlink())
    {
        return None;
    }
    let mut tail = Vec::new();
    let mut cur = normalized.as_path();
    loop {
        let file_name = cur.file_name()?;
        if file_name == ".." {
            return None;
        }
        if file_name != "." {
            tail.push(file_name.to_os_string());
        }
        cur = cur.parent()?;
        if let Ok(mut canon) = std::fs::canonicalize(cur) {
            for part in tail.into_iter().rev() {
                canon.push(part);
            }
            return Some(canon);
        }
        if cur
            .symlink_metadata()
            .is_ok_and(|m| m.file_type().is_symlink())
        {
            return None;
        }
    }
}

pub fn path_starts_with(child: &Path, base: &Path) -> bool {
    if has_parent_dir(child, cfg!(windows)) || has_parent_dir(base, cfg!(windows)) {
        return false;
    }
    let canon_base = canonicalize_allowing_missing_tail(base);
    let canon_child = canonicalize_allowing_missing_tail(child);
    match (canon_child, canon_base) {
        (Some(c), Some(b)) => path_starts_with_for(&c, &b, cfg!(windows)),
        (None, Some(_)) => false,
        _ => path_starts_with_for(child, base, cfg!(windows)),
    }
}

fn inside(cwd: &Path, path: &str) -> bool {
    inside_for(cwd, path, cfg!(windows))
}

fn inside_for(cwd: &Path, path: &str, windows: bool) -> bool {
    if let Ok(canon_cwd) = std::fs::canonicalize(cwd) {
        let joined = if Path::new(path).is_absolute() {
            PathBuf::from(path)
        } else {
            canon_cwd.join(path)
        };
        let Some(canon_target) = canonicalize_allowing_missing_tail(&joined) else {
            return false;
        };
        return path_starts_with_for(&canon_target, &canon_cwd, windows);
    }
    if has_parent_dir(cwd, windows) {
        return false;
    }
    resolved(Some(cwd), path).is_some_and(|p| path_starts_with_for(&p, cwd, windows))
}

fn path_starts_with_for(child: &Path, base: &Path, windows: bool) -> bool {
    if has_parent_dir(child, windows) || has_parent_dir(base, windows) {
        return false;
    }
    if !windows {
        return child.starts_with(base);
    }
    let strip_verbatim = |p: &Path| -> String {
        let s = p.to_string_lossy().replace('/', "\\");
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{rest}")
        } else if let Some(rest) = s.strip_prefix(r"\\?\") {
            rest.to_owned()
        } else {
            s
        }
    };
    let normalize = |p: &Path| -> Vec<String> {
        strip_verbatim(p)
            .split('\\')
            .filter(|part| !part.is_empty())
            .map(|part| part.to_ascii_lowercase())
            .collect()
    };
    let child = normalize(child);
    let base = normalize(base);
    child.len() >= base.len() && child[..base.len()] == base[..]
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GitRun {
    pub command: Option<String>,
    pub dir: Option<PathBuf>,
    pub elsewhere: bool,
}

impl GitRun {
    pub fn hooks(&self, trusted: &dyn Fn(&Path) -> bool) -> bool {
        !self.elsewhere
            && self.command.as_deref().is_some_and(|c| GIT_HOOKED.contains(&c))
            && self.dir.as_deref().is_some_and(trusted)
    }
}

fn resolve_dir(base: Option<&Path>, dir: &str) -> Option<PathBuf> {
    if let Some(base) = base
        && let Ok(canon_base) = std::fs::canonicalize(base)
    {
        let joined = if Path::new(dir).is_absolute() {
            PathBuf::from(dir)
        } else {
            canon_base.join(dir)
        };
        return canonicalize_allowing_missing_tail(&joined);
    }
    let lexical = resolved(base, dir)?;
    if lexical.is_absolute()
        && let Some(canon) = canonicalize_allowing_missing_tail(&lexical)
    {
        return Some(canon);
    }
    Some(lexical)
}

pub fn git_args(args: &[String], cwd: Option<&Path>) -> Result<GitRun, String> {
    let mut run = GitRun {
        dir: cwd.map(|p| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())),
        ..GitRun::default()
    };
    let refuse = |why: String| Err(format!("Cielon doesn't run git that way: {why}"));
    let check_dir = |flag: &str, dir: &str| -> Result<(), String> {
        match cwd {
            Some(cwd) if !inside(cwd, dir) => Err(format!(
                "Cielon doesn't run git that way: {flag} {dir} is outside the run's folder ({})",
                cwd.display()
            )),
            None if !Path::new(dir).is_absolute() => {
                Err(format!("Cielon doesn't run git that way: {flag} {dir} needs a whole path, or the run a cwd"))
            }
            _ => Ok(()),
        }
    };
    let mut i = 0;
    let command = loop {
        let Some(arg) = args.get(i) else {
            return Ok(run);
        };
        i += 1;
        let arg = arg.as_str();
        if !arg.starts_with('-') {
            break arg;
        }
        let (flag, attached) = match arg.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f, Some(v)),
            _ => (arg, None),
        };
        match flag {
            "--version" | "--no-pager" | "-P" | "--no-replace-objects" | "--no-optional-locks" | "--literal-pathspecs"
            | "--glob-pathspecs" | "--noglob-pathspecs" | "--icase-pathspecs" | "--no-advice" | "--no-lazy-fetch"
            | "--bare"
                if attached.is_none() => {}
            "-C" | "--git-dir" | "--work-tree" => {
                let value = match attached {
                    Some(v) => v,
                    None => {
                        i += 1;
                        match args.get(i - 1) {
                            Some(v) => v.as_str(),
                            None => return refuse(format!("{flag} needs a folder")),
                        }
                    }
                };
                if flag == "-C" {
                    if cwd.is_none() && run.dir.is_none() && !Path::new(value).is_absolute() {
                        return refuse(format!("{flag} {value} needs a whole path, or the run a cwd"));
                    }
                    let Some(next) = resolve_dir(run.dir.as_deref(), value) else {
                        return refuse(format!("{flag} {value} is outside the run's folder"));
                    };
                    if let Some(cwd) = cwd
                        && !path_starts_with(&next, cwd)
                    {
                        return Err(format!(
                            "Cielon doesn't run git that way: {flag} {value} is outside the run's folder ({})",
                            cwd.display()
                        ));
                    }
                    run.dir = Some(next);
                } else {
                    check_dir(flag, value)?;
                    run.elsewhere = true;
                }
            }
            "--namespace" => {
                if attached.is_none() {
                    i += 1;
                }
            }
            "-c" => {
                let Some(pair) = args.get(i) else {
                    return refuse("-c needs a key=value".into());
                };
                i += 1;
                let (key, value) = pair.split_once('=').unwrap_or((pair.as_str(), "true"));
                if !git_safe_config(key, value) {
                    return refuse(format!("-c {key} could change what git runs; a plugin sets only how it prints"));
                }
            }
            _ => return refuse(format!("{arg} isn't an option a plugin may give git")),
        }
    };
    if !GIT_COMMANDS.contains(&command) {
        return refuse(format!("\"{command}\" isn't one of git's own commands a plugin may run"));
    }
    run.command = Some(command.to_owned());
    let shorts = git_refused_short(command);
    let rest = &args[i..];
    let mut words: Vec<&str> = Vec::new();
    let mut j = 0;
    while j < rest.len() {
        let arg = rest[j].as_str();
        j += 1;
        if arg == "--" || arg == "--end-of-options" {
            break;
        }
        if let Some(long) = arg.strip_prefix("--") {
            let (name, value) = match long.split_once('=') {
                Some((n, v)) => (n, Some(v)),
                None => (long, None),
            };
            if let Some(refused) = GIT_REFUSED_LONG.iter().find(|r| !name.is_empty() && r.starts_with(name)) {
                return refuse(format!("--{refused} runs a program or writes outside the repository"));
            }
            if name.len() >= 2 && "index-output".starts_with(name) {
                let value = match value {
                    Some(v) => Some(v),
                    None => {
                        j += 1;
                        rest.get(j - 1).map(String::as_str)
                    }
                };
                let index_base = run.dir.as_deref().or(cwd);
                if !value.is_some_and(|v| git_index_path_in(v, index_base)) {
                    return refuse("--index-output is a .index file in a repository's git folder".into());
                }
            }
            continue;
        }
        if let Some(cluster) = arg.strip_prefix('-').filter(|c| !c.is_empty()) {
            if let Some(c) = cluster.chars().find(|c| shorts.contains(c)) {
                return refuse(format!("git {command} -{c} runs a program or writes outside the repository"));
            }
            continue;
        }
        words.push(arg);
    }
    match command {
        "bisect" => {
            validate_git_bisect(rest)?;
            Ok(run)
        }
        "submodule" => {
            if words.contains(&"foreach") || submodule_subcommand(rest) == Some("foreach") {
                return Err("Cielon doesn't run git that way: git submodule foreach runs a program".into());
            }
            Ok(run)
        }
        "merge-file" => {
            validate_git_merge_file(rest)?;
            Ok(run)
        }
        "config" => {
            validate_git_config(rest, run.dir.as_deref())?;
            Ok(run)
        }
        _ => Ok(run),
    }
}

fn submodule_subcommand(rest: &[String]) -> Option<&str> {
    let mut k = 0;
    while k < rest.len() {
        let arg = rest[k].as_str();
        k += 1;
        if arg == "--" || arg == "--end-of-options" {
            return rest.get(k).map(String::as_str);
        }
        if arg == "--cached" || arg == "-q" || arg == "--quiet" {
            continue;
        }
        if arg.starts_with('-') {
            continue;
        }
        return Some(arg);
    }
    None
}

fn validate_git_bisect(rest: &[String]) -> Result<(), String> {
    let refuse = |why: &str| Err(format!("Cielon doesn't run git that way: {why}"));
    let mut k = 0;
    let subcommand = loop {
        let Some(arg) = rest.get(k).map(String::as_str) else {
            return Ok(());
        };
        k += 1;
        if arg == "--" || arg == "--end-of-options" {
            break rest.get(k).map(String::as_str);
        }
        if let Some(long) = arg.strip_prefix("--") {
            let (name, attached) = match long.split_once('=') {
                Some((n, v)) => (n, Some(v)),
                None => (long, None),
            };
            match name {
                "no-checkout" | "first-parent" | "help" if attached.is_none() => {}
                n if n.starts_with("term-") => {
                    if attached.is_none() {
                        if k >= rest.len() {
                            return refuse("git bisect term option is missing its value");
                        }
                        k += 1;
                    }
                }
                _ => return refuse("that option cannot precede a git bisect subcommand"),
            }
            continue;
        }
        if arg.starts_with('-') {
            return refuse("that option cannot precede a git bisect subcommand");
        }
        break Some(arg);
    };
    match subcommand {
        None => Ok(()),
        Some("run") => refuse("git bisect run runs a program"),
        Some("visualize" | "view") => refuse("git bisect visualize runs an external program"),
        Some("replay") => refuse("git bisect replay reads an arbitrary file"),
        Some("start" | "bad" | "new" | "good" | "old" | "terms" | "skip" | "next" | "reset" | "log" | "help") => {
            Ok(())
        }
        Some(_) => refuse("that isn't an allowed git bisect subcommand"),
    }
}

fn validate_git_merge_file(rest: &[String]) -> Result<(), String> {
    let mut has_stdout = false;
    let mut k = 0;
    while k < rest.len() {
        let arg = rest[k].as_str();
        k += 1;
        if arg == "--" || arg == "--end-of-options" {
            break;
        }
        if matches!(arg, "-L" | "--marker-size" | "--diff-algorithm") {
            k += 1;
            continue;
        }
        if arg.starts_with("-L") {
            continue;
        }
        if arg == "--stdout" {
            has_stdout = true;
            continue;
        }
        if let Some(cluster) = arg.strip_prefix('-').filter(|c| !c.is_empty() && !c.starts_with('-')) {
            for ch in cluster.chars() {
                if ch == 'L' {
                    break;
                }
                if ch == 'p' {
                    has_stdout = true;
                }
            }
        }
    }
    if has_stdout {
        Ok(())
    } else {
        Err("Cielon doesn't run git that way: git merge-file must write to stdout (-p / --stdout), never overwrite files in place".into())
    }
}

fn validate_git_config(rest: &[String], cwd: Option<&Path>) -> Result<(), String> {
    let refuse = |why: &str| Err(format!("Cielon doesn't run git that way: {why}"));
    let mut mode: Option<&str> = None;
    let mut subcommand = false;
    let mut k = 0;
    if let Some(first) = rest.first().map(String::as_str)
        && matches!(first, "get" | "list")
    {
        mode = Some(first);
        subcommand = true;
        k = 1;
    }
    let mut positionals: Vec<&str> = Vec::new();
    let mut options_ended = false;
    while k < rest.len() {
        let arg = rest[k].as_str();
        k += 1;
        if options_ended {
            positionals.push(arg);
            continue;
        }
        if arg == "--" || arg == "--end-of-options" {
            options_ended = true;
            continue;
        }
        if let Some(long) = arg.strip_prefix("--") {
            let (name, attached) = match long.split_once('=') {
                Some((n, v)) => (n, Some(v)),
                None => (long, None),
            };
            match name {
                "get" | "get-all" | "get-regexp" | "list" if !subcommand && attached.is_none() => {
                    if mode.is_some() {
                        return refuse("a plugin reads git's config with one read mode at a time");
                    }
                    mode = Some(arg);
                }
                "local" | "global" | "system" | "worktree" | "includes" | "no-includes"
                | "show-origin" | "show-scope" | "null" | "name-only" | "bool" | "int"
                | "bool-or-int" | "path" | "expiry-date" | "fixed-value" | "all" | "regexp"
                | "show-names" | "no-type"
                    if attached.is_none() => {}
                "type" | "default" | "value" | "url" => {
                    if attached.is_none() {
                        if k >= rest.len() {
                            return refuse("git config option is missing its value");
                        }
                        k += 1;
                    }
                }
                "file" => {
                    let path = match attached {
                        Some(v) => v,
                        None => {
                            let Some(v) = rest.get(k).map(String::as_str) else {
                                return refuse("git config --file needs a path");
                            };
                            k += 1;
                            v
                        }
                    };
                    if !cwd.is_some_and(|base| inside(base, path)) {
                        return refuse("git config --file must stay inside the run's folder");
                    }
                }
                _ => return refuse("a plugin reads git's config, never writes it"),
            }
            continue;
        }
        if let Some(cluster) = arg.strip_prefix('-').filter(|c| !c.is_empty()) {
            for (idx, ch) in cluster.char_indices() {
                match ch {
                    'l' if !subcommand => {
                        if mode.is_some() {
                            return refuse("a plugin reads git's config with one read mode at a time");
                        }
                        mode = Some("-l");
                    }
                    'z' => {}
                    'f' => {
                        let rest_of_arg = &cluster[idx + ch.len_utf8()..];
                        let path = if !rest_of_arg.is_empty() {
                            rest_of_arg
                        } else {
                            let Some(v) = rest.get(k).map(String::as_str) else {
                                return refuse("git config -f needs a path");
                            };
                            k += 1;
                            v
                        };
                        if !cwd.is_some_and(|base| inside(base, path)) {
                            return refuse("git config -f must stay inside the run's folder");
                        }
                        break;
                    }
                    _ => return refuse("a plugin reads git's config, never writes it"),
                }
            }
            continue;
        }
        positionals.push(arg);
    }
    match mode {
        Some("--list" | "-l" | "list") if positionals.is_empty() => Ok(()),
        Some("--get" | "--get-all" | "--get-regexp") if (1..=2).contains(&positionals.len()) => Ok(()),
        Some("get") if positionals.len() == 1 => Ok(()),
        _ => refuse("a plugin reads git's config, never writes it"),
    }
}

const GH_COMMANDS: &[&str] = &[
    "api", "attestation", "auth", "cache", "completion", "config", "gist", "gpg-key", "issue", "label",
    "org", "pr", "project", "release", "repo", "ruleset", "run", "search", "secret", "ssh-key", "status",
    "variable", "version", "workflow",
];

pub fn gh_args(args: &[String]) -> Result<(), String> {
    gh_args_in(args, None)
}

fn gh_subcommand(rest: &[String]) -> Option<&str> {
    let mut k = 0;
    while k < rest.len() {
        let arg = rest[k].as_str();
        k += 1;
        if arg == "--" {
            return None;
        }
        if let Some(long) = arg.strip_prefix("--") {
            let (name, attached) = match long.split_once('=') {
                Some((n, v)) => (n, Some(v)),
                None => (long, None),
            };
            if attached.is_none() && matches!(name, "repo" | "hostname" | "host") {
                k += 1;
            }
            continue;
        }
        if let Some(cluster) = arg.strip_prefix('-').filter(|c| !c.is_empty()) {
            if matches!(cluster, "R" | "h") {
                k += 1;
            }
            continue;
        }
        return Some(arg);
    }
    None
}

fn gh_args_in(args: &[String], cwd: Option<&Path>) -> Result<(), String> {
    let refuse = |why: &str| Err(format!("Cielon doesn't run gh that way: {why}"));
    let Some(first) = args.first().map(String::as_str) else {
        return Ok(());
    };
    if first.starts_with('-') {
        if args.len() == 1 && matches!(first, "--version" | "--help") {
            return Ok(());
        }
        return refuse("gh's command comes first");
    }
    let command = first;
    match command {
        "alias" | "extension" | "extensions" | "ext" => return refuse("aliases and extensions run programs"),
        "codespace" | "cs" => return refuse("codespace commands run programs here (ssh, cp)"),
        "browse" => return refuse("gh browse launches an external browser"),
        _ if !GH_COMMANDS.contains(&command) => return refuse("that isn't one of gh's own commands"),
        _ => {}
    }
    let rest = &args[1..];
    match command {
        "auth" => validate_gh_auth(rest)?,
        "config" => validate_gh_config(rest)?,
        "api" => validate_gh_api(rest)?,
        "repo" => {
            let sub = gh_subcommand(rest);
            let has_clone_or_fork = matches!(sub, Some("clone" | "fork"))
                || rest
                    .iter()
                    .take_while(|a| a.as_str() != "--")
                    .any(|a| matches!(a.as_str(), "clone" | "fork"));
            if has_clone_or_fork && rest.iter().any(|a| a == "--") {
                return refuse("git's own flags can't be passed through gh");
            }
        }
        "gist" => {
            let sub = gh_subcommand(rest);
            let has_clone = sub == Some("clone")
                || rest
                    .iter()
                    .take_while(|a| a.as_str() != "--")
                    .any(|a| a == "clone");
            if has_clone && rest.iter().any(|a| a == "--") {
                return refuse("git's own flags can't be passed through gh");
            }
        }
        "release" | "run" => {
            let sub = gh_subcommand(rest);
            let is_download = sub == Some("download")
                || rest
                    .iter()
                    .take_while(|a| a.as_str() != "--")
                    .any(|a| a == "download");
            if is_download {
                validate_gh_download(args, cwd)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn validate_gh_auth(rest: &[String]) -> Result<(), String> {
    let refuse = |why: &str| Err(format!("Cielon doesn't run gh that way: {why}"));
    if rest.first().map(String::as_str) != Some("status") {
        return refuse("a plugin may ask gh auth status, nothing else of gh auth");
    }
    let mut k = 1;
    while k < rest.len() {
        let arg = rest[k].as_str();
        k += 1;
        if arg == "--" {
            return refuse("gh auth status takes no positional arguments");
        }
        if let Some(long) = arg.strip_prefix("--") {
            let (name, attached) = match long.split_once('=') {
                Some((n, v)) => (n, Some(v)),
                None => (long, None),
            };
            if name == "show-token" || (!name.is_empty() && "show-token".starts_with(name)) {
                return refuse("gh's token is never shown to a plugin");
            }
            match name {
                "hostname" | "json" | "jq" => {
                    if attached.is_none() {
                        if k >= rest.len() {
                            return refuse("gh auth status option is missing its value");
                        }
                        k += 1;
                    }
                }
                "active" | "help" if attached.is_none() => {}
                _ => return refuse("that flag isn't allowed on gh auth status"),
            }
            continue;
        }
        if let Some(cluster) = arg.strip_prefix('-').filter(|c| !c.is_empty()) {
            if cluster.contains('t') {
                return refuse("gh's token is never shown to a plugin");
            }
            for (idx, ch) in cluster.char_indices() {
                match ch {
                    'h' | 'q' => {
                        let tail = &cluster[idx + ch.len_utf8()..];
                        if tail.is_empty() {
                            if k >= rest.len() {
                                return refuse("gh auth status option is missing its value");
                            }
                            k += 1;
                        }
                        break;
                    }
                    'a' => {}
                    _ => return refuse("that flag isn't allowed on gh auth status"),
                }
            }
            continue;
        }
        return refuse("gh auth status takes no positional arguments");
    }
    Ok(())
}

fn validate_gh_config(rest: &[String]) -> Result<(), String> {
    let refuse = |why: &str| Err(format!("Cielon doesn't run gh that way: {why}"));
    let Some(sub @ ("get" | "list")) = rest.first().map(String::as_str) else {
        return refuse("a plugin reads gh's settings (never a token), never changes them");
    };
    let mut positionals = Vec::new();
    let mut k = 1;
    while k < rest.len() {
        let arg = rest[k].as_str();
        k += 1;
        if arg == "--" {
            for pos in &rest[k..] {
                positionals.push(pos.as_str());
            }
            break;
        }
        if let Some(long) = arg.strip_prefix("--") {
            let (name, attached) = match long.split_once('=') {
                Some((n, v)) => (n, Some(v)),
                None => (long, None),
            };
            match name {
                "host" => {
                    if attached.is_none() {
                        if k >= rest.len() {
                            return refuse("gh config --host needs a value");
                        }
                        k += 1;
                    }
                }
                "help" if attached.is_none() => {}
                _ => return refuse("a plugin reads gh's settings (never a token), never changes them"),
            }
            continue;
        }
        if let Some(cluster) = arg.strip_prefix('-').filter(|c| !c.is_empty()) {
            for (idx, ch) in cluster.char_indices() {
                match ch {
                    'h' => {
                        let tail = &cluster[idx + ch.len_utf8()..];
                        if tail.is_empty() {
                            if k >= rest.len() {
                                return refuse("gh config -h needs a value");
                            }
                            k += 1;
                        }
                        break;
                    }
                    _ => return refuse("a plugin reads gh's settings (never a token), never changes them"),
                }
            }
            continue;
        }
        positionals.push(arg);
    }
    if rest.iter().any(|w| w.to_ascii_lowercase().contains("token")) {
        return refuse("a plugin reads gh's settings (never a token), never changes them");
    }
    match sub {
        "list" if positionals.is_empty() => Ok(()),
        "get" if positionals.len() == 1 => Ok(()),
        _ => refuse("a plugin reads gh's settings (never a token), never changes them"),
    }
}

fn validate_gh_api(rest: &[String]) -> Result<(), String> {
    let refuse = |why: &str| Err(format!("Cielon doesn't run gh that way: {why}"));
    let field_reads_file = |val: &str| {
        val.starts_with('@') || val.split_once('=').is_some_and(|(_, v)| v.starts_with('@'))
    };
    let mut k = 0;
    while k < rest.len() {
        let arg = rest[k].as_str();
        k += 1;
        if arg == "--" {
            break;
        }
        if let Some(long) = arg.strip_prefix("--") {
            let (name, attached) = match long.split_once('=') {
                Some((n, v)) => (n, Some(v)),
                None => (long, None),
            };
            match name {
                "input" => {
                    let val = match attached {
                        Some(v) => Some(v),
                        None => {
                            let v = rest.get(k).map(String::as_str);
                            if v.is_some() {
                                k += 1;
                            }
                            v
                        }
                    };
                    if val != Some("-") {
                        return refuse("gh api --input cannot read local files (use '-' for stdin)");
                    }
                }
                "field" => {
                    let val = match attached {
                        Some(v) => Some(v),
                        None => {
                            let v = rest.get(k).map(String::as_str);
                            if v.is_some() {
                                k += 1;
                            }
                            v
                        }
                    };
                    let Some(val) = val else {
                        return refuse("gh api --field needs a value");
                    };
                    if field_reads_file(val) {
                        return refuse("gh api --field cannot read local files (@file)");
                    }
                }
                "method" | "header" | "raw-field" | "jq" | "template" | "preview" | "hostname" | "cache" => {
                    if attached.is_none() && k < rest.len() {
                        k += 1;
                    }
                }
                _ => {}
            }
            continue;
        }
        if let Some(cluster) = arg.strip_prefix('-').filter(|c| !c.is_empty()) {
            for (idx, ch) in cluster.char_indices() {
                match ch {
                    'F' => {
                        let tail = &cluster[idx + ch.len_utf8()..];
                        let val = if !tail.is_empty() {
                            Some(tail)
                        } else {
                            let v = rest.get(k).map(String::as_str);
                            if v.is_some() {
                                k += 1;
                            }
                            v
                        };
                        let Some(val) = val else {
                            return refuse("gh api -F needs a value");
                        };
                        if field_reads_file(val) {
                            return refuse("gh api -F cannot read local files (@file)");
                        }
                        break;
                    }
                    'X' | 'H' | 'f' | 'q' | 't' | 'p' => {
                        let tail = &cluster[idx + ch.len_utf8()..];
                        if tail.is_empty() && k < rest.len() {
                            k += 1;
                        }
                        break;
                    }
                    _ => {}
                }
            }
        }
    }
    Ok(())
}

fn validate_contained_file_args(program: &str, args: &[String], cwd: Option<&Path>) -> Result<(), String> {
    let name = normalized(program);
    let check_path = |path: &str| -> Result<(), String> {
        if path == "-" {
            return Ok(());
        }
        if cwd.is_some_and(|base| inside(base, path)) {
            Ok(())
        } else {
            Err(format!(
                "Cielon doesn't run {name} that way: {path} must stay inside the run's folder"
            ))
        }
    };
    match name.as_str() {
        "cat" => {
            let mut after_sep = false;
            for arg in args {
                if !after_sep && arg == "--" {
                    after_sep = true;
                    continue;
                }
                if !after_sep && arg.starts_with('-') && arg != "-" {
                    continue;
                }
                check_path(arg)?;
            }
        }
        "head" | "tail" => {
            let mut k = 0;
            let mut after_sep = false;
            while k < args.len() {
                let arg = args[k].as_str();
                k += 1;
                if !after_sep && arg == "--" {
                    after_sep = true;
                    continue;
                }
                if !after_sep && arg != "-" {
                    if let Some(long) = arg.strip_prefix("--") {
                        let (flag, attached) = match long.split_once('=') {
                            Some((f, v)) => (f, Some(v)),
                            None => (long, None),
                        };
                        if attached.is_none()
                            && matches!(flag, "lines" | "bytes" | "sleep-interval" | "pid" | "max-unchanged-stats")
                        {
                            k += 1;
                        }
                        continue;
                    }
                    if let Some(cluster) = arg.strip_prefix('-').filter(|c| !c.is_empty()) {
                        if cluster.bytes().all(|b| b.is_ascii_digit()) {
                            continue;
                        }
                        for (idx, ch) in cluster.char_indices() {
                            if matches!(ch, 'n' | 'c' | 's' | 'b') {
                                let tail = &cluster[idx + ch.len_utf8()..];
                                if tail.is_empty() {
                                    k += 1;
                                }
                                break;
                            }
                        }
                        continue;
                    }
                }
                check_path(arg)?;
            }
        }
        "grep" => {
            let mut k = 0;
            let mut after_sep = false;
            let mut has_pattern = false;
            let mut recursive = false;
            let mut positionals: Vec<&str> = Vec::new();
            while k < args.len() {
                let arg = args[k].as_str();
                k += 1;
                if !after_sep && arg == "--" {
                    after_sep = true;
                    continue;
                }
                if !after_sep && arg != "-" {
                    if let Some(long) = arg.strip_prefix("--") {
                        let (flag, attached) = match long.split_once('=') {
                            Some((f, v)) => (f, Some(v)),
                            None => (long, None),
                        };
                        match flag {
                            "dereference-recursive" => {
                                return Err("Cielon doesn't run grep that way: --dereference-recursive follows symlinks".into());
                            }
                            "recursive" => recursive = true,
                            "directories" => {
                                let val = match attached {
                                    Some(v) => Some(v),
                                    None => {
                                        let v = args.get(k).map(String::as_str);
                                        if v.is_some() {
                                            k += 1;
                                        }
                                        v
                                    }
                                };
                                if val == Some("recurse") {
                                    recursive = true;
                                }
                            }
                            "regexp" => {
                                has_pattern = true;
                                if attached.is_none() && k < args.len() {
                                    k += 1;
                                }
                            }
                            "file" => {
                                has_pattern = true;
                                let path = match attached {
                                    Some(v) => v,
                                    None => {
                                        let Some(v) = args.get(k).map(String::as_str) else {
                                            return Err("Cielon doesn't run grep that way: --file needs a path".into());
                                        };
                                        k += 1;
                                        v
                                    }
                                };
                                check_path(path)?;
                            }
                            "exclude-from" => {
                                let path = match attached {
                                    Some(v) => v,
                                    None => {
                                        let Some(v) = args.get(k).map(String::as_str) else {
                                            return Err("Cielon doesn't run grep that way: --exclude-from needs a path".into());
                                        };
                                        k += 1;
                                        v
                                    }
                                };
                                check_path(path)?;
                            }
                            "after-context" | "before-context" | "context" | "max-count" | "label"
                            | "binary-files" | "devices" | "include" | "exclude" | "exclude-dir"
                            | "group-separator" => {
                                if attached.is_none() && k < args.len() {
                                    k += 1;
                                }
                            }
                            _ => {}
                        }
                        continue;
                    }
                    if let Some(cluster) = arg.strip_prefix('-').filter(|c| !c.is_empty()) {
                        for (idx, ch) in cluster.char_indices() {
                            match ch {
                                'R' => {
                                    return Err("Cielon doesn't run grep that way: -R follows symlinks".into());
                                }
                                'r' => recursive = true,
                                'e' => {
                                    has_pattern = true;
                                    let tail = &cluster[idx + ch.len_utf8()..];
                                    if tail.is_empty() && k < args.len() {
                                        k += 1;
                                    }
                                    break;
                                }
                                'f' => {
                                    has_pattern = true;
                                    let tail = &cluster[idx + ch.len_utf8()..];
                                    let path = if !tail.is_empty() {
                                        tail
                                    } else {
                                        let Some(v) = args.get(k).map(String::as_str) else {
                                            return Err("Cielon doesn't run grep that way: -f needs a path".into());
                                        };
                                        k += 1;
                                        v
                                    };
                                    check_path(path)?;
                                    break;
                                }
                                'A' | 'B' | 'C' | 'm' | 'd' | 'D' => {
                                    let tail = &cluster[idx + ch.len_utf8()..];
                                    if tail.is_empty() && k < args.len() {
                                        k += 1;
                                    }
                                    break;
                                }
                                _ => {}
                            }
                        }
                        continue;
                    }
                }
                positionals.push(arg);
            }
            if recursive && cwd.is_none() {
                return Err("Cielon doesn't run grep that way: recursive grep requires a cwd".into());
            }
            let files = if has_pattern {
                &positionals[..]
            } else if positionals.len() > 1 {
                &positionals[1..]
            } else {
                &[]
            };
            for file in files {
                check_path(file)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn validate_gh_download(args: &[String], cwd: Option<&Path>) -> Result<(), String> {
    let refuse = |why: &str| Err(format!("Cielon doesn't run gh that way: {why}"));
    let check_dest = |flag: &str, path: &str, allow_stdout: bool| -> Result<(), String> {
        if allow_stdout && path == "-" {
            return Ok(());
        }
        if path.is_empty() {
            return refuse("download destination is empty");
        }
        if cwd.is_some_and(|base| inside(base, path)) {
            Ok(())
        } else {
            Err(format!(
                "Cielon doesn't run gh that way: {flag} {path} must stay inside the run's folder"
            ))
        }
    };
    let mut k = 0;
    while k < args.len() {
        let arg = args[k].as_str();
        k += 1;
        if arg == "--" {
            break;
        }
        if let Some(long) = arg.strip_prefix("--") {
            let (name, attached) = match long.split_once('=') {
                Some((n, v)) => (n, Some(v)),
                None => (long, None),
            };
            match name {
                "clobber" => {
                    return refuse("gh download cannot overwrite existing files (--clobber)");
                }
                "output" => {
                    let path = match attached {
                        Some(v) => v,
                        None => {
                            let Some(v) = args.get(k).map(String::as_str) else {
                                return refuse("--output needs a path");
                            };
                            k += 1;
                            v
                        }
                    };
                    check_dest("--output", path, true)?;
                }
                "dir" => {
                    let path = match attached {
                        Some(v) => v,
                        None => {
                            let Some(v) = args.get(k).map(String::as_str) else {
                                return refuse("--dir needs a folder");
                            };
                            k += 1;
                            v
                        }
                    };
                    check_dest("--dir", path, false)?;
                }
                _ => {}
            }
            continue;
        }
        if let Some(cluster) = arg.strip_prefix('-').filter(|c| !c.is_empty()) {
            for (idx, ch) in cluster.char_indices() {
                match ch {
                    'O' | 'D' => {
                        let rest_of_arg = &cluster[idx + ch.len_utf8()..];
                        let path = if !rest_of_arg.is_empty() {
                            rest_of_arg
                        } else {
                            let Some(v) = args.get(k).map(String::as_str) else {
                                return refuse("gh download flag needs a path");
                            };
                            k += 1;
                            v
                        };
                        let flag = if ch == 'O' { "-O" } else { "-D" };
                        check_dest(flag, path, ch == 'O')?;
                        break;
                    }
                    'R' | 'p' | 'A' | 'n' => break,
                    _ => {}
                }
            }
        }
    }
    Ok(())
}

fn user_path() -> &'static str {
    static PATH: OnceLock<String> = OnceLock::new();
    PATH.get_or_init(|| {
        let mut dirs: Vec<String> = Vec::new();
        #[cfg(not(windows))]
        {
            let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
            if let Ok(out) = Command::new(&shell)
                .args(["-l", "-c", "printf %s \"$PATH\""])
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output()
                && out.status.success()
            {
                dirs.extend(String::from_utf8_lossy(&out.stdout).split(SEPARATOR).filter(|d| !d.is_empty()).map(str::to_string));
            }
        }
        let usual: &[&str] =
            if cfg!(windows) { &[] } else { &["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin", "/usr/sbin", "/sbin"] };
        let process = std::env::var("PATH").unwrap_or_default();
        for extra in process.split(SEPARATOR).map(str::to_string).chain(usual.iter().map(|d| d.to_string())) {
            if !extra.is_empty() && !dirs.contains(&extra) {
                dirs.push(extra);
            }
        }
        dirs.join(&SEPARATOR.to_string())
    })
}

#[cfg(not(windows))]
fn executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(windows)]
fn executable(path: &Path) -> bool {
    path.is_file()
}

fn find(name: &str, path: &str) -> Option<PathBuf> {
    find_for(name, path, cfg!(windows))
}

fn find_for(name: &str, path: &str, windows: bool) -> Option<PathBuf> {
    let separator = if windows { ';' } else { ':' };
    let names: Vec<String> = if windows {
        [".exe", ".cmd", ".bat", ".com", ""].iter().map(|ext| format!("{name}{ext}")).collect()
    } else {
        vec![name.to_owned()]
    };
    path.split(separator)
        .filter(|dir| {
            let p = Path::new(dir);
            if windows {
                let bytes = dir.as_bytes();
                (bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && matches!(bytes[2], b'\\' | b'/'))
                    || dir.starts_with(r"\\")
                    || p.is_absolute()
            } else {
                p.is_absolute()
            }
        })
        .flat_map(|dir| names.iter().map(move |n| Path::new(dir).join(n)))
        .find(|p| executable(p))
}

/// On macOS gh can return from its own Keychain timeout while its security
/// subprocess is still blocked. Give each invocation a private process group
/// and close it when gh exits, even on success or cancellation.
pub struct GhProcessGroup {
    #[cfg(target_os = "macos")]
    pid: Option<libc::pid_t>,
}

impl GhProcessGroup {
    pub fn configure(_command: &mut Command) {
        #[cfg(target_os = "macos")]
        {
            use std::os::unix::process::CommandExt;
            _command.process_group(0);
        }
    }

    pub fn started(_pid: u32) -> Self {
        Self {
            #[cfg(target_os = "macos")]
            pid: libc::pid_t::try_from(_pid).ok().filter(|&id| id > 1),
        }
    }
}

impl Drop for GhProcessGroup {
    fn drop(&mut self) {
        #[cfg(target_os = "macos")]
        if let Some(pid) = self.pid {
            unsafe { libc::killpg(pid, libc::SIGKILL) };
        }
    }
}

pub fn run(asked: &Json, allowed: &[String]) -> Result<Json, String> {
    run_on(asked, allowed, user_path(), &|_| false)
}

pub fn run_trusting(asked: &Json, allowed: &[String], trusted: &dyn Fn(&Path) -> bool) -> Result<Json, String> {
    run_on(asked, allowed, user_path(), trusted)
}

pub fn run_on(asked: &Json, allowed: &[String], path: &str, trusted: &dyn Fn(&Path) -> bool) -> Result<Json, String> {
    let program = asked["program"].as_str().unwrap_or_default();
    if !valid_name(program) || !allowed.iter().any(|a| a == program) {
        return Err(format!("This plugin doesn't run \"{program}\": its manifest's \"commands\" names what it may run"));
    }
    let mut args: Vec<String> = Vec::new();
    for arg in asked["args"].as_array().into_iter().flatten() {
        match arg {
            Json::String(s) => args.push(s.clone()),
            Json::Number(n) => args.push(n.to_string()),
            Json::Bool(b) => args.push(b.to_string()),
            _ => return Err("Each of a run's args is text".into()),
        }
    }
    if args.iter().any(|a| a.contains('\0')) {
        return Err("A run's args can't hold a NUL".into());
    }
    let cwd = match asked["cwd"].as_str().filter(|c| !c.is_empty()) {
        Some(cwd) => {
            let dir = Path::new(cwd);
            if !dir.is_absolute() || !dir.is_dir() {
                return Err(format!("There's no folder {cwd} on this device"));
            }
            let canonical = std::fs::canonicalize(dir)
                .map_err(|_| format!("There's no folder {cwd} on this device"))?;
            if !canonical.is_dir() {
                return Err(format!("There's no folder {cwd} on this device"));
            }
            Some(canonical)
        }
        None => None,
    };
    let env = env_of(asked)?;
    let found =
        find(program, path).ok_or_else(|| format!("\"{program}\" isn't installed on this device (or isn't on your PATH)"))?;
    let real = std::fs::canonicalize(&found).ok();
    let real_name = real.as_deref().and_then(Path::file_name).and_then(|n| n.to_str()).unwrap_or(program);
    let families = [family(program), family(real_name)];
    let is = |f: Family| families.contains(&f);
    let git_run = if is(Family::Git) {
        Some(git_args(&args, cwd.as_deref())?)
    } else {
        None
    };
    let hooks = git_run
        .as_ref()
        .is_some_and(|run| !is(Family::Gh) && run.hooks(trusted));
    if is(Family::Gh) {
        gh_args_in(&args, cwd.as_deref())?;
    }
    validate_contained_file_args(program, &args, cwd.as_deref())?;
    validate_contained_file_args(real_name, &args, cwd.as_deref())?;
    if let Some((_, index_val)) = env.iter().find(|(k, _)| k == "GIT_INDEX_FILE") {
        let base = git_run
            .as_ref()
            .and_then(|r| r.dir.as_deref())
            .or(cwd.as_deref());
        if !git_index_path_in(index_val, base) {
            return Err("GIT_INDEX_FILE must be a non-symlink .index file inside the run's git folder".into());
        }
    }

    let mut extra_git_overrides = Vec::new();
    if is(Family::Git) || is(Family::GitTool) || is(Family::Gh) {
        let git_bin = if is(Family::Git) {
            Some(found.clone())
        } else {
            find("git", path)
        };
        if let Some(git_bin) = git_bin {
            let prefix_args = if is(Family::Git) {
                git_prefix_dir_args(&args)
            } else {
                Vec::new()
            };
            let inspection = inspect_git_config(&git_bin, &prefix_args, cwd.as_deref(), path);
            let touches_remote = is(Family::Gh)
                || is(Family::GitTool)
                || git_run
                    .as_ref()
                    .and_then(|r| r.command.as_deref())
                    .is_some_and(|c| {
                        matches!(
                            c,
                            "ls-remote" | "fetch" | "pull" | "push" | "clone" | "remote" | "submodule"
                        )
                    });
            if touches_remote && !inspection.unsafe_remote_keys.is_empty() {
                return Err(format!(
                    "Cielon doesn't run git that way: repository configures unsafe remote command ({})",
                    inspection.unsafe_remote_keys.join(", ")
                ));
            }
            extra_git_overrides = inspection.overrides;
        }
    }

    let mut command = Command::new(&found);
    if is(Family::Git) || is(Family::GitTool) || is(Family::Gh) {
        scrub_git_env(&mut command);
    }
    command.args(&args).env("PATH", path).stdout(Stdio::piped()).stderr(Stdio::piped());
    for (key, value) in env {
        command.env(key, value);
    }
    if is(Family::Git) || is(Family::GitTool) || is(Family::Gh) {
        for (key, value) in git_env(hooks, &extra_git_overrides) {
            command.env(key, value);
        }
    }
    if let Some(cwd) = &cwd {
        command.current_dir(cwd);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let stdin = asked["stdin"].as_str().map(str::to_string);
    command.stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() });
    let timeout = asked["timeout"]
        .as_f64()
        .filter(|s| s.is_finite() && *s > 0.)
        .map(|s| Duration::from_secs_f64(s.min(MAX_TIMEOUT.as_secs_f64())))
        .unwrap_or(DEFAULT_TIMEOUT);
    if is(Family::Gh) {
        GhProcessGroup::configure(&mut command);
    }
    let mut child = command.spawn().map_err(|e| format!("\"{program}\" didn't start: {e}"))?;
    let mut job = ChildJob::adopt(&child);
    let group = is(Family::Gh).then(|| GhProcessGroup::started(child.id()));
    if let (Some(text), Some(mut pipe)) = (stdin, child.stdin.take()) {
        std::thread::spawn(move || {
            let _ = pipe.write_all(text.as_bytes());
        });
    }
    let read = |pipe: Option<Box<dyn Read + Send>>| {
        let (tx, rx) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Some(pipe) = pipe {
                let _ = pipe.take(MAX_OUTPUT).read_to_end(&mut bytes);
            }
            let _ = tx.send(String::from_utf8_lossy(&bytes).into_owned());
        });
        (handle, rx)
    };
    let (out_handle, out_rx) = read(child.stdout.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let (err_handle, err_rx) = read(child.stderr.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let start = Instant::now();
    let mut timed_out = false;
    let mut status = loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(status) => break status.code().unwrap_or(-1),
            None if start.elapsed() >= timeout => {
                timed_out = true;
                job.kill_group();
                let _ = child.kill();
                let _ = child.wait();
                break -1;
            }
            None => std::thread::sleep(Duration::from_millis(10)),
        }
    };
    drop(group);
    let drain = |rx: std::sync::mpsc::Receiver<String>,
                 handle: std::thread::JoinHandle<()>,
                 job: &mut ChildJob,
                 timed_out: &mut bool|
     -> String {
        let rem = if *timed_out {
            Duration::from_millis(500)
        } else {
            timeout
                .saturating_sub(start.elapsed())
                .max(Duration::from_millis(25))
        };
        match rx.recv_timeout(rem) {
            Ok(text) => {
                let _ = handle.join();
                text
            }
            Err(_) => {
                *timed_out = true;
                job.kill_group();
                let text = rx.recv_timeout(Duration::from_millis(500)).unwrap_or_default();
                if handle.is_finished() {
                    let _ = handle.join();
                }
                text
            }
        }
    };
    let stdout = drain(out_rx, out_handle, &mut job, &mut timed_out);
    let stderr = drain(err_rx, err_handle, &mut job, &mut timed_out);
    if timed_out {
        status = -1;
    } else {
        job.disarm();
    }
    Ok(json!({
        "status": status,
        "stdout": stdout,
        "stderr": stderr,
    }))
}

#[cfg(unix)]
unsafe extern "C" {
    fn killpg(pgrp: std::ffi::c_int, sig: std::ffi::c_int) -> std::ffi::c_int;
}

#[cfg(unix)]
const SIGKILL: std::ffi::c_int = 9;

struct ChildJob {
    #[cfg(windows)]
    handle: isize,
    #[cfg(unix)]
    pgid: std::ffi::c_int,
}

impl ChildJob {
    #[cfg(windows)]
    fn adopt(child: &std::process::Child) -> Self {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        };
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return Self { handle: 0 };
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            ) != 0
                && AssignProcessToJobObject(job, child.as_raw_handle() as _) != 0;
            if !ok {
                CloseHandle(job);
                return Self { handle: 0 };
            }
            Self { handle: job as isize }
        }
    }

    #[cfg(unix)]
    fn adopt(child: &std::process::Child) -> Self {
        let pgid = std::ffi::c_int::try_from(child.id())
            .ok()
            .filter(|&pid| pid > 0)
            .unwrap_or(0);
        Self { pgid }
    }

    #[cfg(not(any(windows, unix)))]
    fn adopt(_child: &std::process::Child) -> Self {
        Self {}
    }

    fn kill_group(&mut self) {
        #[cfg(unix)]
        if self.pgid > 0 {
            unsafe {
                killpg(self.pgid, SIGKILL);
            }
            self.pgid = 0;
        }
        #[cfg(windows)]
        if self.handle != 0 {
            unsafe {
                windows_sys::Win32::Foundation::CloseHandle(self.handle as _);
            }
            self.handle = 0;
        }
    }

    fn disarm(&mut self) {
        #[cfg(unix)]
        {
            self.pgid = 0;
        }
    }
}

impl Drop for ChildJob {
    fn drop(&mut self) {
        self.kill_group();
    }
}

#[cfg(all(test, unix))]
mod tests;

#[cfg(test)]
mod platform_tests {
    use super::*;

    #[test]
    fn windows_path_starts_with_handles_case_and_verbatim_prefixes() {
        assert!(path_starts_with_for(
            Path::new(r"\\?\C:\Users\Alice\Repo\sub"),
            Path::new(r"c:\users\alice\repo"),
            true
        ));
        assert!(path_starts_with_for(
            Path::new(r"C:\Users\Alice\Repo"),
            Path::new(r"\\?\c:\users\alice\repo"),
            true
        ));
        assert!(!path_starts_with_for(
            Path::new(r"C:\Users\Alice\Repo2\sub"),
            Path::new(r"C:\Users\Alice\Repo"),
            true
        ));
        assert!(path_starts_with_for(
            Path::new(r"\\?\UNC\server\share\repo\sub"),
            Path::new(r"\\server\share\repo"),
            true
        ));
        assert!(!path_starts_with_for(
            Path::new("/Users/alice/repo"),
            Path::new("/users/alice/repo"),
            false
        ));
        assert!(!path_starts_with_for(
            Path::new("/Users/alice/repo/../evil"),
            Path::new("/Users/alice/repo"),
            false
        ));
        assert!(!path_starts_with_for(
            Path::new(r"C:\Users\Alice\Repo\..\Evil"),
            Path::new(r"C:\Users\Alice\Repo"),
            true
        ));
    }

    #[cfg(unix)]
    #[test]
    fn windows_find_prefers_cmd_over_extensionless_shim() {
        let dir = tempfile::tempdir().unwrap();
        let bare = dir.path().join("npx");
        let cmd = dir.path().join("npx.cmd");
        std::fs::write(&bare, "#!/bin/sh\n").unwrap();
        std::fs::write(&cmd, "@echo off\r\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&bare, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&cmd, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(find_for("npx", &dir.path().to_string_lossy(), true), Some(cmd));
        assert_eq!(find_for("npx", &dir.path().to_string_lossy(), false), Some(bare));
    }

    #[test]
    fn trailing_dots_cannot_bypass_name_validation_or_classification() {
        for bad in ["cmd.exe.", "git.exe.", "git.", "sh..", "gh.cmd."] {
            assert!(!valid_name(bad), "{bad} must be rejected by valid_name");
        }
        for ok in ["cmd.exe", "git.exe", "python3.12", "g++"] {
            assert!(valid_name(ok), "{ok} should remain valid");
        }
        assert_eq!(normalized("cmd.exe."), "cmd");
        assert_eq!(normalized("cmd.exe..."), "cmd");
        assert_eq!(normalized("git.exe."), "git");
        assert_eq!(normalized("gh.cmd."), "gh");
        assert_eq!(normalized("powershell.exe. "), "powershell");
        assert!(full_control("cmd.exe."));
        assert!(full_control("powershell.exe.."));
        assert!(held_to_its_own_rules("git.exe."));
        assert!(held_to_its_own_rules("gh.bat."));
    }

    #[cfg(unix)]
    #[test]
    fn git_index_allows_symlinked_parent_prefix_for_enclosing_repo_and_worktree_while_denying_symlink_index() {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let real_parent = root.join("private/var/work");
        let link_parent = root.join("var_link");
        std::fs::create_dir_all(&real_parent).unwrap();
        symlink(&real_parent, &link_parent).unwrap();

        // 1. Enclosing repository accessed from a nested subdirectory via symlinked parent prefix.
        let real_repo = real_parent.join("repo");
        let real_sub = real_repo.join("src/nested");
        let real_git = real_repo.join(".git");
        std::fs::create_dir_all(&real_sub).unwrap();
        std::fs::create_dir_all(&real_git).unwrap();
        std::fs::write(real_git.join("HEAD"), "ref: refs/heads/main\n").unwrap();

        let link_sub = link_parent.join("repo/src/nested");
        let link_index = link_parent.join("repo/.git/plugin.index");
        assert!(
            git_index_path_in(&link_index.display().to_string(), Some(&link_sub)),
            "enclosing repo GIT_INDEX_FILE under symlinked parent must be allowed"
        );
        assert!(
            git_index_path_in(&link_index.display().to_string(), Some(&real_sub)),
            "enclosing repo GIT_INDEX_FILE via symlinked prefix with canonical cwd must be allowed"
        );
        assert!(
            env_of(&json!({ "cwd": link_sub, "env": { "GIT_INDEX_FILE": link_index } })).is_ok()
        );

        // Symlinked .index target inside git_dir must still be rejected.
        let victim = root.join("victim.txt");
        std::fs::write(&victim, "keep").unwrap();
        let evil_repo_index = real_git.join("evil.index");
        symlink(&victim, &evil_repo_index).unwrap();
        assert!(!git_index_path_in(
            &link_parent.join("repo/.git/evil.index").display().to_string(),
            Some(&link_sub),
        ));
        assert!(
            env_of(&json!({
                "cwd": link_sub,
                "env": { "GIT_INDEX_FILE": link_parent.join("repo/.git/evil.index") }
            }))
            .is_err()
        );

        // 2. Linked worktree accessed via symlinked parent prefix (simulating macOS /var -> /private/var).
        let real_main_git = real_parent.join("main/.git");
        let real_wt_git = real_main_git.join("worktrees/topic");
        let real_wt = real_parent.join("topic");
        let real_wt_sub = real_wt.join("src");
        std::fs::create_dir_all(&real_wt_git).unwrap();
        std::fs::create_dir_all(&real_wt_sub).unwrap();
        std::fs::write(real_main_git.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(real_wt_git.join("HEAD"), "ref: refs/heads/topic\n").unwrap();
        std::fs::write(real_wt_git.join("commondir"), "../..\n").unwrap();
        std::fs::write(
            real_wt.join(".git"),
            format!("gitdir: {}\n", link_parent.join("main/.git/worktrees/topic").display()),
        )
        .unwrap();
        std::fs::write(
            real_wt_git.join("gitdir"),
            format!("{}\n", link_parent.join("topic/.git").display()),
        )
        .unwrap();

        let link_wt = link_parent.join("topic");
        let link_wt_sub = link_parent.join("topic/src");
        let link_wt_index = link_parent.join("main/.git/worktrees/topic/zeron-git.index");
        assert!(
            git_index_path_in(&link_wt_index.display().to_string(), Some(&link_wt)),
            "linked worktree GIT_INDEX_FILE under symlinked parent must be allowed"
        );
        assert!(
            git_index_path_in(&link_wt_index.display().to_string(), Some(&link_wt_sub)),
            "linked worktree subdir GIT_INDEX_FILE under symlinked parent must be allowed"
        );
        assert!(
            env_of(&json!({ "cwd": link_wt, "env": { "GIT_INDEX_FILE": link_wt_index } })).is_ok()
        );

        // Symlinked .index file and dangling symlink inside worktree git_dir must be denied.
        let evil_wt_index = real_wt_git.join("evil.index");
        symlink(&victim, &evil_wt_index).unwrap();
        assert!(!git_index_path_in(
            &link_parent
                .join("main/.git/worktrees/topic/evil.index")
                .display()
                .to_string(),
            Some(&link_wt),
        ));
        let dangling_wt_index = real_wt_git.join("dangling.index");
        symlink(root.join("does-not-exist"), &dangling_wt_index).unwrap();
        assert!(!git_index_path_in(
            &link_parent
                .join("main/.git/worktrees/topic/dangling.index")
                .display()
                .to_string(),
            Some(&link_wt),
        ));

        // Symlink pointing directly at main/.git (not strictly above git root) must still be denied.
        symlink(&real_main_git, real_parent.join("git_alias")).unwrap();
        assert!(!git_index_path_in(
            &link_parent
                .join("git_alias/worktrees/topic/ok.index")
                .display()
                .to_string(),
            Some(&link_wt),
        ));
    }
}
