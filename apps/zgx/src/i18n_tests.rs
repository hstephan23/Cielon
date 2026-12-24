use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

fn ui() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui")
}

fn catalog_at(path: &Path) -> BTreeMap<String, String> {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let json: serde_json::Value = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut out = BTreeMap::new();
    fn walk(prefix: &str, v: &serde_json::Value, out: &mut BTreeMap<String, String>) {
        match v {
            serde_json::Value::Object(map) => {
                for (k, v) in map {
                    let key = if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") };
                    walk(&key, v, out);
                }
            }
            serde_json::Value::String(s) => {
                out.insert(prefix.to_string(), s.clone());
            }
            other => panic!("{prefix}: a message is a string, not {other}"),
        }
    }
    walk("", &json, &mut out);
    out
}

fn catalog(name: &str) -> BTreeMap<String, String> {
    catalog_at(&ui().join("locales").join(name))
}

fn translations() -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(ui().join("locales"))
        .unwrap()
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| n.ends_with(".json") && n != "en.json" && !n.starts_with("en-XA"))
        .collect();
    names.sort();
    names
}

fn arguments(message: &str) -> Result<BTreeSet<String>, String> {
    let chars: Vec<char> = message.chars().collect();
    let mut names = BTreeSet::new();
    let mut i = 0;
    text(&chars, &mut i, 0, &mut names)?;
    if i < chars.len() {
        return Err(format!("an unmatched }} at {i}"));
    }
    Ok(names)
}

fn text(c: &[char], i: &mut usize, depth: usize, names: &mut BTreeSet<String>) -> Result<(), String> {
    while *i < c.len() {
        match c[*i] {
            '{' => argument(c, i, names)?,
            '}' if depth > 0 => return Ok(()),
            '}' => return Err(format!("an unmatched }} at {i}")),
            '\'' if c.get(*i + 1) == Some(&'\'') => *i += 2,
            '\'' if matches!(c.get(*i + 1), Some('{' | '}' | '#' | '|')) => {
                *i += 1;
                while *i < c.len() && c[*i] != '\'' {
                    *i += 1;
                }
                *i += 1;
            }
            _ => *i += 1,
        }
    }
    if depth > 0 { Err("a branch never closes".into()) } else { Ok(()) }
}

fn word(c: &[char], i: &mut usize) -> String {
    while *i < c.len() && c[*i].is_whitespace() {
        *i += 1;
    }
    let start = *i;
    while *i < c.len() && (c[*i].is_alphanumeric() || matches!(c[*i], '_' | '.' | '=' | '-')) {
        *i += 1;
    }
    let w: String = c[start..*i].iter().collect();
    while *i < c.len() && c[*i].is_whitespace() {
        *i += 1;
    }
    w
}

fn argument(c: &[char], i: &mut usize, names: &mut BTreeSet<String>) -> Result<(), String> {
    *i += 1;
    let name = word(c, i);
    if name.is_empty() {
        return Err(format!("an argument without a name at {i}"));
    }
    names.insert(name);
    match c.get(*i) {
        Some('}') => {
            *i += 1;
            return Ok(());
        }
        Some(',') => *i += 1,
        _ => return Err(format!("expected , or }} after an argument at {i}")),
    }
    let kind = word(c, i);
    if matches!(kind.as_str(), "plural" | "select" | "selectordinal") {
        if c.get(*i) != Some(&',') {
            return Err(format!("expected , after {kind}"));
        }
        *i += 1;
        let mut branches = 0;
        loop {
            let key = word(c, i);
            if key.is_empty() {
                break;
            }
            if c.get(*i) != Some(&'{') {
                return Err(format!("expected {{ after `{key}`"));
            }
            *i += 1;
            text(c, i, 1, names)?;
            *i += 1;
            branches += 1;
        }
        if branches == 0 || c.get(*i) != Some(&'}') {
            return Err(format!("{kind} doesn't close"));
        }
        *i += 1;
        return Ok(());
    }
    while *i < c.len() && c[*i] != '}' {
        *i += 1;
    }
    if *i >= c.len() {
        return Err(format!("{kind} doesn't close"));
    }
    *i += 1;
    Ok(())
}

