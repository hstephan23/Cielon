use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Component, Path, PathBuf},
    rc::Rc,
    sync::Mutex,
    time::Duration,
};

use zgx::scene::Rect;
use zgx_gpu::GpuRenderer;
use zgx_script::{ScriptHost, Value, check::Severity, testing::TestApp};

const TEMPLATES: &[&str] = &["zeron", "zeron-v2", "cielon-liquid", "cielon-horizon"];
const LOCALES: &[&str] = &["en", "zh-Hans"];
const SCHEMES: &[&str] = &["dark", "light"];

const NEVER_TEMPLATED: &[&str] = &["screens/plugins/", "screens/templates/", "account/", ".luaurc"];

const W: u32 = 1280;
const H: u32 = 800;

fn ui_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui")
}

fn plain(rel: &str) -> bool {
    !rel.is_empty()
        && Path::new(rel).components().all(|c| match c {
            Component::Normal(name) => {
                let name = name.to_string_lossy();
                !name.starts_with('.') || rel == ".luaurc"
            }
            _ => false,
        })
}

fn not_the_app(rel: &str) -> bool {
    let first = rel.split('/').next().unwrap_or(rel);
    matches!(first, "demos" | "tests" | ".zgx" | "templates")
        || matches!(
            rel,
            "gallery.luau" | "intro.luau" | "consent.luau" | "template_consent.luau"
        )
        || (!rel.contains('/') && rel.ends_with("_fixture.luau"))
}

fn never_templated(rel: &str) -> bool {
    let folded = rel.to_ascii_lowercase();
    NEVER_TEMPLATED.iter().any(|prefix| {
        let p = prefix.trim_end_matches('/').to_ascii_lowercase();
        folded == p || folded.starts_with(&format!("{p}/"))
    })
}

fn template_meta(rel: &str) -> bool {
    matches!(
        rel,
        "zeron-template.json" | "preview.png" | "README.md" | ".base.json"
    )
}

fn collect_files(dir: &Path, keep: impl Fn(&str) -> bool) -> BTreeMap<String, PathBuf> {
    let mut out = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(at) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&at) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            let Ok(rel) = path.strip_prefix(dir) else {
                continue;
            };
            let rel = rel.to_string_lossy().replace('\\', "/");
            if kind.is_dir() {
                if !entry.file_name().to_string_lossy().starts_with('.') {
                    stack.push(path);
                }
            } else if kind.is_file() && plain(&rel) && keep(&rel) {
                out.insert(rel, path);
            }
        }
    }
    out
}

/// Compose a standalone `.live/` directory matching `plugins::live::compose_from`
/// for any of the 4 built-in templates (`zeron`, `zeron-v2`, `cielon-liquid`, `cielon-horizon`).
fn compose_live_overlay(template_id: &str) -> (tempfile::TempDir, PathBuf, BTreeSet<String>) {
    let tmp = tempfile::tempdir().expect("tempdir for template overlay");
    let live = tmp.path().join(".live");
    let ui = ui_dir();

    let mut want = collect_files(&ui, |rel| !not_the_app(rel) && !template_meta(rel));
    let mut from_template = BTreeSet::new();
    if template_id != "zeron" {
        let tpl_dir = ui.join("templates").join(template_id);
        assert!(
            tpl_dir.is_dir(),
            "built-in template directory missing: {}",
            tpl_dir.display()
        );
        let mut spelled: BTreeMap<String, String> = want
            .keys()
            .map(|rel| (rel.to_ascii_lowercase(), rel.clone()))
            .collect();
        for (rel, path) in collect_files(&tpl_dir, |rel| !template_meta(rel)) {
            if never_templated(&rel) {
                continue;
            }
            if let Some(prev) = spelled.insert(rel.to_ascii_lowercase(), rel.clone())
                && prev != rel
            {
                want.remove(&prev);
                from_template.remove(&prev);
            }
            from_template.insert(rel.clone());
            want.insert(rel, path);
        }
    }

    for (rel, src) in &want {
        let dst = live.join(rel);
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent).expect("create overlay parent dir");
        }
        std::fs::copy(src, &dst).unwrap_or_else(|e| {
            panic!(
                "copy {} -> {} failed: {e}",
                src.display(),
                dst.display()
            )
        });
    }

    (tmp, live, from_template)
}

