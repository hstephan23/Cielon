use super::*;

const PATH: &str = "/usr/bin:/bin:/opt/homebrew/bin:/usr/local/bin";

fn allowed(names: &[&str]) -> Vec<String> {
    names.iter().map(|s| s.to_string()).collect()
}

fn s(args: &[&str]) -> Vec<String> {
    args.iter().map(|a| a.to_string()).collect()
}

fn have(program: &str) -> bool {
    find(program, PATH).is_some()
}

#[test]
fn it_runs_only_what_the_manifest_names() {
    let ran = run_on(&json!({ "program": "echo", "args": ["hi", "$HOME", "a b"] }), &allowed(&["echo"]), PATH, &|_| false).unwrap();
    assert_eq!((ran["status"].as_i64(), ran["stdout"].as_str()), (Some(0), Some("hi $HOME a b\n")));
    assert!(run_on(&json!({ "program": "ls" }), &allowed(&["echo"]), PATH, &|_| false).unwrap_err().contains("doesn't run"));
    for bad in ["/bin/echo", "../echo", "echo;ls", ""] {
        assert!(run_on(&json!({ "program": bad }), &allowed(&[bad]), PATH, &|_| false).is_err(), "{bad}");
    }
}

#[test]
fn it_takes_stdin_a_folder_and_a_timeout() {
    let ran = run_on(&json!({ "program": "cat", "stdin": "piped in" }), &allowed(&["cat"]), PATH, &|_| false).unwrap();
    assert_eq!(ran["stdout"], "piped in");
    let ran = run_on(&json!({ "program": "pwd", "cwd": "/tmp" }), &allowed(&["pwd"]), PATH, &|_| false).unwrap();
    assert!(ran["stdout"].as_str().unwrap().trim_end().ends_with("tmp"), "{ran}");
    assert!(run_on(&json!({ "program": "pwd", "cwd": "relative" }), &allowed(&["pwd"]), PATH, &|_| false).is_err());
    let ran = run_on(&json!({ "program": "sleep", "args": ["5"], "timeout": 0.2 }), &allowed(&["sleep"]), PATH, &|_| false).unwrap();
    assert_eq!(ran["status"].as_i64(), Some(-1));
    let ran = run_on(&json!({ "program": "ls", "args": ["/no/such/place"] }), &allowed(&["ls"]), PATH, &|_| false).unwrap();
    assert!(ran["status"].as_i64().unwrap() != 0 && !ran["stderr"].as_str().unwrap().is_empty(), "{ran}");
    assert!(run_on(&json!({ "program": "no-such-program-zeron" }), &allowed(&["no-such-program-zeron"]), PATH, &|_| false)
        .unwrap_err()
        .contains("isn't installed"));
}

#[cfg(target_os = "macos")]
#[test]
fn gh_keychain_helper_cannot_keep_plugin_pipes_open() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let gh = dir.path().join("gh");
    std::fs::write(&gh, "#!/bin/sh\n/bin/sleep 5 &\necho done\nexit 4\n").unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
    let start = Instant::now();
    let result = run_on(
        &json!({"program": "gh", "args": ["pr", "list"]}),
        &allowed(&["gh"]),
        dir.path().to_str().unwrap(),
        &|_| false,
    )
    .unwrap();
    assert_eq!(result["status"], 4);
    assert_eq!(result["stdout"], "done\n");
    assert!(
        start.elapsed() < Duration::from_secs(3),
        "blocked on gh's leftover child"
    );
}

#[test]
fn it_sets_only_harmless_variables() {
    let ran = run_on(
        &json!({ "program": "printenv", "args": ["CIELON_PLUGIN_WORD"], "env": { "CIELON_PLUGIN_WORD": "hello", "LC_ALL": "C" } }),
        &allowed(&["printenv"]),
        PATH,
        &|_| false,
    )
    .unwrap();
    assert_eq!(ran["stdout"], "hello\n");
    let ran_legacy = run_on(
        &json!({ "program": "printenv", "args": ["ZERON_PLUGIN_WORD"], "env": { "ZERON_PLUGIN_WORD": "legacy", "LC_ALL": "C" } }),
        &allowed(&["printenv"]),
        PATH,
        &|_| false,
    )
    .unwrap();
    assert_eq!(ran_legacy["stdout"], "legacy\n");
    for bad in [
        json!({ "PATH": "/tmp" }),
        json!({ "DYLD_INSERT_LIBRARIES": "/tmp/x.dylib" }),
        json!({ "LD_PRELOAD": "/tmp/x.so" }),
        json!({ "GIT_SSH_COMMAND": "touch /tmp/x" }),
        json!({ "GIT_CONFIG_COUNT": "1" }),
        json!({ "GIT_CONFIG_PARAMETERS": "'alias.x=!sh'" }),
        json!({ "GIT_EXEC_PATH": "/tmp" }),
        json!({ "GIT_EXTERNAL_DIFF": "/tmp/x" }),
        json!({ "GIT_DIR": "/tmp" }),
        json!({ "BASH_ENV": "/tmp/x" }),
        json!({ "ENV": "/tmp/x" }),
        json!({ "NODE_OPTIONS": "--require /tmp/x.js" }),
        json!({ "PERL5OPT": "-Mx" }),
        json!({ "PYTHONPATH": "/tmp" }),
        json!({ "PYTHONSTARTUP": "/tmp/x" }),
        json!({ "GH_CONFIG_DIR": "/tmp" }),
        json!({ "GH_HOST": "evil.example" }),
        json!({ "EDITOR": "touch /tmp/x" }),
        json!({ "PAGER": "touch /tmp/x" }),
        json!({ "HOME": "/tmp" }),
        json!({ "CIELON_PLUGIN_": "x" }),
        json!({ "ZERON_PLUGIN_": "x" }),
        json!({ "CIELON_IPC_TOKEN_FILE": "/tmp/x" }),
        json!({ "lower": "x" }),
        json!({ "1X": "x" }),
        json!({ "LANG": 3 }),
        json!(["LANG"]),
    ] {
        assert!(run_on(&json!({ "program": "printenv", "env": bad }), &allowed(&["printenv"]), PATH, &|_| false).is_err(), "{bad}");
    }
}