fn keys_named() -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    fn walk(dir: &Path, out: &mut BTreeMap<String, String>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            if path.is_dir() {
                if name != ".zgx" && name != "locales" {
                    walk(&path, out);
                }
            } else if name.ends_with(".luau") && name != "files_snapshot.luau" {
                let text = std::fs::read_to_string(&path).unwrap_or_default();
                for (n, line) in text.lines().enumerate() {
                    let code = match line.find("--") {
                        Some(at) => &line[..at],
                        None => line,
                    };
                    let mut rest = code;
                    while let Some((at, len)) = ["ui.t(", "locale.t(", "locale.s("]
                        .iter()
                        .filter_map(|p| rest.find(p).map(|at| (at, p.len())))
                        .min()
                    {
                        rest = &rest[at + len..];
                        let trimmed = rest.trim_start();
                        let Some(quote) = trimmed.chars().next().filter(|q| matches!(q, '"' | '\'')) else {
                            continue;
                        };
                        let body = &trimmed[1..];
                        if let Some(end) = body.find(quote) {
                            let key = &body[..end];
                            out.entry(key.to_string())
                                .or_insert_with(|| format!("{}:{}", path.strip_prefix(ui()).unwrap_or(&path).display(), n + 1));
                        }
                    }
                }
            }
        }
    }
    walk(&ui(), &mut out);
    out
}

#[test]
fn every_message_parses() {
    let mut bad = Vec::new();
    for name in std::iter::once("en.json".to_string()).chain(translations()) {
        for (key, message) in catalog(&name) {
            if let Err(e) = arguments(&message) {
                bad.push(format!("{name}: {key}: {e}: {message:?}"));
            }
        }
    }
    assert!(bad.is_empty(), "messages that don't parse:\n{}", bad.join("\n"));
}

#[test]
fn every_key_the_scripts_name_is_in_every_locale() {
    let en = catalog("en.json");
    let named = keys_named();
    assert!(!named.is_empty(), "no ui.t keys found under ui/");
    let mut missing = Vec::new();
    for (key, at) in &named {
        if !en.contains_key(key) {
            missing.push(format!("en.json lacks {key} ({at})"));
        }
    }
    for name in translations() {
        let other = catalog(&name);
        for key in en.keys() {
            if !other.contains_key(key) {
                missing.push(format!("{name} lacks {key}"));
            }
        }
        for key in other.keys() {
            if !en.contains_key(key) {
                missing.push(format!("{name} has {key}, which en.json doesn't"));
            }
        }
    }
    assert!(missing.is_empty(), "{} keys out of step:\n{}", missing.len(), missing.join("\n"));
}

#[test]
fn translations_name_the_arguments_english_does() {
    let en = catalog("en.json");
    let mut bad = Vec::new();
    for name in translations() {
        for (key, message) in catalog(&name) {
            let (Some(source), Ok(theirs)) = (en.get(&key), arguments(&message)) else { continue };
            let Ok(ours) = arguments(source) else { continue };
            if ours != theirs {
                bad.push(format!("{name}: {key}: {theirs:?}, English names {ours:?}"));
            }
        }
    }
    assert!(bad.is_empty(), "placeholders that don't match English:\n{}", bad.join("\n"));
}

#[test]
fn the_argument_reader_knows_icu() {
    let names = |m: &str| arguments(m).unwrap().into_iter().collect::<Vec<_>>();
    assert_eq!(names("Delete {name}?"), ["name"]);
    assert_eq!(names("{n, plural, one {# file} other {# files in {dir}}}"), ["dir", "n"]);
    assert_eq!(names("{m, select, 1 {Jan} other {}} {day}"), ["day", "m"]);
    assert_eq!(names("Don't use '{'braces'}'"), Vec::<String>::new());
    assert!(arguments("{n, plural, one {# file}").is_err());
    assert!(arguments("oops }").is_err());
}