fn scan_actions(root: &Path) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                dirs.push(path);
                continue;
            }
            if path.extension().is_none_or(|e| e != "luau") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            for needle in ["call(\"", "invoke(\"", "call_sync(\""] {
                for (at, _) in text.match_indices(needle) {
                    let rest = &text[at + needle.len()..];
                    let Some(end) = rest.find('"') else {
                        continue;
                    };
                    let name = &rest[..end];
                    if !name.is_empty()
                        && name
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
                    {
                        names.insert(name.to_owned());
                    }
                }
            }
        }
    }
    for name in [
        "appearance",
        "appearance.set_heavier_text",
        "app.quit_words",
        "close",
        "window.full_screen",
        "window.switching",
    ] {
        names.insert(name.to_owned());
    }
    names
}

const ANSWERS: &[(&str, &str)] = &[
    ("account.orgs", "[]"),
    ("account.pending_invitations", "[]"),
    (
        "account.org_policies",
        r#"{"allowWholeOrgShare":true,"allowLocalHostDrivers":true,"allowLocalVaultLeases":false,"defaultLocalApprovalOwnerOnly":true,"orgCloudEnabled":false,"orgCloudMemberMonthlyCreditCap":null}"#,
    ),
    ("account.onboarding", "[]"),
    ("account.me", r#"{"id":"u-matrix","email":"matrix@cielon.test","name":"Matrix","avatar":""}"#),
    ("fonts.list", "[]"),
    ("home.actions", "[]"),
];

fn configure_host(
    runtime: &zgx::reactive::Runtime,
    live_dir: &Path,
    storage_dir: &Path,
    locale: &str,
    scheme: &str,
) -> ScriptHost {
    let host = ScriptHost::new(runtime, live_dir.join("app.luau"))
        .storage(storage_dir.to_path_buf());
    host.window_size(runtime.signal((W as f32, H as f32)));
    host.shared("window", "main");
    host.shared("platform", std::env::consts::OS);
    host.shared("zeron.locale", locale);
    host.shared("zeron.appearance", scheme);
    host.shared("onboarding.arrived", true);
    host.shared("toast_floor", 16.);
    host.shared("app.menu_commands", Value::List(Rc::from([])));
    host.shared("plugins", Value::from_json(r#"{"state":"ready","list":[],"templates":[]}"#).unwrap());
    host.shared("templates", Value::from_json(r#"{"state":"ready","list":[]}"#).unwrap());
    host.shared(
        "account",
        Value::from_json(
            r#"{"state":"signed_in","user":{"id":"u-matrix","email":"matrix@cielon.test","first_name":"Matrix"},"org":null,"local_only":false}"#,
        )
        .unwrap(),
    );
    host.shared(
        "sessions",
        Value::from_json(
            r#"{
                "state":"ready",
                "here":"dev-local",
                "devices":[{"id":"dev-local","name":"Workstation","online":true,"here":true}],
                "projects":[{"id":"proj-1","name":"Cielon","path":"/workspace/cielon","device":"dev-local","git":false}],
                "chats":[
                    {"id":"chat-m1","title":"Template Matrix Session","project":"proj-1","device":"dev-local","updated":1700000000,"moved":1700000000,"status":"idle"}
                ],
                "children":[],
                "archived":[],
                "monthly_usage":{},
                "api_costs":{},
                "places":{"pinned":[],"sections":[]},
                "places_ready":true
            }"#,
        )
        .unwrap(),
    );

    for name in scan_actions(live_dir) {
        host.action(name.clone(), |_| {});
        let answer = ANSWERS
            .iter()
            .find(|(n, _)| *n == name)
            .and_then(|(_, json)| Value::from_json(json))
            .unwrap_or(Value::Nil);
        host.async_action(name, move |_| {
            let answer = answer.clone();
            async move { Ok(answer) }
        });
    }
    host.function("window.switching", |_| Value::Bool(false));
    host.function("chat.image_previewable", |_| Value::Bool(true));
    host.function("chat.reply_blocks", |_| Value::List(Rc::from([])));
    host.function("chat.reply_run", |_| Value::Nil);
    host.function("chat.reply_run_of", |_| Value::Nil);
    host.function("files.frames", |_| Value::record(Vec::<(&str, Value)>::new()));
    host.function("visuals.get", |_| Value::Nil);
    host.function("zeron.block_token", |_| Value::Nil);
    host.function("zeron.file_token", |_| Value::Nil);
    host
}

fn mount_template(live_dir: &Path, storage_dir: &Path, locale: &str, scheme: &str) -> TestApp {
    let live = live_dir.to_path_buf();
    let storage = storage_dir.to_path_buf();
    let loc = locale.to_owned();
    let sch = scheme.to_owned();
    let app = TestApp::with_spare_time(move |runtime| {
        configure_host(runtime, &live, &storage, &loc, &sch)
    });
    app.ui.scene.borrow_mut().resize(W as f32, H as f32);
    let _ = app.host.set_state("settings_language", Value::from(locale));
    let _ = app.host.set_state("appearance", Value::from(scheme));
    app.spend_spare_time();
    app.frames(25);
    app.spend_spare_time();
    app.frames(5);
    app
}

fn contains_cjk(text: &str) -> bool {
    text.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
}

#[test]
fn all_four_templates_render_across_locales_and_schemes_without_errors_or_oscillation() {
    let mut verified_combos = 0usize;

    for &template in TEMPLATES {
        let (_overlay_dir, live, _from_tpl) = compose_live_overlay(template);
        for &locale in LOCALES {
            for &scheme in SCHEMES {
                let state_dir = tempfile::tempdir().expect("isolated storage dir");
                let mut app = mount_template(&live, state_dir.path(), locale, scheme);

                assert_eq!(
                    app.error(),
                    None,
                    "template={template} locale={locale} scheme={scheme} errored: {:?}",
                    app.error()
                );

                let warnings = app.host.warnings();
                let oscillations: Vec<&String> = warnings
                    .iter()
                    .filter(|w| w.contains("did not settle"))
                    .collect();
                assert!(
                    oscillations.is_empty(),
                    "template={template} locale={locale} scheme={scheme} layout oscillation: {oscillations:?}"
                );

                let tree = app.tree();
                assert!(
                    !tree.trim().is_empty(),
                    "template={template} locale={locale} scheme={scheme} rendered an empty tree"
                );

                if locale == "zh-Hans" {
                    assert!(
                        contains_cjk(&tree),
                        "template={template} scheme={scheme} zh-Hans tree did not contain rendered CJK text:\n{}",
                        tree.lines().take(40).collect::<Vec<_>>().join("\n")
                    );
                }

                verified_combos += 1;
            }
        }
    }

    assert_eq!(
        verified_combos,
        TEMPLATES.len() * LOCALES.len() * SCHEMES.len(),
        "must verify all 16 template x locale x scheme combinations"
    );
}

#[test]
fn template_fault_injection_reports_blame_and_falls_back_cleanly() {
    // 1. Syntax error injected into an overridden template file (`zeron-v2/screens/shell/init.luau`).
    {
        let (_dir, live, from_tpl) = compose_live_overlay("zeron-v2");
        let target_rel = "screens/shell/init.luau";
        assert!(
            from_tpl.contains(target_rel),
            "expected zeron-v2 to override {target_rel}"
        );
        let broken_path = live.join(target_rel);
        std::fs::write(&broken_path, "local broken_syntax = ((\n").unwrap();

        let state_dir = tempfile::tempdir().unwrap();
        let live_clone = live.clone();
        let storage_clone = state_dir.path().to_path_buf();
        let result = TestApp::try_with_desktop(move |runtime| {
            configure_host(runtime, &live_clone, &storage_clone, "en", "dark")
        });
        let err = match result {
            Ok(_) => panic!("syntax error in template file must fail load cleanly"),
            Err(e) => e,
        };
        assert!(
            err.contains("screens/shell/init.luau") || err.contains("init.luau"),
            "syntax fault error should attribute blame to offending template file, got: {err}"
        );

        // Stage 1 fallback (single-file exclusion): restore Cielon v3's `screens/shell/init.luau`.
        // Because `zeron-v2` overrides coupled shell/sidebar modules, if the partial mix still
        // errors, escalate to Stage 2 (whole-template fallback to `zeron`, matching `plugins::live`).
        std::fs::copy(ui_dir().join(target_rel), &broken_path).unwrap();
        let stage1_live = live.clone();
        let stage1_storage = state_dir.path().to_path_buf();
        let stage1 = TestApp::try_with_desktop(move |runtime| {
            configure_host(runtime, &stage1_live, &stage1_storage, "en", "dark")
        });
        let needs_whole_fallback = match stage1 {
            Ok(app) => {
                app.frames(10);
                app.error().is_some()
            }
            Err(_) => true,
        };
        if needs_whole_fallback {
            let (_whole_dir, whole_live, _) = compose_live_overlay("zeron");
            let whole_state = tempfile::tempdir().unwrap();
            let fallback_app = mount_template(&whole_live, whole_state.path(), "en", "dark");
            assert_eq!(
                fallback_app.error(),
                None,
                "whole-template fallback to default zeron after coupled syntax fault must recover cleanly"
            );
        }
    }

    // 2. Runtime error thrown during module evaluation in a standalone overridden template file
    //    (`cielon-liquid`'s `ds/tokens.luau`) -> blames the offending file and recovers via single-file fallback!
    {
        let (_dir, live, from_tpl) = compose_live_overlay("cielon-liquid");
        let target_rel = if from_tpl.contains("ds/tokens.luau") {
            "ds/tokens.luau".to_owned()
        } else {
            from_tpl
                .iter()
                .find(|rel| rel.ends_with(".luau") && rel.contains("ds/"))
                .or_else(|| from_tpl.iter().find(|rel| rel.ends_with(".luau")))
                .expect("cielon-liquid overrides at least one .luau file")
                .clone()
        };
        let fault_path = live.join(&target_rel);
        std::fs::write(
            &fault_path,
            "error(\"injected_template_runtime_fault\")\n",
        )
        .unwrap();

        let state_dir = tempfile::tempdir().unwrap();
        let live_clone = live.clone();
        let storage_clone = state_dir.path().to_path_buf();
        let result = TestApp::try_with_desktop(move |runtime| {
            configure_host(runtime, &live_clone, &storage_clone, "en", "dark")
        });
        let err = match result {
            Ok(app) => app
                .error()
                .expect("runtime error in template file must surface error cleanly"),
            Err(e) => e,
        };
        assert!(
            err.contains("injected_template_runtime_fault"),
            "runtime fault should preserve error message, got: {err}"
        );
        let file_stem = Path::new(&target_rel)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&target_rel);
        assert!(
            err.contains(file_stem),
            "runtime fault should blame {file_stem}, got: {err}"
        );

        // Graceful fallback: restore base file (or remove template-only file) and verify recovery.
        let base_src = ui_dir().join(&target_rel);
        if base_src.is_file() {
            std::fs::copy(&base_src, &fault_path).unwrap();
        } else {
            let _ = std::fs::remove_file(&fault_path);
        }
        let fallback_app = mount_template(&live, state_dir.path(), "en", "dark");
        assert_eq!(
            fallback_app.error(),
            None,
            "fallback after runtime fault must recover cleanly"
        );
    }
}

#[test]
fn gpu_differential_repaint_matches_full_repaint_across_all_four_templates() {
    static GPU: Mutex<()> = Mutex::new(());
    let _gpu = GPU.lock().unwrap_or_else(|poisoned| poisoned.into_inner());

    let mut drawn = match GpuRenderer::new(W, H) {
        Ok(renderer) => renderer,
        Err(err) => {
            eprintln!("template_matrix: GPU adapter unavailable in headless env ({err}); skipping pixel oracle");
            return;
        }
    };
    let mut whole = GpuRenderer::new_with_context(W, H, &drawn.context())
        .expect("second renderer sharing GPU context");

    for &template in TEMPLATES {
        let (_overlay_dir, live, _from_tpl) = compose_live_overlay(template);
        let state_a = tempfile::tempdir().unwrap();
        let state_b = tempfile::tempdir().unwrap();

        let clock = zgx::clock::VirtualClock::new();
        let mut at = Duration::ZERO;

        let make_app = |storage: PathBuf| {
            let live = live.clone();
            let app = TestApp::with_spare_time(move |runtime| {
                configure_host(runtime, &live, &storage, "en", "dark")
            });
            app.ui.scene.borrow_mut().resize(W as f32, H as f32);
            let _ = app.host.set_state("settings_language", Value::from("en"));
            let _ = app.host.set_state("appearance", Value::from("dark"));
            app
        };

        let mut apps = [
            make_app(state_a.path().to_path_buf()),
            make_app(state_b.path().to_path_buf()),
        ];
        let mut misses = Vec::new();

        let mut step_and_compare = |apps: &mut [TestApp; 2], label: String| {
            at += Duration::from_secs_f64(1. / 60.);
            clock.advance(at, || {});
            for app in apps.iter() {
                app.spend_spare_time();
                app.frame();
            }
            let report = apps[0].ui.scene.borrow_mut().flush();
            drawn
                .render(&apps[0].ui.scene.borrow(), &report.damage)
                .expect("incremental damage render");
            apps[1].ui.scene.borrow_mut().flush();
            whole
                .render(
                    &apps[1].ui.scene.borrow(),
                    &[Rect::new(0., 0., W as f32, H as f32)],
                )
                .expect("full repaint render");

            let (a, b) = (drawn.readback().unwrap(), whole.readback().unwrap());
            let differ: Vec<usize> = a
                .chunks(4)
                .zip(b.chunks(4))
                .enumerate()
                .filter(|(_, (pa, pb))| pa.iter().zip(pb.iter()).any(|(x, y)| x.abs_diff(*y) > 2))
                .map(|(i, _)| i)
                .collect();
            if !differ.is_empty() {
                let ys: Vec<usize> = differ.iter().map(|i| i / W as usize).collect();
                misses.push(format!(
                    "{template} {label}: {} pixels differ from full repaint (rows {}..={})",
                    differ.len(),
                    ys.iter().min().unwrap(),
                    ys.iter().max().unwrap()
                ));
            }
        };

        for step in 0..12 {
            step_and_compare(&mut apps, format!("dark_settle_{step}"));
        }

        // Trigger a live scheme flip (`dark` -> `light`) so incremental damage updates surfaces.
        for app in &apps {
            let _ = app.host.set_state("appearance", Value::from("light"));
        }
        for step in 0..12 {
            step_and_compare(&mut apps, format!("light_flip_{step}"));
        }

        // Trigger a live locale flip (`en` -> `zh-Hans`) so CJK glyph layout repaints cleanly.
        for app in &apps {
            let _ = app.host.set_state("settings_language", Value::from("zh-Hans"));
        }
        for step in 0..12 {
            step_and_compare(&mut apps, format!("zh_flip_{step}"));
        }

        for app in &apps {
            assert_eq!(app.error(), None, "template={template} errored during GPU oracle");
        }
        assert!(
            misses.is_empty(),
            "GPU differential repaint mismatches for {template}:\n{}",
            misses.join("\n")
        );
    }
}

#[test]
fn zgx_lint_and_theme_strict_audit_across_all_four_templates() {
    let mut summary = Vec::new();

    for &template in TEMPLATES {
        let (_overlay_dir, live, _from_tpl) = compose_live_overlay(template);

        // 1. Static `zgx_script::lint::lint` across every `.luau` file in the composed template.
        let report = zgx_script::lint::lint(std::slice::from_ref(&live))
            .unwrap_or_else(|e| panic!("zgx_script::lint failed on {template}: {e}"));
        let lint_errors: Vec<String> = report
            .diagnostics
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .map(|d| d.to_string())
            .collect();
        let lint_warnings = report.warnings();
        assert!(
            lint_errors.is_empty(),
            "zgx_script::lint reported errors in template {template}:\n{}",
            lint_errors.join("\n")
        );

        // 2. Runtime `ui.theme.strict("warn")` & design-lint warnings across dark & light.
        let mut design_lint_warnings = BTreeSet::new();
        let mut theme_strict_warnings = BTreeSet::new();
        for &scheme in SCHEMES {
            let state_dir = tempfile::tempdir().unwrap();
            let app = mount_template(&live, state_dir.path(), "en", scheme);
            assert_eq!(app.error(), None, "{template} ({scheme}) failed mount");
            for warning in app.host.warnings() {
                if warning.contains("design lint") {
                    design_lint_warnings.insert(warning);
                } else if warning.contains("theme") || warning.contains("token") || warning.contains("strict") {
                    theme_strict_warnings.insert(warning);
                }
            }
        }

        assert!(
            design_lint_warnings.is_empty(),
            "template {template} must have 0 design-lint findings:\n{}",
            design_lint_warnings.iter().cloned().collect::<Vec<_>>().join("\n")
        );
        assert!(
            theme_strict_warnings.is_empty(),
            "template {template} must have 0 ui.theme.strict warnings:\n{}",
            theme_strict_warnings.iter().cloned().collect::<Vec<_>>().join("\n")
        );

        summary.push(format!(
            "  {template:<15} files={:<3} lint_errors=0 lint_warnings={:<3} design_lint={:<3} theme_strict={:<3}",
            report.files,
            lint_warnings,
            design_lint_warnings.len(),
            theme_strict_warnings.len(),
        ));
    }

    eprintln!("=== Template Lint & Strict-Theme Audit ===\n{}", summary.join("\n"));
}