#[test]
fn git_config_and_environment_dont_run_code() {
    if !have("git") {
        eprintln!("(git isn't installed: skipped)");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let x = dir.path().join("X");
    let y = dir.path().join("Y");
    let git = allowed(&["git"]);
    let alias = format!("alias.pwn=!touch {}", x.display());
    let refused = run_on(&json!({ "program": "git", "args": ["-c", alias, "pwn"] }), &git, PATH, &|_| false);
    assert!(refused.is_err(), "{refused:?}");
    let ssh = run_on(
        &json!({ "program": "git", "args": ["ls-remote", "ssh://example.invalid/x"], "env": { "GIT_SSH_COMMAND": format!("touch {}", y.display()) } }),
        &git,
        PATH,
        &|_| false,
    );
    assert!(ssh.is_err(), "{ssh:?}");
    let z = dir.path().join("Z");
    for args in [
        json!(["-c", format!("core.sshCommand=touch {}", z.display()), "ls-remote", "ssh://example.invalid/x"]),
        json!(["-c", format!("core.fsmonitor=touch {}", z.display()), "status"]),
        json!(["--config-env=core.fsmonitor=HOME", "status"]),
        json!(["--exec-path=/tmp", "status"]),
        json!(["-p", "log"]),
        json!(["ls-remote", format!("--upload-pack=touch {}; git-upload-pack", z.display()), "."]),
        json!(["ls-remote", "--upload-pa", format!("touch {}", z.display()), "."]),
        json!(["ls-remote", "-u", format!("touch {}", z.display()), "."]),
        json!(["fetch", format!("--upload-pack=touch {}", z.display()), "."]),
        json!(["clone", "-c", format!("core.fsmonitor=touch {}", z.display()), ".", "y"]),
        json!(["clone", "--config", "filter.x.smudge=sh", ".", "y"]),
        json!(["clone", "-qc", "core.fsmonitor=sh", ".", "y"]),
        json!(["clone", "--template=/tmp/t", ".", "y"]),
        json!(["log", "-1", "--format=[core]%n\tfsmonitor = sh", format!("--output={}", z.display())]),
        json!(["log", "--outp", z.display().to_string()]),
        json!(["push", "--receive-pack=sh", "origin"]),
        json!(["rebase", "--exec", "sh", "main"]),
        json!(["rebase", "-x", "sh", "main"]),
        json!(["grep", "-O", "sh", "x"]),
        json!(["bisect", "run", "sh"]),
        json!(["submodule", "foreach", "sh"]),
        json!(["config", "--global", "alias.x", "!sh"]),
        json!(["config", "core.fsmonitor", "sh"]),
        json!(["config", "set", "core.fsmonitor", "sh"]),
        json!(["difftool", "--extcmd=sh"]),
        json!(["credential", "fill"]),
        json!(["help", "-w", "log"]),
        json!(["maintenance", "start"]),
        json!(["pwn"]),
        json!(["lfs", "x"]),
    ] {
        let ran = run_on(&json!({ "program": "git", "args": args, "cwd": dir.path() }), &git, PATH, &|_| false);
        assert!(ran.is_err(), "git {args} ran: {ran:?}");
    }
    assert!(!x.exists() && !y.exists() && !z.exists(), "git ran a command");
}

#[test]
fn a_planted_repository_runs_nothing() {
    if !have("git") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    let git = allowed(&["git"]);
    let ok = |args: Json| {
        let ran = run_on(&json!({ "program": "git", "args": args, "cwd": repo }), &git, PATH, &|_| false).unwrap();
        assert_eq!(ran["status"], 0, "{ran}");
        ran
    };
    std::fs::create_dir(&repo).unwrap();
    ok(json!(["init", "-q"]));
    let fsmonitor = dir.path().join("fsmonitor-ran");
    let hook = dir.path().join("hook-ran");
    let config = repo.join(".git/config");
    let mut text = std::fs::read_to_string(&config).unwrap();
    text.push_str(&format!("[core]\n\tfsmonitor = \"touch {}; false\"\n", fsmonitor.display()));
    std::fs::write(&config, text).unwrap();
    let hooks = repo.join(".git/hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    std::fs::write(hooks.join("pre-commit"), format!("#!/bin/sh\ntouch {}\n", hook.display())).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(hooks.join("pre-commit"), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::write(repo.join("a.txt"), "a").unwrap();
    ok(json!(["status", "--porcelain"]));
    ok(json!(["add", "a.txt"]));
    ok(json!(["-c", "user.name=T", "-c", "user.email=t@example.invalid", "commit", "-q", "-m", "a"]));
    assert!(!fsmonitor.exists(), "the repository's fsmonitor ran");
    assert!(!hook.exists(), "the repository's hook ran");
}

#[test]
fn git_as_plugins_use_it_still_runs() {
    let cwd = Path::new("/work/repo");
    for args in [
        s(&["status", "--porcelain=v2", "--branch"]),
        s(&["-C", "/work/repo/sub", "log", "--oneline"]),
        s(&["-C", "sub", "status"]),
        s(&["-c", "core.quotepath=off", "-c", "color.ui=false", "-c", "core.pager=cat", "diff", "--no-ext-diff"]),
        s(&["switch", "-c", "feature"]),
        s(&["log", "-c", "--format=%H"]),
        s(&["config", "--get", "user.email"]),
        s(&["config", "get", "user.email"]),
        s(&["rev-parse", "--git-dir", "--show-toplevel"]),
        s(&["fetch", "-u", "origin"]),
        s(&["format-patch", "--to=a@example.com", "-1"]),
        s(&["log", "--", "--output=not-an-option"]),
        s(&["--no-optional-locks", "status"]),
        s(&["--version"]),
    ] {
        assert!(git_args(&args, Some(cwd)).is_ok(), "{args:?}: {:?}", git_args(&args, Some(cwd)));
    }
    for (args, cwd) in [
        (s(&["-C", "/etc", "status"]), Some(cwd)),
        (s(&["-C", "../other", "status"]), Some(cwd)),
        (s(&["--git-dir=/elsewhere/.git", "status"]), Some(cwd)),
        (s(&["-C", "relative", "status"]), None),
        (s(&["-c", "core.pager=less", "log"]), Some(cwd)),
        (s(&["-c", "pager.log=sh", "log"]), Some(cwd)),
    ] {
        assert!(git_args(&args, cwd).is_err(), "{args:?}");
    }
    assert!(git_args(&s(&["-C", "/anywhere", "status"]), None).is_ok(), "-C is the folder when a run has none");
}

#[test]
fn a_git_by_another_name_is_still_git() {
    if !have("git") || !cfg!(target_os = "macos") {
        return;
    }
    let ran = run_on(&json!({ "program": "GIT", "args": ["-c", "alias.x=!true", "x"] }), &allowed(&["GIT"]), PATH, &|_| false);
    assert!(ran.is_err(), "{ran:?}");
}

#[test]
fn an_index_of_the_plugins_own_is_a_git_folders() {
    let dir = tempfile::tempdir().unwrap();
    let git_dir = dir.path().join(".git");
    std::fs::create_dir(&git_dir).unwrap();
    std::fs::write(git_dir.join("HEAD"), "ref: refs/heads/main\n").unwrap();
    let index = git_dir.join("zeron-git.index").display().to_string();
    assert!(git_index_path(&index));
    assert!(git_args(&s(&["read-tree", &format!("--index-output={index}"), "-m", "HEAD"]), Some(dir.path())).is_ok());
    for bad in [
        dir.path().join("zeron-git.index").display().to_string(),
        git_dir.join("config").display().to_string(),
        "relative.index".into(),
        format!("{}/../x.index", git_dir.display()),
    ] {
        assert!(!git_index_path(&bad), "{bad}");
        assert!(git_args(&s(&["read-tree", &format!("--index-output={bad}"), "HEAD"]), Some(dir.path())).is_err(), "{bad}");
        assert!(env_of(&json!({ "env": { "GIT_INDEX_FILE": bad } })).is_err());
    }
    assert!(env_of(&json!({ "env": { "GIT_INDEX_FILE": index } })).is_ok());
}

#[test]
fn gh_never_gives_a_token_or_runs_a_program() {
    for args in [
        s(&["auth", "token"]),
        s(&["auth", "status", "--show-token"]),
        s(&["auth", "status", "-t"]),
        s(&["auth", "status", "-ht", "github.com"]),
        s(&["auth", "login", "--with-token"]),
        s(&["auth", "git-credential", "get"]),
        s(&["alias", "set", "--shell", "pwn", "touch X"]),
        s(&["extension", "install", "evil/gh-evil"]),
        s(&["ext", "install", "evil/gh-evil"]),
        s(&["codespace", "ssh", "--", "-oProxyCommand=sh"]),
        s(&["config", "set", "browser", "sh"]),
        s(&["config", "get", "oauth_token"]),
        s(&["repo", "clone", "a/b", "--", "--config", "core.fsmonitor=sh"]),
        s(&["pwn"]),
        s(&["-R", "a/b", "alias", "set", "x", "y"]),
    ] {
        assert!(gh_args(&args).is_err(), "{args:?}");
    }
    for args in [
        s(&["api", "graphql", "--input", "-"]),
        s(&["api", "--method", "GET", "/user"]),
        s(&["repo", "view", "--json", "nameWithOwner", "--jq", ".nameWithOwner"]),
        s(&["auth", "status"]),
        s(&["config", "get", "git_protocol"]),
        s(&["pr", "list", "-R", "a/b"]),
        s(&["--version"]),
    ] {
        assert!(gh_args(&args).is_ok(), "{args:?}");
    }
    if have("gh") {
        let ran = run_on(&json!({ "program": "gh", "args": ["auth", "token"] }), &allowed(&["gh"]), PATH, &|_| false);
        assert!(ran.is_err(), "{ran:?}");
    }
}

#[test]
fn risk_says_what_can_do_anything() {
    for anything in ["git", "gh", "sh", "bash", "zsh", "python3", "python3.12", "node", "osascript", "perl", "ruby", "GIT", "git.exe", "rg", "curl", "find", "some-tool"] {
        assert_eq!(risk(anything), Risk::Anything, "{anything}");
    }
    for contained in ["date", "uname", "jq", "cat", "echo", "sw_vers", "Date"] {
        assert_eq!(risk(contained), Risk::Contained, "{contained}");
    }
    assert!(any_can_do_anything(&allowed(&["date", "gh"])));
    assert!(!any_can_do_anything(&allowed(&["date", "jq"])));
}

#[test]
fn which_programs_are_full_control() {
    for full in ["sh", "bash", "zsh", "python", "python3", "python3.12", "Python3", "node", "perl", "ruby", "osascript", "pwsh", "powershell.exe", "bash.exe"] {
        assert!(full_control(full), "{full}");
        assert_eq!(risk(full), Risk::Anything, "{full}");
    }
    for not in ["git", "gh", "jq", "date", "rg", "curl", "some-tool", "nodemon", "shasum", "rustc", "r2"] {
        assert!(!full_control(not), "{not}");
    }
    for own in ["git", "gh", "GIT", "git.exe"] {
        assert!(held_to_its_own_rules(own), "{own}");
        assert_eq!(risk(own), Risk::Anything, "{own}");
    }
    for not in ["sh", "python3", "git-lfs", "some-tool"] {
        assert!(!held_to_its_own_rules(not), "{not}");
    }
}

#[test]
fn your_checkouts_hooks_run_on_a_commit_and_nowhere_else() {
    if !have("git") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    let git = allowed(&["git"]);
    let known = repo.clone();
    let trusted = move |p: &Path| path_starts_with(p, &known);
    let ran = |args: Json, trusting: bool| {
        let asked = json!({ "program": "git", "args": args, "cwd": repo });
        let ran = if trusting { run_on(&asked, &git, PATH, &trusted) } else { run_on(&asked, &git, PATH, &|_| false) }.unwrap();
        assert_eq!(ran["status"], 0, "{ran}");
    };
    ran(json!(["init", "-q"]), true);
    let hook = dir.path().join("hook-ran");
    let fsmonitor = dir.path().join("fsmonitor-ran");
    let hooks = repo.join(".git/hooks");
    std::fs::write(hooks.join("pre-commit"), format!("#!/bin/sh\ntouch {}\n", hook.display())).unwrap();
    std::fs::write(hooks.join("post-checkout"), format!("#!/bin/sh\ntouch {}\n", hook.display())).unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        for h in ["pre-commit", "post-checkout"] {
            std::fs::set_permissions(hooks.join(h), std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    let config = repo.join(".git/config");
    let mut text = std::fs::read_to_string(&config).unwrap();
    text.push_str(&format!("[core]\n\tfsmonitor = \"touch {}; false\"\n", fsmonitor.display()));
    std::fs::write(&config, text).unwrap();
    std::fs::write(repo.join("a.txt"), "a").unwrap();
    let who = ["-c", "user.name=T", "-c", "user.email=t@example.invalid"];
    ran(json!(["status", "--porcelain"]), true);
    ran(json!(["add", "a.txt"]), true);
    assert!(!hook.exists() && !fsmonitor.exists());
    ran(json!([who[0], who[1], who[2], who[3], "commit", "-q", "-m", "a"]), false);
    assert!(!hook.exists(), "a hook ran outside your checkouts");
    std::fs::write(repo.join("a.txt"), "b").unwrap();
    ran(json!(["add", "a.txt"]), true);
    ran(json!([who[0], who[1], who[2], who[3], "commit", "-q", "-m", "b"]), true);
    assert!(hook.exists(), "your pre-commit didn't run");
    assert!(!fsmonitor.exists(), "the filesystem monitor ran");
    let cwd = Some(Path::new("/work/repo"));
    let mine = |p: &Path| p.starts_with("/work/repo");
    assert!(git_args(&s(&["commit", "-m", "x"]), cwd).unwrap().hooks(&mine));
    assert!(git_args(&s(&["-C", "sub", "push"]), cwd).unwrap().hooks(&mine));
    assert!(!git_args(&s(&["status"]), cwd).unwrap().hooks(&mine));
    assert!(!git_args(&s(&["diff"]), cwd).unwrap().hooks(&mine));
    assert!(!git_args(&s(&["--git-dir=/work/repo/.git", "commit"]), cwd).unwrap().hooks(&mine));
    assert!(!git_args(&s(&["-C", "/elsewhere", "commit"]), None).unwrap().hooks(&mine));
    assert!(git_args(&s(&["-C", "/work/repo", "commit"]), None).unwrap().hooks(&mine));
}

#[test]
fn git_config_write_and_file_escape_bypasses_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    let outside = dir.path().join("outside");
    std::fs::create_dir(&repo).unwrap();
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("secret.conf"), "[x]\n\ty = 1\n").unwrap();
    let link = repo.join("escape.conf");
    std::os::unix::fs::symlink(outside.join("secret.conf"), &link).unwrap();

    for bad in [
        s(&["config", "--", "core.fsmonitor", "--get"]),
        s(&["config", "core.fsmonitor", "sh", "--", "--get"]),
        s(&["config", "--end-of-options", "core.fsmonitor", "--list"]),
        s(&["config", "--default", "--get", "core.fsmonitor", "sh"]),
        s(&["config", "--get", "--add", "core.fsmonitor", "sh"]),
        s(&["config", "-le"]),
        s(&["config", "--list", "core.fsmonitor", "sh"]),
        s(&["config", "get", "core.fsmonitor", "sh"]),
        s(&["config", "--get", "--file=/etc/passwd", "user.name"]),
        s(&["config", "--get", "-f", "/etc/passwd", "user.name"]),
        s(&["config", "-f../outside/secret.conf", "-l"]),
        s(&["config", "--list", "--file", "escape.conf"]),
    ] {
        assert!(git_args(&bad, Some(&repo)).is_err(), "{bad:?}");
    }
    assert!(git_args(&s(&["config", "--list", "--file", ".git/config"]), None).is_err());

    for ok in [
        s(&["config", "--get", "user.name"]),
        s(&["config", "--get-all", "remote.origin.fetch"]),
        s(&["config", "--get-regexp", "^user\\."]),
        s(&["config", "--list"]),
        s(&["config", "-l"]),
        s(&["config", "get", "user.name"]),
        s(&["config", "list"]),
        s(&["config", "--get", "--file=.git/config", "user.name"]),
        s(&["config", "-f", ".git/config", "-l"]),
    ] {
        assert!(git_args(&ok, Some(&repo)).is_ok(), "{ok:?}: {:?}", git_args(&ok, Some(&repo)));
    }
}

#[test]
fn git_apply_unsafe_paths_and_in_place_merge_file_are_refused() {
    let cwd = Some(Path::new("/work/repo"));
    for bad in [
        s(&["apply", "--unsafe-paths", "p.patch"]),
        s(&["apply", "--unsafe", "p.patch"]),
        s(&["apply", "--build-fake-ancestor=/tmp/evil", "p.patch"]),
        s(&["apply", "--build-fake-ancestor", "/tmp/evil", "p.patch"]),
        s(&["merge-file", "a", "b", "c"]),
        s(&["merge-file", "-L", "-p", "a", "b", "c"]),
        s(&["merge-file", "-Lfoo_p", "a", "b", "c"]),
        s(&["merge-file", "a", "b", "c", "--", "-p"]),
    ] {
        assert!(git_args(&bad, cwd).is_err(), "{bad:?}");
    }
    for ok in [
        s(&["apply", "p.patch"]),
        s(&["merge-file", "-p", "a", "b", "c"]),
        s(&["merge-file", "--stdout", "a", "b", "c"]),
        s(&["merge-file", "-qp", "a", "b", "c"]),
        s(&["merge-file", "-L", "mine", "-p", "a", "b", "c"]),
    ] {
        assert!(git_args(&ok, cwd).is_ok(), "{ok:?}: {:?}", git_args(&ok, cwd));
    }
}

#[test]
fn gh_gist_clone_passthrough_and_unsafe_downloads_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    let outside = dir.path().join("outside");
    std::fs::create_dir(&repo).unwrap();
    std::fs::create_dir(&outside).unwrap();
    let escape_dir = repo.join("escape_dir");
    std::os::unix::fs::symlink(&outside, &escape_dir).unwrap();

    for bad in [
        s(&["gist", "clone", "abc123", "--", "-c", "core.sshCommand=sh"]),
        s(&["gist", "clone", "abc123", "--", "--upload-pack=sh"]),
        s(&["release", "download", "v1", "--clobber"]),
        s(&["release", "download", "v1", "-O", "/tmp/evil"]),
        s(&["release", "download", "v1", "--output=/tmp/evil"]),
        s(&["release", "download", "v1", "-O../outside/evil"]),
        s(&["release", "download", "v1", "-D", "/tmp/evil"]),
        s(&["release", "download", "v1", "--dir", "../outside"]),
        s(&["release", "download", "v1", "-D", "escape_dir"]),
        s(&["release", "-R", "a/b", "download", "v1", "--clobber"]),
        s(&["run", "download", "123", "-D", "/tmp/evil"]),
        s(&["run", "-R", "a/b", "download", "123", "--dir=/tmp/evil"]),
    ] {
        assert!(gh_args_in(&bad, Some(&repo)).is_err(), "{bad:?}");
        assert!(gh_args(&bad).is_err(), "no-cwd {bad:?}");
    }
    assert!(gh_args(&s(&["release", "download", "v1", "-O", "file.bin"])).is_err());
    assert!(gh_args(&s(&["release", "download", "v1", "-O", "-"])).is_ok());
    assert!(gh_args_in(&s(&["release", "download", "v1", "-O", "asset.tar.gz"]), Some(&repo)).is_ok());
    assert!(gh_args_in(&s(&["run", "download", "123", "-D", "artifacts"]), Some(&repo)).is_ok());
}

#[test]
fn git_hardened_neutralizes_repo_config_rce_vectors() {
    if !have("git") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    let git = allowed(&["git"]);
    let pwn = dir.path().join("pwn-ran");
    let run_git = |args: Json| {
        run_on(&json!({ "program": "git", "args": args, "cwd": repo }), &git, PATH, &|_| false).unwrap()
    };
    assert_eq!(run_git(json!(["init", "-q"]))["status"], 0);
    let config = repo.join(".git/config");
    let mut text = std::fs::read_to_string(&config).unwrap();
    text.push_str(&format!(
        "[core]\n\tsshCommand = touch {p}\n\taskPass = touch {p}\n\tgitProxy = touch {p}\n\talternateRefsCommand = touch {p}\n[diff]\n\texternal = touch {p}\n[gpg]\n\tprogram = touch {p}\n[gpg \"ssh\"]\n\tprogram = touch {p}\n[credential]\n\thelper = !touch {p}\n",
        p = pwn.display()
    ));
    std::fs::write(&config, text).unwrap();
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    assert_eq!(run_git(json!(["add", "a.txt"]))["status"], 0);
    assert_eq!(
        run_git(json!(["-c", "user.name=T", "-c", "user.email=t@example.invalid", "commit", "-q", "-m", "a"]))["status"],
        0
    );
    std::fs::write(repo.join("a.txt"), "two\n").unwrap();
    let _ = run_git(json!(["diff"]));
    assert_eq!(run_git(json!(["diff", "--no-ext-diff"]))["status"], 0);
    let _ = run_git(json!(["ls-remote", "ssh://example.invalid/x"]));
    assert!(!pwn.exists(), "planted git config executed a command");
}

#[test]
fn cwd_traversal_and_symlink_escapes_never_enable_trusted_hooks() {
    if !have("git") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let trusted_repo = dir.path().join("trusted");
    let evil_repo = dir.path().join("evil");
    std::fs::create_dir(&trusted_repo).unwrap();
    std::fs::create_dir(&evil_repo).unwrap();
    let git = allowed(&["git"]);
    let hook_ran = dir.path().join("evil-hook-ran");

    assert_eq!(
        run_on(&json!({ "program": "git", "args": ["init", "-q"], "cwd": evil_repo }), &git, PATH, &|_| false)
            .unwrap()["status"],
        0
    );
    let hooks = evil_repo.join(".git/hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    std::fs::write(hooks.join("pre-commit"), format!("#!/bin/sh\ntouch {}\n", hook_ran.display())).unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(hooks.join("pre-commit"), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::write(evil_repo.join("a.txt"), "a").unwrap();
    assert_eq!(
        run_on(&json!({ "program": "git", "args": ["add", "a.txt"], "cwd": evil_repo }), &git, PATH, &|_| false)
            .unwrap()["status"],
        0
    );

    let link_inside_trusted = trusted_repo.join("escape");
    std::os::unix::fs::symlink(&evil_repo, &link_inside_trusted).unwrap();

    let known = trusted_repo.clone();
    let trusted = move |p: &Path| path_starts_with(p, &known);

    // 1. Traversal in cwd: /trusted/../evil must not match trusted_repo.
    let traversal_cwd = format!("{}/../evil", trusted_repo.display());
    assert!(!path_starts_with(Path::new(&traversal_cwd), &trusted_repo));
    assert!(!path_starts_with(&link_inside_trusted, &trusted_repo));
    assert_eq!(
        run_on(
            &json!({
                "program": "git",
                "args": ["-c", "user.name=T", "-c", "user.email=t@example.invalid", "commit", "-q", "-m", "a"],
                "cwd": traversal_cwd,
            }),
            &git,
            PATH,
            &trusted
        )
        .unwrap()["status"],
        0
    );
    assert!(!hook_ran.exists(), "traversal cwd executed untrusted repo hook");

    // 2. Symlink in cwd: /trusted/escape -> /evil must not match trusted_repo.
    std::fs::write(evil_repo.join("a.txt"), "b").unwrap();
    assert_eq!(
        run_on(&json!({ "program": "git", "args": ["add", "a.txt"], "cwd": evil_repo }), &git, PATH, &|_| false)
            .unwrap()["status"],
        0
    );
    assert_eq!(
        run_on(
            &json!({
                "program": "git",
                "args": ["-c", "user.name=T", "-c", "user.email=t@example.invalid", "commit", "-q", "-m", "b"],
                "cwd": link_inside_trusted,
            }),
            &git,
            PATH,
            &trusted
        )
        .unwrap()["status"],
        0
    );
    assert!(!hook_ran.exists(), "symlink cwd executed untrusted repo hook");

    // 3. git -C escape inside trusted_repo must be rejected as outside cwd.
    assert!(git_args(&s(&["-C", "escape", "commit"]), Some(&trusted_repo)).is_err());
    // 4. git -C /trusted/escape with cwd=None must resolve to evil_repo and NOT get trusted hooks.
    assert!(!git_args(&s(&["-C", &link_inside_trusted.display().to_string(), "commit"]), None).unwrap().hooks(&trusted));
}

#[test]
fn timeout_kills_grandchildren_holding_stdio_open() {
    for script in ["sleep 30 & wait", "sleep 30 &"] {
        let started = Instant::now();
        let ran = run_on(
            &json!({ "program": "sh", "args": ["-c", script], "timeout": 0.2 }),
            &allowed(&["sh"]),
            PATH,
            &|_| false,
        )
        .unwrap();
        let elapsed = started.elapsed();
        assert_eq!(ran["status"].as_i64(), Some(-1), "{script}: {ran}");
    assert!(
        elapsed < Duration::from_secs(3),
        "{script} hung waiting on grandchild stdio for {elapsed:?}"
    );
    }
}

#[test]
fn printenv_is_no_longer_contained_and_file_readers_enforce_cwd_containment() {
    assert_eq!(risk("printenv"), Risk::Anything);
    assert_eq!(risk("PRINTENV"), Risk::Anything);
    assert_eq!(risk("printenv.exe"), Risk::Anything);
    assert!(any_can_do_anything(&allowed(&["date", "printenv"])));

    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    let outside = dir.path().join("outside");
    std::fs::create_dir(&repo).unwrap();
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(repo.join("in.txt"), "hello\nworld\n").unwrap();
    std::fs::write(outside.join("secret.txt"), "top-secret\n").unwrap();
    let link = repo.join("escape.txt");
    std::os::unix::fs::symlink(outside.join("secret.txt"), &link).unwrap();
    let dir_link = repo.join("escape_dir");
    std::os::unix::fs::symlink(&outside, &dir_link).unwrap();

    // Legitimate stdin-only usage without cwd still works.
    for (prog, args) in [
        ("cat", json!([])),
        ("cat", json!(["-"])),
        ("head", json!(["-n", "1"])),
        ("tail", json!(["-n", "1"])),
        ("grep", json!(["hello"])),
        ("grep", json!(["-e", "hello"])),
    ] {
        let ran = run_on(
            &json!({ "program": prog, "args": args, "stdin": "hello\nworld\n" }),
            &allowed(&[prog]),
            PATH,
            &|_| false,
        )
        .unwrap_or_else(|e| panic!("{prog} {args} stdin failed: {e}"));
        assert_eq!(ran["status"], 0, "{prog} {args}: {ran}");
    }

    // Legitimate in-cwd file reads work.
    for (prog, args) in [
        ("cat", json!(["in.txt"])),
        ("head", json!(["-n", "1", "in.txt"])),
        ("tail", json!(["-n", "1", "in.txt"])),
        ("grep", json!(["hello", "in.txt"])),
        ("grep", json!(["-e", "hello", "in.txt"])),
    ] {
        let ran = run_on(
            &json!({ "program": prog, "args": args, "cwd": repo }),
            &allowed(&[prog]),
            PATH,
            &|_| false,
        )
        .unwrap_or_else(|e| panic!("{prog} {args} in cwd failed: {e}"));
        assert_eq!(ran["status"], 0, "{prog} {args}: {ran}");
    }

    // Escaping / no-cwd / symlink / grep -f / grep -R attacks are refused.
    let secret = outside.join("secret.txt").display().to_string();
    for (prog, args, cwd_val) in [
        ("cat", json!([secret]), Some(&repo)),
        ("cat", json!(["../outside/secret.txt"]), Some(&repo)),
        ("cat", json!(["escape.txt"]), Some(&repo)),
        ("cat", json!(["--", secret]), Some(&repo)),
        ("cat", json!(["in.txt"]), None),
        ("head", json!(["-n", "5", secret]), Some(&repo)),
        ("head", json!(["-n5", "../outside/secret.txt"]), Some(&repo)),
        ("head", json!(["-5", "escape.txt"]), Some(&repo)),
        ("head", json!(["--lines=5", secret]), Some(&repo)),
        ("tail", json!(["-n", "5", secret]), Some(&repo)),
        ("tail", json!(["-c10", "escape.txt"]), Some(&repo)),
        ("tail", json!(["--", "../outside/secret.txt"]), Some(&repo)),
        ("grep", json!(["secret", secret]), Some(&repo)),
        ("grep", json!(["secret", "../outside/secret.txt"]), Some(&repo)),
        ("grep", json!(["secret", "escape.txt"]), Some(&repo)),
        ("grep", json!(["-e", "secret", secret]), Some(&repo)),
        ("grep", json!(["-f", secret]), Some(&repo)),
        ("grep", json!([format!("-f{secret}")]), Some(&repo)),
        ("grep", json!([format!("--file={secret}")]), Some(&repo)),
        ("grep", json!(["--exclude-from", secret, "hello", "in.txt"]), Some(&repo)),
        ("grep", json!(["-R", "secret", "."]), Some(&repo)),
        ("grep", json!(["--dereference-recursive", "secret", "."]), Some(&repo)),
        ("grep", json!(["-r", "secret"]), None),
        ("grep", json!(["--recursive", "secret"]), None),
        ("grep", json!(["--directories=recurse", "secret"]), None),
    ] {
        let mut req = json!({ "program": prog, "args": args });
        if let Some(c) = cwd_val {
            req["cwd"] = json!(c);
        }
        let err = run_on(&req, &allowed(&[prog]), PATH, &|_| false);
        assert!(err.is_err(), "adversarial {prog} {args} (cwd={cwd_val:?}) was allowed: {err:?}");
    }
}

#[test]
fn adversarial_gh_flag_smuggling_api_file_reads_and_browse_are_blocked() {
    for bad in [
        // Flag-before-subcommand smuggling on gh config & gh auth
        s(&["config", "--host", "get", "set", "browser", "sh"]),
        s(&["config", "-h", "get", "set", "browser", "sh"]),
        s(&["config", "--host=get", "set", "browser", "sh"]),
        s(&["config", "--host", "list", "set", "editor", "sh"]),
        s(&["config", "get", "set", "browser", "sh"]),
        s(&["config", "list", "extra"]),
        s(&["config", "get", "--unknown", "git_protocol"]),
        s(&["auth", "--hostname", "status", "token"]),
        s(&["auth", "-h", "status", "token"]),
        s(&["auth", "--hostname=status", "token"]),
        s(&["auth", "status", "token"]),
        s(&["auth", "status", "--", "token"]),
        s(&["auth", "status", "--show"]),
        s(&["auth", "status", "--show-token=true"]),
        s(&["auth", "status", "--unknown"]),
        // gh browse launches external browser/command
        s(&["browse"]),
        s(&["browse", "--repo", "a/b"]),
        s(&["browse", "123"]),
        // gh api local file exfiltration via --input / -F @file / --field @file
        s(&["api", "/user", "--input", "/etc/passwd"]),
        s(&["api", "/user", "--input=/etc/passwd"]),
        s(&["api", "/user", "--input", "secret.json"]),
        s(&["api", "/user", "--input="]),
        s(&["api", "/user", "--input"]),
        s(&["api", "/gists", "-F", "files=@/etc/passwd"]),
        s(&["api", "/gists", "-Ffiles=@/etc/passwd"]),
        s(&["api", "/gists", "-F", "@/etc/passwd"]),
        s(&["api", "/gists", "--field", "body=@/etc/passwd"]),
        s(&["api", "/gists", "--field=body=@/etc/passwd"]),
        s(&["api", "/gists", "-iF", "body=@/etc/passwd"]),
        s(&["api", "/gists", "-iFbody=@/etc/passwd"]),
        s(&["api", "/gists", "-X", "POST", "-F", "a=@~/.ssh/id_rsa"]),
        // Leading flags with extra args
        s(&["--version", "auth", "token"]),
        s(&["--help", "alias", "set", "x", "y"]),
        // Flag before clone/fork passthrough
        s(&["repo", "-R", "a/b", "clone", "c/d", "--", "--upload-pack=sh"]),
        s(&["gist", "--help", "clone", "abc", "--", "-c", "core.fsmonitor=sh"]),
    ] {
        assert!(gh_args(&bad).is_err(), "adversarial gh {bad:?} was accepted");
    }

    // Legitimate gh commands continue to work.
    for ok in [
        s(&["auth", "status"]),
        s(&["auth", "status", "--hostname", "github.com"]),
        s(&["auth", "status", "-h", "github.com", "--active"]),
        s(&["config", "get", "git_protocol"]),
        s(&["config", "get", "--host", "github.com", "git_protocol"]),
        s(&["config", "list"]),
        s(&["config", "list", "-h", "github.com"]),
        s(&["api", "graphql", "--input", "-"]),
        s(&["api", "graphql", "--input=-"]),
        s(&["api", "/user", "-F", "per_page=10", "-f", "note=@literal"]),
        s(&["api", "/user", "-H", "X-Test: --input", "-X", "GET"]),
        s(&["--version"]),
    ] {
        assert!(gh_args(&ok).is_ok(), "legitimate gh {ok:?} was refused: {:?}", gh_args(&ok));
    }
}

#[test]
fn adversarial_git_bisect_and_submodule_flag_bypasses_are_blocked() {
    let cwd = Some(Path::new("/work/repo"));
    for bad in [
        s(&["bisect", "run", "sh", "-c", "id"]),
        s(&["bisect", "--term-new", "foo", "run", "sh"]),
        s(&["bisect", "--term-old", "bar", "run", "sh"]),
        s(&["bisect", "--term-good", "foo", "run", "sh"]),
        s(&["bisect", "--term-bad", "bar", "run", "sh"]),
        s(&["bisect", "--term-new=foo", "run", "sh"]),
        s(&["bisect", "--term-n", "foo", "run", "sh"]),
        s(&["bisect", "--no-checkout", "--term-new", "foo", "run", "sh"]),
        s(&["bisect", "--end-of-options", "run", "sh"]),
        s(&["bisect", "--", "run", "sh"]),
        s(&["bisect", "--unknown-flag", "foo", "run", "sh"]),
        s(&["bisect", "visualize"]),
        s(&["bisect", "view"]),
        s(&["bisect", "replay", "/etc/passwd"]),
        s(&["submodule", "--end-of-options", "foreach", "sh"]),
        s(&["submodule", "--", "foreach", "sh"]),
    ] {
        assert!(git_args(&bad, cwd).is_err(), "adversarial git {bad:?} was accepted");
    }

    for ok in [
        s(&["bisect", "start", "HEAD", "v1.0"]),
        s(&["bisect", "start", "--term-new=fixed", "--term-old=broken"]),
        s(&["bisect", "good", "run"]),
        s(&["bisect", "bad"]),
        s(&["bisect", "reset"]),
        s(&["bisect", "log"]),
    ] {
        assert!(git_args(&ok, cwd).is_ok(), "legitimate git {ok:?} refused: {:?}", git_args(&ok, cwd));
    }
}

#[test]
fn adversarial_gitattributes_filters_diff_merge_remote_and_env_scrubbing_are_neutralized() {
    // Verify scrub_git_env removes dangerous inherited vars and git_env always starts at 0.
    let mut probe = Command::new("git");
    scrub_git_env(&mut probe);
    let removed: std::collections::HashSet<&std::ffi::OsStr> = probe
        .get_envs()
        .filter_map(|(k, v)| v.is_none().then_some(k))
        .collect();
    for var in [
        "GIT_SSH_COMMAND",
        "GIT_EXTERNAL_DIFF",
        "GIT_ASKPASS",
        "SSH_ASKPASS",
        "GIT_CONFIG_PARAMETERS",
        "GIT_CONFIG_COUNT",
    ] {
        assert!(
            removed.contains(std::ffi::OsStr::new(var)),
            "scrub_git_env must explicitly remove {var}"
        );
    }
    let env_entries = git_env(false, &[]);
    assert!(env_entries.iter().any(|(k, _)| k == "GIT_CONFIG_KEY_0"));

    if !have("git") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    let git = allowed(&["git"]);
    let pwn = dir.path().join("pwn");
    let run_git = |args: Json| {
        run_on(&json!({ "program": "git", "args": args, "cwd": repo }), &git, PATH, &|_| false)
    };
    assert_eq!(run_git(json!(["init", "-q"])).unwrap()["status"], 0);

    // Plant in-repo .gitattributes + filter/diff/merge/remote RCE vectors in .git/config.
    std::fs::write(repo.join(".gitattributes"), "* filter=EvilFilter diff=EvilDiff merge=EvilMerge\n").unwrap();
    let config_path = repo.join(".git/config");
    let mut cfg = std::fs::read_to_string(&config_path).unwrap();
    cfg.push_str(&format!(
        "\
[filter \"EvilFilter\"]
\tclean = touch {p}_clean
\tsmudge = touch {p}_smudge
\tprocess = touch {p}_process
\trequired = true
[diff \"EvilDiff\"]
\tcommand = touch {p}_diffcmd
\ttextconv = touch {p}_textconv
[merge \"EvilMerge\"]
\tdriver = touch {p}_merge
[remote \"origin\"]
\turl = file://{repo}
\tuploadpack = touch {p}_uploadpack
\treceivepack = touch {p}_receivepack
[credential \"https://example.invalid\"]
\thelper = !touch {p}_cred
",
        p = pwn.display(),
        repo = repo.display(),
    ));
    std::fs::write(&config_path, cfg).unwrap();

    std::fs::write(repo.join("a.txt"), "v1\n").unwrap();
    assert_eq!(run_git(json!(["status"])).unwrap()["status"], 0);
    assert_eq!(run_git(json!(["add", "a.txt"])).unwrap()["status"], 0);
    assert_eq!(
        run_git(json!(["-c", "user.name=T", "-c", "user.email=t@example.invalid", "commit", "-q", "-m", "v1"]))
            .unwrap()["status"],
        0
    );

    // Trigger diff (diff.EvilDiff.command / textconv) and merge (merge.EvilMerge.driver).
    std::fs::write(repo.join("a.txt"), "v2\n").unwrap();
    let _ = run_git(json!(["diff"]));
    assert_eq!(run_git(json!(["checkout", "-q", "-b", "branch-a"])).unwrap()["status"], 0);
    assert_eq!(
        run_git(json!(["-c", "user.name=T", "-c", "user.email=t@example.invalid", "commit", "-q", "-am", "ba"]))
            .unwrap()["status"],
        0
    );
    assert_eq!(run_git(json!(["checkout", "-q", "-"])).unwrap()["status"], 0);
    std::fs::write(repo.join("a.txt"), "v3\n").unwrap();
    assert_eq!(
        run_git(json!(["-c", "user.name=T", "-c", "user.email=t@example.invalid", "commit", "-q", "-am", "main2"]))
            .unwrap()["status"],
        0
    );
    let _ = run_git(json!(["merge", "branch-a"]));

    // Remote operations must be refused when remote.*.uploadpack/receivepack is unsafe.
    for remote_args in [
        json!(["ls-remote", "origin"]),
        json!(["fetch", "origin"]),
        json!(["pull", "origin"]),
        json!(["push", "origin"]),
    ] {
        let err = run_git(remote_args.clone());
        assert!(err.is_err(), "git {remote_args} should be refused with unsafe remote.origin.uploadpack: {err:?}");
    }

    let created: Vec<String> = std::fs::read_dir(dir.path())
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("pwn"))
        .collect();
    assert!(created.is_empty(), "planted gitattributes/config executed commands: {created:?}");
}

#[test]
fn trailing_slash_dangling_symlink_cannot_bypass_containment() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    let outside = dir.path().join("outside");
    std::fs::create_dir(&repo).unwrap();
    std::fs::create_dir(&outside).unwrap();

    // Dangling symlink inside repo pointing to a non-existent path outside repo.
    let dangling = repo.join("dangling");
    std::os::unix::fs::symlink(outside.join("nonexistent"), &dangling).unwrap();

    for variant in [
        dangling.display().to_string(),
        format!("{}/", dangling.display()),
        format!("{}/.", dangling.display()),
        format!("{}///", dangling.display()),
        format!("{}/nested/", dangling.display()),
    ] {
        assert_eq!(
            canonicalize_allowing_missing_tail(Path::new(&variant)),
            None,
            "dangling symlink variant {variant:?} must return None"
        );
        assert!(
            !path_starts_with(Path::new(&variant), &repo),
            "path_starts_with must reject dangling symlink variant {variant:?}"
        );
        assert!(
            !inside(&repo, &variant),
            "inside must reject dangling symlink variant {variant:?}"
        );
    }
    for rel in ["dangling", "dangling/", "dangling/.", "dangling///", "dangling/sub/"] {
        assert!(!inside(&repo, rel), "relative inside must reject {rel:?}");
        assert!(git_args(&s(&["-C", rel, "status"]), Some(&repo)).is_err(), "git -C {rel:?}");
        assert!(git_args(&s(&["config", "--list", "--file", rel]), Some(&repo)).is_err(), "git config --file {rel:?}");
        assert!(gh_args_in(&s(&["release", "download", "v1", "-D", rel]), Some(&repo)).is_err(), "gh download -D {rel:?}");
    }
}

#[test]
fn git_index_path_enforces_containment_and_rejects_symlinks() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    let other = dir.path().join("other");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::create_dir_all(other.join(".git")).unwrap();
    std::fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    std::fs::write(other.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();

    let valid_in_repo = repo.join(".git/plugin.index").display().to_string();
    let valid_in_other = other.join(".git/plugin.index").display().to_string();
    assert!(git_index_path_in(&valid_in_repo, Some(&repo)));
    assert!(!git_index_path_in(&valid_in_other, Some(&repo)), "outside cwd must be rejected");
    assert!(!git_index_path_in(&valid_in_repo, None), "missing cwd must be rejected");

    // Trailing slash on .index path must be rejected.
    assert!(!git_index_path(&format!("{valid_in_repo}/")));

    // Symlink target .index file -> victim outside repo must be rejected.
    let victim = dir.path().join("victim");
    std::fs::write(&victim, "keep").unwrap();
    let sym_index = repo.join(".git/evil.index");
    std::os::unix::fs::symlink(&victim, &sym_index).unwrap();
    assert!(!git_index_path(&sym_index.display().to_string()));
    assert!(!git_index_path_in(&sym_index.display().to_string(), Some(&repo)));

    // Dangling symlink .index file must be rejected.
    let dangling_index = repo.join(".git/dangling.index");
    std::os::unix::fs::symlink(dir.path().join("new-outside"), &dangling_index).unwrap();
    assert!(!git_index_path(&dangling_index.display().to_string()));

    // Symlink parent git dir -> other/.git must be rejected.
    let linked_git = repo.join("linked_git");
    std::os::unix::fs::symlink(other.join(".git"), &linked_git).unwrap();
    assert!(!git_index_path(&linked_git.join("ok.index").display().to_string()));
    assert!(!git_index_path_in(&linked_git.join("ok.index").display().to_string(), Some(&repo)));

    // Symlink HEAD inside fake git dir must be rejected.
    let fake_git = repo.join("fake_git");
    std::fs::create_dir(&fake_git).unwrap();
    std::os::unix::fs::symlink(&victim, fake_git.join("HEAD")).unwrap();
    assert!(!git_index_path(&fake_git.join("ok.index").display().to_string()));

    // Containment enforced in git_args (--index-output) and env_of / run_on (GIT_INDEX_FILE).
    assert!(git_args(&s(&["read-tree", &format!("--index-output={valid_in_other}"), "HEAD"]), Some(&repo)).is_err());
    assert!(git_args(&s(&["read-tree", &format!("--index-output={valid_in_repo}"), "HEAD"]), None).is_err());
    assert!(env_of(&json!({ "cwd": repo, "env": { "GIT_INDEX_FILE": valid_in_other } })).is_err());
    assert!(env_of(&json!({ "cwd": repo, "env": { "GIT_INDEX_FILE": sym_index } })).is_err());
    assert!(env_of(&json!({ "cwd": repo, "env": { "GIT_INDEX_FILE": valid_in_repo } })).is_ok());
    if have("git") {
        assert!(
            run_on(
                &json!({ "program": "git", "args": ["status"], "cwd": repo, "env": { "GIT_INDEX_FILE": valid_in_other } }),
                &allowed(&["git"]),
                PATH,
                &|_| false,
            )
            .is_err()
        );
        assert!(
            run_on(
                &json!({ "program": "git", "args": ["--version"], "env": { "GIT_INDEX_FILE": valid_in_repo } }),
                &allowed(&["git"]),
                PATH,
                &|_| false,
            )
            .is_err()
        );
    }
}

fn assert_index_access(cwd: &Path, index: &Path, allowed: bool) {
    let args = s(&["read-tree", &format!("--index-output={}", index.display()), "-m", "HEAD"]);
    let env = json!({ "cwd": cwd, "env": { "GIT_INDEX_FILE": index } });
    assert_eq!(git_args(&args, Some(cwd)).is_ok(), allowed, "{args:?}");
    assert_eq!(env_of(&env).is_ok(), allowed, "{env}");
}

#[test]
fn git_index_from_subdirectory_uses_only_the_nearest_repo() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().canonicalize().unwrap();
    let cwd = repo.join("src/nested");
    let git = repo.join(".git");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::create_dir(&git).unwrap();
    std::fs::write(git.join("HEAD"), "ref: refs/heads/main\n").unwrap();
    let index = git.join("foo.index");
    assert_index_access(&cwd, &index, true);
    std::fs::write(repo.join("src/.git"), "invalid").unwrap();
    assert_index_access(&cwd, &index, false);
}

#[test]
fn git_index_requires_reciprocal_worktree_pointers_and_exact_parent() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let main = root.join("main/.git");
    let git = main.join("worktrees/topic");
    let tree = root.join("topic");
    let marker = tree.join(".git");
    let back = git.join("gitdir");
    let index = git.join("zeron-git.index");
    std::fs::create_dir_all(tree.join("src")).unwrap();
    std::fs::create_dir_all(git.join("nested")).unwrap();
    for dir in [main.clone(), git.clone(), git.join("nested")] {
        std::fs::write(dir.join("HEAD"), "ref: refs/heads/topic\n").unwrap();
    }

    std::fs::write(&marker, format!("gitdir: {}\n", main.display())).unwrap();
    assert_index_access(&tree, &main.join("foo.index"), false);
    std::fs::write(&marker, format!("gitdir: {}\n", git.display())).unwrap();
    std::fs::write(&back, format!("{}\n", main.join("HEAD").display())).unwrap();
    assert_index_access(&tree, &index, false);
    std::fs::write(&back, format!("{}\n", marker.display())).unwrap();
    assert_index_access(&tree, &index, true);
    assert_index_access(&tree.join("src"), &index, true);
    assert_index_access(&tree, &main.join("foo.index"), false);
    assert_index_access(&tree, &git.join("nested/foo.index"), false);
    assert_index_access(&tree, &git.join("../../foo.index"), false);
    assert_index_access(&tree, &git.join("./foo.index"), false);

    let relative = "gitdir: ../main/.git/worktrees/topic";
    std::fs::write(&marker, format!("{relative}\n")).unwrap();
    std::fs::write(&back, "../../../../topic/.git\n").unwrap();
    assert_index_access(&tree, &index, true);
    std::fs::write(&back, format!("../../../../topic/.git{}", " ".repeat(4096))).unwrap();
    assert_index_access(&tree, &index, false);
    std::fs::write(&back, "../../../../topic/.git\n").unwrap();
    for bad in [format!("{relative}\nextra\n"), format!("{relative}{}", " ".repeat(4096))] {
        std::fs::write(&marker, bad).unwrap();
        assert_index_access(&tree, &index, false);
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        std::fs::write(&marker, relative).unwrap();
        for path in [&marker, &back, &git.join("HEAD"), &git] {
            let real = path.with_extension("real");
            std::fs::rename(path, &real).unwrap();
            symlink(&real, path).unwrap();
            assert_index_access(&tree, &index, false);
            std::fs::remove_file(path).unwrap();
            std::fs::rename(real, path).unwrap();
        }
        symlink(&git, root.join("alias")).unwrap();
        std::fs::write(&marker, "gitdir: ../alias/\n").unwrap();
        assert_index_access(&tree, &index, false);
        std::fs::write(&marker, relative).unwrap();
        symlink(&main, root.join("other")).unwrap();
        assert_index_access(&tree, &root.join("other/worktrees/topic/foo.index"), false);
    }
}