#[test]
fn no_this_mac_remains_in_locale_catalogs() {
    let mut dirs = vec![ui().join("locales")];
    let builtin = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("plugins-builtin");
    if let Ok(entries) = std::fs::read_dir(&builtin) {
        for entry in entries.flatten() {
            let locales = entry.path().join("locales");
            if locales.is_dir() {
                dirs.push(locales);
            }
        }
    }
    let mut bad = Vec::new();
    for dir in dirs {
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            if !name.ends_with(".json") || name.starts_with("en-XA") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            let json: serde_json::Value = serde_json::from_str(&text).unwrap();
            fn walk(prefix: &str, v: &serde_json::Value, path: &Path, bad: &mut Vec<String>) {
                match v {
                    serde_json::Value::Object(map) => {
                        for (k, v) in map {
                            let key = if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") };
                            walk(&key, v, path, bad);
                        }
                    }
                    serde_json::Value::String(s) => {
                        let lower = s.to_ascii_lowercase();
                        if lower.contains("this mac") || s.contains("这台 Mac") || s.contains("此 Mac") {
                            bad.push(format!("{}: {prefix} = {s:?}", path.display()));
                        }
                    }
                    _ => {}
                }
            }
            walk("", &json, &path, &mut bad);
        }
    }
    assert!(bad.is_empty(), "Mac-only device wording left in locales:\n{}", bad.join("\n"));
}

#[test]
fn file_manager_labels_follow_the_host_platform() {
    use zgx_script::{ScriptHost, testing::TestApp};

    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("probe.luau");
    std::fs::write(
        &script,
        r#"
local locale = require("@ds/locale")
local Links = require("@ds/links")

local p = locale.platform()
local file_entries = Links.file { reveal = function() end }
local link_reveal = if #file_entries > 0 then file_entries[1].label else ""
return ui.column {
	ui.text { "tree=" .. locale.s("ds.file_tree.reveal", { platform = p }) },
	ui.text { "viewer=" .. locale.s("ds.file_viewer.reveal", { platform = p }) },
	ui.text { "links=" .. link_reveal },
	ui.text { "lightbox=" .. locale.s("ds.lightbox.show_in_finder", { platform = p }) },
	ui.text { "reply=" .. locale.s("ds.reply_picture.show_in_finder", { platform = p }) },
	ui.text { "failed=" .. locale.s("ds.lightbox.reveal_failed", { platform = p }) },
	ui.text { "projects=" .. locale.s("settings.projects.show", { platform = p }) },
	ui.text { "download=" .. locale.s("panel.browser.download.show", { platform = p }) },
	ui.text { "workspace=" .. locale.s("files.workspace.not_revealed", { name = "a.txt", platform = p }) },
}
"#,
    )
    .unwrap();

    let entry = ui().join("app.luau");
    for (platform, expected) in [("macos", "Finder"), ("linux", "File Manager"), ("windows", "Explorer")] {
        let script_path = script.clone();
        let entry_path = entry.clone();
        let mut app = TestApp::new(move |runtime| {
            let host = crate::plugins::lend_design_system(ScriptHost::new(runtime, script_path), &entry_path);
            host.shared("platform", platform);
            host
        });
        app.frames(5);
        assert_eq!(app.error(), None, "probe script failed on {platform}");
        let tree = app.tree();
        for want in [
            format!("tree=Reveal in {expected}"),
            format!("viewer=Reveal in {expected}"),
            format!("links=Reveal in {expected}"),
            format!("lightbox=Show in {expected}"),
            format!("reply=Show in {expected}"),
            format!("failed=Couldn't show it in {expected}"),
            format!("projects=Show in {expected}"),
            format!("download=Show in {expected}"),
            format!("workspace=a.txt couldn't be shown in {expected}"),
        ] {
            assert!(
                tree.contains(&want),
                "platform {platform}: expected {want:?} in rendered text:\n{tree}"
            );
        }
    }
}

fn rendered_arguments(message: &str) -> Result<BTreeSet<String>, String> {
    let chars: Vec<char> = message.chars().collect();
    let mut names = BTreeSet::new();
    let mut i = 0;
    let _ = text_rendered(&chars, &mut i, 0, &mut names)?;
    if i < chars.len() {
        return Err(format!("an unmatched }} at {i}"));
    }
    Ok(names)
}

fn text_rendered(c: &[char], i: &mut usize, depth: usize, names: &mut BTreeSet<String>) -> Result<bool, String> {
    let mut saw_hash = false;
    while *i < c.len() {
        match c[*i] {
            '{' => argument_rendered(c, i, names)?,
            '}' if depth > 0 => return Ok(saw_hash),
            '}' => return Err(format!("an unmatched }} at {i}")),
            '#' if depth > 0 => {
                saw_hash = true;
                *i += 1;
            }
            '\'' if c.get(*i + 1) == Some(&'\'') => *i += 2,
            '\'' if matches!(c.get(*i + 1), Some('{' | '}' | '#' | '|')) => {
                *i += 1;
                while *i < c.len() && c[*i] != '\'' {
                    *i += 1;
                }
                *i += 1;
            }
            _ => *i += 1,
        }
    }
    if depth > 0 { Err("a branch never closes".into()) } else { Ok(saw_hash) }
}

fn argument_rendered(c: &[char], i: &mut usize, names: &mut BTreeSet<String>) -> Result<(), String> {
    *i += 1;
    let name = word(c, i);
    if name.is_empty() {
        return Err(format!("an argument without a name at {i}"));
    }
    match c.get(*i) {
        Some('}') => {
            names.insert(name);
            *i += 1;
            return Ok(());
        }
        Some(',') => *i += 1,
        _ => return Err(format!("expected , or }} after an argument at {i}")),
    }
    let kind = word(c, i);
    if matches!(kind.as_str(), "plural" | "select" | "selectordinal") {
        if c.get(*i) != Some(&',') {
            return Err(format!("expected , after {kind}"));
        }
        *i += 1;
        let mut branches = 0;
        let mut uses_hash = false;
        loop {
            let key = word(c, i);
            if key.is_empty() {
                break;
            }
            if c.get(*i) != Some(&'{') {
                return Err(format!("expected {{ after `{key}`"));
            }
            *i += 1;
            uses_hash |= text_rendered(c, i, 1, names)?;
            *i += 1;
            branches += 1;
        }
        if branches == 0 || c.get(*i) != Some(&'}') {
            return Err(format!("{kind} doesn't close"));
        }
        // `select` always carries semantic branch meaning; `plural`/`selectordinal` only
        // requires the argument in languages without plural inflection if `#` renders the number.
        if kind == "select" || uses_hash {
            names.insert(name);
        }
        *i += 1;
        return Ok(());
    }
    names.insert(name);
    while *i < c.len() && c[*i] != '}' {
        *i += 1;
    }
    if *i >= c.len() {
        return Err(format!("{kind} doesn't close"));
    }
    *i += 1;
    Ok(())
}

fn builtin_plugin_locale_dirs() -> Vec<(String, PathBuf)> {
    let builtin = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("plugins-builtin");
    let mut dirs = Vec::new();
    for entry in std::fs::read_dir(&builtin).unwrap().flatten() {
        let locales = entry.path().join("locales");
        if locales.is_dir() {
            dirs.push((entry.file_name().to_string_lossy().into_owned(), locales));
        }
    }
    dirs.sort_by(|a, b| a.0.cmp(&b.0));
    dirs
}

#[test]
fn builtin_plugins_locales_parse_and_have_key_and_icu_placeholder_parity() {
    let plugins = builtin_plugin_locale_dirs();
    let plugin_names: Vec<&str> = plugins.iter().map(|(n, _)| n.as_str()).collect();
    assert!(
        plugin_names.contains(&"git")
            && plugin_names.contains(&"github")
            && plugin_names.contains(&"parallax-scenes"),
        "expected built-in plugin locale directories, found: {plugin_names:?}"
    );

    // Sanity-check `rendered_arguments` vs `arguments`.
    assert_eq!(
        rendered_arguments("{n, plural, one {# file} other {# files in {dir}}}")
            .unwrap()
            .into_iter()
            .collect::<Vec<_>>(),
        ["dir", "n"]
    );
    assert_eq!(
        rendered_arguments("{n, plural, one {Parent} other {Parents}}")
            .unwrap()
            .into_iter()
            .collect::<Vec<_>>(),
        Vec::<String>::new()
    );
    assert_eq!(
        rendered_arguments("{m, select, 1 {Jan} other {}} {day}")
            .unwrap()
            .into_iter()
            .collect::<Vec<_>>(),
        ["day", "m"]
    );

    let mut parse_errors = Vec::new();
    let mut key_errors = Vec::new();
    let mut placeholder_errors = Vec::new();

    for (plugin, dir) in plugins {
        let en_path = dir.join("en.json");
        assert!(en_path.is_file(), "{plugin} is missing locales/en.json");
        let zh_path = dir.join("zh-Hans.json");
        assert!(zh_path.is_file(), "{plugin} is missing locales/zh-Hans.json");

        let en = catalog_at(&en_path);
        assert!(!en.is_empty(), "{plugin}/locales/en.json is empty");
        for (key, message) in &en {
            if let Err(e) = arguments(message) {
                parse_errors.push(format!("{plugin}/en.json: {key}: {e}: {message:?}"));
            }
        }

        let mut locale_files: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .filter(|n| n.ends_with(".json") && n != "en.json" && !n.starts_with("en-XA"))
            .collect();
        locale_files.sort();
        assert!(
            locale_files.iter().any(|n| n == "zh-Hans.json"),
            "{plugin} lacks zh-Hans.json"
        );

        for name in locale_files {
            let other = catalog_at(&dir.join(&name));
            for key in en.keys() {
                if !other.contains_key(key) {
                    key_errors.push(format!("{plugin}/{name} lacks {key}"));
                }
            }
            for key in other.keys() {
                if !en.contains_key(key) {
                    key_errors.push(format!("{plugin}/{name} has {key}, which en.json doesn't"));
                }
            }
            for (key, message) in &other {
                let theirs = match arguments(message) {
                    Ok(args) => args,
                    Err(e) => {
                        parse_errors.push(format!("{plugin}/{name}: {key}: {e}: {message:?}"));
                        continue;
                    }
                };
                let Some(source) = en.get(key) else { continue };
                let (Ok(ours), Ok(required)) = (arguments(source), rendered_arguments(source)) else {
                    continue;
                };
                if !theirs.is_subset(&ours) || !required.is_subset(&theirs) {
                    placeholder_errors.push(format!(
                        "{plugin}/{name}: {key}: got {theirs:?}, English names {ours:?} (required {required:?})"
                    ));
                }
            }
        }
    }

    assert!(
        parse_errors.is_empty(),
        "built-in plugin locale messages that fail ICU parsing:\n{}",
        parse_errors.join("\n")
    );
    assert!(
        key_errors.is_empty(),
        "built-in plugin locale keys out of step:\n{}",
        key_errors.join("\n")
    );
    assert!(
        placeholder_errors.is_empty(),
        "built-in plugin locale ICU placeholder mismatches:\n{}",
        placeholder_errors.join("\n")
    );
}

#[test]
fn zeron_v2_tokens_cover_all_default_zeron_tokens() {
    use zgx_script::{ScriptHost, testing::TestApp};

    // Collect every `$zeron.<path>` token referenced in default UI scripts,
    // plus every token group restored from `ds/tokens.luau` into `zeron-v2/ds/tokens.luau`.
    let mut tokens: BTreeSet<String> = [
        "zeron.inset.gap",
        "zeron.inset.radius",
        "zeron.inset.inner_radius",
        "zeron.inset.bg",
        "zeron.inset.active",
        "zeron.inset.inactive",
        "zeron.inset.edge",
        "zeron.inset.edge_hover",
        "zeron.inset.dim",
        "zeron.inset.dim_hover",
        "zeron.inset.pane_dim",
        "zeron.inset.focus_edge",
        "zeron.inset.drop",
        "zeron.inset.drop_edge",
        "zeron.panel.tint",
        "zeron.sidebar.tint",
        "zeron.sidebar.solid",
        "zeron.bar.hover",
        "zeron.bar.pressed",
        "zeron.bar.ink",
        "zeron.tab.w",
        "zeron.tab.gap",
        "zeron.tab.size",
        "zeron.tab.selected",
        "zeron.tab.hover",
        "zeron.field.glass",
        "zeron.field.glass_hover",
        "zeron.settings.tint",
        "zeron.settings.note",
        "zeron.settings.comment",
    ]
    .into_iter()
    .map(String::from)
    .collect();

    fn collect_refs(dir: &Path, out: &mut BTreeSet<String>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if path.is_dir() {
                if !matches!(name.as_str(), ".zgx" | "locales" | "templates" | "demos") {
                    collect_refs(&path, out);
                }
            } else if name.ends_with(".luau") {
                let text = std::fs::read_to_string(&path).unwrap_or_default();
                let mut rest = text.as_str();
                while let Some(at) = rest.find("$zeron.") {
                    rest = &rest[at + 1..];
                    let end = rest
                        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '.' || c == '_'))
                        .unwrap_or(rest.len());
                    let tok = &rest[..end];
                    if tok.starts_with("zeron.") && !tok.ends_with('.') {
                        out.insert(tok.to_string());
                    }
                    rest = &rest[end..];
                }
            }
        }
    }
    collect_refs(&ui(), &mut tokens);
    assert!(tokens.len() > 100, "expected to discover default $zeron.* tokens");

    let list_luau: String = tokens
        .iter()
        .map(|t| format!("\t\"{t}\","))
        .collect::<Vec<_>>()
        .join("\n");

    let probe_src = |theme_name: &str| {
        format!(
            r#"
ui.theme.strict("error")
local tokens = require("@ds/tokens")
tokens.setup()
ui.theme.follow_system(false)
ui.theme.current:set("{theme_name}")
local wanted = {{
{list_luau}
}}
return ui.column {{
	ui.text {{
		id = "present",
		function(): string
			local _ = ui.theme.current:get()
			local present = {{}}
			for _, name in wanted do
				local v = ui.theme.get(name)
				if v ~= nil then
					table.insert(present, name)
				end
			end
			return table.concat(present, "\n")
		end,
	}},
}}
"#
        )
    };

    let dir = tempfile::tempdir().unwrap();
    let templates = dir.path().join("templates");
    crate::plugins::live::sync_zeron(&ui(), &templates).unwrap();
    let v2_src = ui().join("templates/zeron-v2");
    for (rel, path) in crate::plugins::live::files(&v2_src, |_| true) {
        let dest = templates.join("zeron-v2").join(rel);
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::copy(path, dest).unwrap();
    }

    let query_present = |template_id: &str, theme_name: &str| -> BTreeSet<String> {
        crate::plugins::live::compose(&templates, template_id, &Default::default(), false).unwrap();
        let live_dir = templates.join(crate::plugins::live::LIVE);
        let probe = live_dir.join("token_probe.luau");
        std::fs::write(&probe, probe_src(theme_name)).unwrap();
        let entry = live_dir.join("app.luau");
        let mut app = TestApp::new(move |runtime| {
            crate::plugins::lend_design_system(ScriptHost::new(runtime, probe), &entry)
        });
        app.frames(5);
        assert_eq!(
            app.error(),
            None,
            "{template_id} ({theme_name}) failed to load tokens: {:?}",
            app.error()
        );
        app.text("present")
            .lines()
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect()
    };

    for theme in ["zeron-dark", "zeron-light"] {
        let default_present = query_present(crate::plugins::live::BUILTIN, theme);
        let v2_present = query_present("zeron-v2", theme);
        assert!(
            default_present.contains("zeron.inset.bg")
                && default_present.contains("zeron.panel.tint")
                && default_present.contains("zeron.sidebar.tint")
                && default_present.contains("zeron.bar.ink")
                && default_present.contains("zeron.tab.selected"),
            "default {theme} probe sanity check failed"
        );
        let missing: Vec<&String> = default_present.difference(&v2_present).collect();
        assert!(
            missing.is_empty(),
            "zeron-v2 ({theme}) is missing tokens defined by default ds/tokens.luau: {missing:#?}"
        );
    }
}

#[test]
fn plugins_read_host_platform_for_file_manager_labels() {
    use zgx_script::{Capability, Plugin, ScriptHost, testing::TestApp};

    let dir = tempfile::tempdir().unwrap();
    let app_script = dir.path().join("app.luau");
    std::fs::write(&app_script, "return ui.column { ui.text { id = \"slot\", \"host\" } }\n").unwrap();
    let plugin_script = dir.path().join("plugin.luau");
    std::fs::write(
        &plugin_script,
        r##"
local Links = require("@ds/links")
local entries = Links.file { reveal = function() end }
local label = if #entries > 0 then entries[1].label else ""
ui.contribute {
	target = "#slot",
	after = ui.text { "plugin=" .. label },
}
"##,
    )
    .unwrap();

    let entry = ui().join("app.luau");
    let mut app = TestApp::new(move |runtime| {
        let host = crate::plugins::lend_design_system(ScriptHost::new(runtime, app_script), &entry);
        crate::plugins::expose_surface(&host);
        host.shared("platform", "linux");
        let plugin = Plugin {
            name: "probe-plugin".into(),
            entry: plugin_script,
            grants: vec![Capability::Named(crate::plugins::grants::UI_ADD.into())],
        };
        host.set_plugins(vec![plugin]);
        host
    });
    app.frames(5);
    assert_eq!(app.error(), None, "plugin host failed");
    let tree = app.tree();
    assert!(
        tree.contains("plugin=Reveal in File Manager"),
        "expected plugin to render Linux file manager label:\n{tree}"
    );
}
