use std::{
    cell::RefCell,
    collections::HashMap,
    path::{Path, PathBuf},
    rc::Rc,
};

use zgx::{
    actions::{Action, KeyBinding, Keymap, KeymapBinding},
    input::InputEvent,
};
use zgx_desktop::MenuAction;
use zgx_script::{ScriptHost, Value, testing::TestApp};

use crate::plugins::live;

const W: f32 = 1400.;
const H: f32 = 860.;

fn ui() -> PathBuf {
    std::env::var_os("ZERON_ZGX_TEST_UI")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui"))
}

fn compose(t: &Path, id: &str) -> PathBuf {
    live::compose(t, id, &Default::default(), false).unwrap();
    let at = t.join(live::LIVE);
    for entry in std::fs::read_dir(ui()).unwrap().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(".luau") && !at.join(&name).exists() {
            std::fs::copy(entry.path(), at.join(&name)).unwrap();
        }
    }
    at
}

struct HorizonWindow {
    _root: tempfile::TempDir,
    app: TestApp,
    heard: Rc<RefCell<Vec<String>>>,
    keys: Option<KeymapBinding>,
}

impl HorizonWindow {
    fn mount() -> Self {
        let root = tempfile::tempdir().unwrap();
        let t = root.path().join("templates");
        live::sync_zeron(&ui(), &t).unwrap();
        let fixture = compose(&t, "cielon-horizon").join("shell_fixture.luau");
        let storage = root.path().join("state");
        let app = TestApp::new(move |runtime| {
            let host = ScriptHost::new(runtime, fixture).storage(storage);
            host.action("close", |_| {});
            host
        });
        app.ui.scene.borrow_mut().resize(W, H);
        app.frames(30);
        assert_eq!(app.error(), None, "Horizon failed to mount");

        let heard: Rc<RefCell<Vec<String>>> = Rc::default();
        let into = heard.clone();
        let root_node = app.ui.scene.borrow().root();
        let listener = app.ui.input.listen(root_node, move |event| {
            if event.phase == zgx::input::EventPhase::Capture || event.default_prevented() {
                return;
            }
            if let InputEvent::Action(action) = &event.event
                && let Some(action) = action.downcast_ref::<MenuAction>()
            {
                into.borrow_mut().push(action.0.clone());
                event.prevent_default();
            }
        });
        std::mem::forget(listener);

        let mut w = Self { _root: root, app, heard, keys: None };
        w.rebind_keymap();
        w
    }

    fn rebind_keymap(&mut self) {
        let commands = self.app.host.commands().get();
        let mut map = Keymap::new();
        for command in commands {
            let Some(key) = command.key.as_deref() else {
                continue;
            };
            let accelerator = crate::menu_bar::accelerator(key)
                .unwrap_or_else(|| panic!("{}: `{key}` isn't a valid shortcut", command.id));
            let mut stroke = accelerator.0;
            if let zgx::input::Key::Character(s) = &mut stroke.key {
                *s = s.to_ascii_lowercase();
            }
            map = map.bind(KeyBinding::new([stroke], Action::new(MenuAction(command.id.clone()))).expect("a shortcut"));
        }
        self.keys = None;
        let root_node = self.app.ui.scene.borrow().root();
        self.keys = Some(self.app.ui.input.bind_keys(root_node, map));
    }

    fn press(&mut self, keys: &str) -> Option<String> {
        self.heard.borrow_mut().clear();
        self.app.keys(keys);
        let heard: Vec<String> = self.heard.borrow_mut().drain(..).collect();
        for id in &heard {
            assert!(self.app.host.run_command(id), "{id} didn't run");
        }
        self.app.frames(25);
        heard.into_iter().next()
    }

    fn state(&self, name: &str) -> Value {
        self.app
            .host
            .states()
            .into_iter()
            .find(|(n, _)| n == name || n.ends_with(&format!("::{name}")))
            .map_or(Value::Nil, |(_, v)| v)
    }

    fn route(&self) -> String {
        match self.state("shell_route_path") {
            Value::Str(s) => s.to_string(),
            other => format!("{other:?}"),
        }
    }

    fn published(&self, id: &str) -> Option<String> {
        self.app
            .host
            .commands()
            .get()
            .iter()
            .find(|c| c.id == id)
            .and_then(|c| c.key.clone())
    }

    fn right_click(&mut self, selector: &str) {
        let id = self.app.target(selector).unwrap_or_else(|e| panic!("right_click target {selector}: {e}"));
        let b = self.app.ui.scene.borrow().hit_bounds(id);
        let point = (b.x + b.width * 0.5, b.y + b.height * 0.5);
        zgx_script::driver::right_click_at(&mut self.app.ui, point);
    }
}

#[test]
fn horizon_and_core_default_shortcuts_have_zero_collisions_and_valid_menu_bar() {
    let w = HorizonWindow::mount();
    let commands = w.app.host.commands().get();
    let reserved = w.app.host.reserved_keys().get();
    let dropped = w.app.host.dropped_shortcuts();
    assert!(dropped.is_empty(), "Horizon dropped shortcuts on boot: {dropped:?}");

    let mut by_combo: HashMap<String, String> = HashMap::new();
    for command in &commands {
        if command.separator {
            continue;
        }
        let Some(key) = command.key.as_deref().filter(|k| !k.is_empty()) else {
            continue;
        };
        let accel = crate::menu_bar::accelerator(key)
            .unwrap_or_else(|| panic!("{}: `{key}` is not a valid accelerator", command.id));
        let label = accel.label();
        assert!(!label.is_empty(), "{}: `{key}` has empty accelerator label", command.id);
        if let Some(other) = by_combo.insert(label.clone(), command.id.clone()) {
            panic!("duplicate default shortcut `{key}` ({label}) shared by `{other}` and `{}`", command.id);
        }
    }

    let bar = crate::menu_bar::Bar::of(&commands, &reserved, &dropped, None);
    assert_eq!(super::menu_bar_tests::refusal(&bar.menus), None, "menu bar refused Horizon commands");

    let (back, forward) = if cfg!(target_os = "macos") {
        ("cmd+[", "cmd+]")
    } else {
        ("alt+ArrowLeft", "alt+ArrowRight")
    };
    let expected = [
        ("router.back", back),
        ("router.forward", forward),
        ("shell.shortcuts", "cmd+shift+/"),
        ("horizon.mission_control", "cmd+shift+h"),
        ("horizon.notifications", "cmd+shift+u"),
        ("horizon.navigator", "cmd+alt+n"),
        ("horizon.toggle_deck", "cmd+shift+d"),
        ("horizon.toggle_mission", "cmd+shift+m"),
        ("horizon.conversations", "cmd+shift+o"),
        ("horizon.projects", "cmd+alt+p"),
        ("horizon.all_navigators", "cmd+shift+g"),
        ("horizon.active_agents", "cmd+alt+a"),
        ("horizon.design", "cmd+shift+,"),
        ("horizon.toggle_dock", "cmd+alt+d"),
        ("horizon.cycle_sidebar", "cmd+alt+b"),
        ("horizon.toggle_home_mode", "cmd+alt+m"),
        ("horizon.promote", "cmd+alt+shift+n"),
    ];
    for (id, want) in expected {
        assert_eq!(w.published(id).as_deref(), Some(want), "{id} default shortcut mismatch");
    }

    // Default (non-Horizon) shell must not register Horizon-only shortcuts.
    let default_path = ui().join("shell_fixture.luau");
    let default_app = TestApp::new(|runtime| ScriptHost::new(runtime, default_path));
    default_app.ui.scene.borrow_mut().resize(W, H);
    default_app.frames(20);
    assert_eq!(default_app.error(), None);
    let default_cmds = default_app.host.commands().get();
    assert!(
        !default_cmds.iter().any(|c| c.id.starts_with("horizon.")),
        "default shell should not register horizon.* shortcuts"
    );
    assert_eq!(
        default_cmds.iter().find(|c| c.id == "shell.shortcuts").and_then(|c| c.key.as_deref()),
        Some("cmd+shift+/"),
        "default shell registers shell.shortcuts"
    );
}

#[test]
fn horizon_hotkeys_execute_end_to_end() {
    let mut w = HorizonWindow::mount();

    // Mission Control (cmd+shift+h)
    assert_eq!(w.press("cmd+shift+h").as_deref(), Some("horizon.mission_control"));
    assert!(w.app.find("#mission-control").is_some(), "cmd+shift+h opens Mission Control");

    // Notifications toggles the same panel as the title bar, including regular chat requests.
    assert_eq!(w.press("cmd+shift+u").as_deref(), Some("horizon.notifications"));
    assert!(w.app.shown("#horizon-notifications-popover"));
    assert!(w.app.find("#horizon-notification-b1 >> \"Needs input\"").is_some());
    w.press("cmd+shift+u");
    assert_eq!(w.state("horizon_notifications_open"), Value::Bool(false), "{:?}", w.app.error());
    assert!(!w.app.shown("#horizon-notifications-popover"));
    w.app.click("#horizon-notifications");
    w.app.frames(20);
    w.app.click("#horizon-notification-b1");
    w.app.frames(25);
    assert_eq!(w.route(), "/session/b1");
    assert_eq!(w.press("cmd+shift+u").as_deref(), Some("horizon.notifications"));
    w.app.click("#horizon-notifications-mission");
    w.app.frames(25);
    assert!(w.app.shown("#mission-control"));
    assert!(!w.app.shown("#horizon-notifications-popover"));

    // New Navigator (cmd+alt+n)
    assert_eq!(w.press("cmd+alt+n").as_deref(), Some("horizon.navigator"));
    assert!(w.app.find("#chat-home").is_some(), "cmd+alt+n opens Home draft");
    assert_eq!(w.state("navigator_new_kind"), Value::from("navigator"));

    // New chat (cmd+n) resets kind to standard when there is no unsent draft
    assert_eq!(w.press("cmd+n").as_deref(), Some("shell.new_chat"));
    assert!(w.app.find("#chat-home").is_some());
    assert_eq!(w.state("navigator_new_kind"), Value::from("standard"));

    // Switch Chat / Navigator mode (cmd+alt+m) toggles in place on Home draft
    assert_eq!(w.press("cmd+alt+m").as_deref(), Some("horizon.toggle_home_mode"));
    assert_eq!(w.state("navigator_new_kind"), Value::from("navigator"));
    assert_eq!(w.press("cmd+alt+m").as_deref(), Some("horizon.toggle_home_mode"));
    assert_eq!(w.state("navigator_new_kind"), Value::from("standard"));

    // From Mission Control, cmd+alt+m toggles to Navigator and switches to Home draft
    assert_eq!(w.press("cmd+shift+h").as_deref(), Some("horizon.mission_control"));
    assert!(w.app.find("#mission-control").is_some());
    assert_eq!(w.press("cmd+alt+m").as_deref(), Some("horizon.toggle_home_mode"));
    assert!(w.app.find("#chat-home").is_some(), "cmd+alt+m switches to Home draft when away");
    assert_eq!(w.state("navigator_new_kind"), Value::from("navigator"));

    // Recent conversations dialog (cmd+shift+o)
    assert_eq!(w.press("cmd+shift+o").as_deref(), Some("horizon.conversations"));
    assert_eq!(w.state("mission_conversations"), Value::Bool(true));
    assert!(w.app.find("#mission-recent").is_some(), "cmd+shift+o opens Recent conversations");
    w.app.key(zgx::input::Key::Escape);
    w.app.frames(20);
    assert_eq!(w.state("mission_conversations"), Value::Bool(false));

    // Filter projects (cmd+alt+p) opens Mission Control + project menu
    assert_eq!(w.press("cmd+alt+p").as_deref(), Some("horizon.projects"));
    assert!(w.app.find("#mission-control").is_some());
    assert_eq!(w.state("mission_choosing"), Value::Bool(true));
    w.app.key(zgx::input::Key::Escape);
    w.app.frames(20);
    assert_eq!(w.state("mission_choosing"), Value::Bool(false));

    // All Navigators gallery (cmd+shift+g)
    assert_eq!(w.press("cmd+shift+g").as_deref(), Some("horizon.all_navigators"));
    assert_eq!(w.state("mission_gallery"), Value::Bool(true));
    assert!(w.app.find("#mission-gallery-grid").is_some(), "cmd+shift+g opens All Navigators");
    w.app.key(zgx::input::Key::Escape);
    w.app.frames(20);
    assert_eq!(w.state("mission_gallery"), Value::Bool(false));

    // Active agents tab (cmd+alt+a)
    assert_eq!(w.press("cmd+alt+a").as_deref(), Some("horizon.active_agents"));
    assert_eq!(w.state("mission_agents"), Value::Bool(true));

    // Design Mode dialog (cmd+shift+,)
    assert_eq!(w.press("cmd+shift+,").as_deref(), Some("horizon.design"));
    assert_eq!(w.state("mission_design"), Value::Bool(true));
    assert!(w.app.find("#mission-design").is_some(), "cmd+shift+, opens Design Mode");
    w.app.key(zgx::input::Key::Escape);
    w.app.frames(20);
    assert_eq!(w.state("mission_design"), Value::Bool(false));

    // Toggle floating dock (cmd+alt+d)
    assert_eq!(w.state("mission_dock_in_chats"), Value::Bool(true));
    assert_eq!(w.press("cmd+alt+d").as_deref(), Some("horizon.toggle_dock"));
    assert_eq!(w.state("mission_dock_in_chats"), Value::Bool(false));
    assert_eq!(w.press("cmd+alt+d").as_deref(), Some("horizon.toggle_dock"));
    assert_eq!(w.state("mission_dock_in_chats"), Value::Bool(true));

    // Cycle sidebar mode (cmd+alt+b): hidden -> rail -> pinned -> hidden
    assert_eq!(w.state("horizon_sidebar_mode"), Value::from("hidden"));
    assert_eq!(w.press("cmd+alt+b").as_deref(), Some("horizon.cycle_sidebar"));
    assert_eq!(w.state("horizon_sidebar_mode"), Value::from("rail"));
    assert_eq!(w.press("cmd+alt+b").as_deref(), Some("horizon.cycle_sidebar"));
    assert_eq!(w.state("horizon_sidebar_mode"), Value::from("pinned"));
    assert_eq!(w.press("cmd+alt+b").as_deref(), Some("horizon.cycle_sidebar"));
    assert_eq!(w.state("horizon_sidebar_mode"), Value::from("hidden"));

    // Promote chat to Navigator (cmd+alt+shift+n) from an open regular chat
    assert_eq!(w.press("cmd+shift+o").as_deref(), Some("horizon.conversations"));
    w.app.click("#mission-recent-a2");
    w.app.frames(30);
    assert_eq!(w.route(), "/session/a2");
    assert_eq!(w.press("cmd+alt+shift+n").as_deref(), Some("horizon.promote"));
    assert_eq!(w.route(), "/");
    assert_eq!(w.state("navigator_new_kind"), Value::from("navigator"));

    // Keyboard shortcuts settings page (cmd+shift+/) + Back / Forward navigation
    let before = w.route();
    assert_eq!(w.press("cmd+shift+/").as_deref(), Some("shell.shortcuts"));
    assert_eq!(w.route(), "/settings/shortcuts");

    let (back, forward) = if cfg!(target_os = "macos") {
        ("cmd+[", "cmd+]")
    } else {
        ("alt+arrowleft", "alt+arrowright")
    };
    assert_eq!(w.press(back).as_deref(), Some("router.back"));
    assert_eq!(w.route(), before, "Back returns from Settings -> Shortcuts");
    assert_eq!(w.press(forward).as_deref(), Some("router.forward"));
    assert_eq!(w.route(), "/settings/shortcuts", "Forward returns to Settings -> Shortcuts");

    assert_eq!(w.app.error(), None);
}

#[test]
fn horizon_notification_and_navigator_tooltips_follow_the_current_shortcuts() {
    let mut w = HorizonWindow::mount();
    let map = Value::from_json(r#"{"horizon.notifications":"shift+cmd+y","horizon.toggle_deck":"shift+cmd+x"}"#).unwrap();
    w.app.host.set_state("shell_keymap", map).unwrap();
    w.app.frames(20);
    w.rebind_keymap();
    let modifiers = if cfg!(target_os = "macos") { "⇧⌘" } else { "Ctrl+Shift+" };
    for (target, label, key) in [
        ("#mission-dock-navigators", "Navigators", "X"),
        ("#horizon-notifications", "Notifications", "Y"),
    ] {
        w.app.hover(target);
        let hint = format!("{label} ({modifiers}{key})");
        assert!(w.app.wait_until(|app| app.texts().contains(&hint)), "missing {hint}");
    }
    assert_eq!(w.press("cmd+shift+y").as_deref(), Some("horizon.notifications"));
    assert!(w.app.shown("#horizon-notifications-popover"));
    w.press("cmd+shift+u");
    assert!(w.app.shown("#horizon-notifications-popover"));
    w.press("cmd+shift+y");
    assert!(!w.app.shown("#horizon-notifications-popover"));
    assert_eq!(w.app.error(), None);
}

#[test]
fn horizon_deck_shortcut_uses_the_latest_fleet_from_home_mission_control_and_regular_chats() {
    let mut w = HorizonWindow::mount();
    assert_eq!(w.press("cmd+shift+d").as_deref(), Some("horizon.toggle_deck"));
    assert_eq!(w.state("navigator_new_kind"), Value::from("navigator"));
    assert!(w.app.host.run_command("navigator_chats"));
    w.app.frames(25);
    for origin in ["cmd+n", "cmd+shift+h", "cmd+shift+o"] {
        w.press(origin);
        if origin == "cmd+shift+o" {
            w.app.click("#mission-recent-a2");
            w.app.frames(25);
            assert_eq!(w.route(), "/session/a2");
        }
        assert_eq!(w.press("cmd+shift+d").as_deref(), Some("horizon.toggle_deck"));
        assert_eq!(w.route(), "/orbit/nav1");
        assert!(w.app.shown("#horizon-observatory"));
        assert_eq!(w.press("cmd+shift+d").as_deref(), Some("horizon.toggle_deck"));
        assert!(!w.app.shown("#horizon-observatory"));
        assert_eq!(w.route(), "/session/nav1");
    }
    assert_eq!(w.app.error(), None);
}

#[test]
fn horizon_settings_shortcuts_shows_section_rebinds_unbinds_and_resets() {
    let mut w = HorizonWindow::mount();
    w.app.ui.scene.borrow_mut().resize(W, 3800.);
    w.app.frames(20);

    // Open Settings -> Shortcuts via its shortcut
    assert_eq!(w.press("cmd+shift+/").as_deref(), Some("shell.shortcuts"));
    assert_eq!(w.route(), "/settings/shortcuts");

    let texts = w.app.texts();
    for expected in [
        "Horizon",
        "Mission Control",
        "Notifications",
        "New Navigator",
        "Toggle Fleet Observatory",
        "Toggle Mission Board",
        "Recent conversations",
        "Filter projects",
        "Design Mode",
        "Toggle floating dock",
        "Cycle sidebar mode",
        "Switch Chat / Navigator mode",
        "Promote chat to Navigator",
        "Back",
        "Forward",
        "Keyboard shortcuts",
    ] {
        assert!(
            texts.iter().any(|t| t == expected),
            "Settings -> Shortcuts missing `{expected}` in {texts:?}"
        );
    }

    // Rebind Mission Control from cmd+shift+h to cmd+shift+y
    assert_eq!(w.published("horizon.mission_control").as_deref(), Some("cmd+shift+h"));
    let recorder = "#settings-page >> role:button ~\"Change Mission Control\"";
    w.app.click(recorder);
    w.app.frames(5);
    assert_eq!(w.press("cmd+shift+y"), None, "recording captures cmd+shift+y");
    assert_eq!(
        w.published("horizon.mission_control").as_deref(),
        Some("shift+cmd+y"),
        "Horizon shortcut rebinds immediately"
    );

    // Verify the rebound key executes Mission Control and updates the Dock tooltip
    w.rebind_keymap();
    w.app.key(zgx::input::Key::Escape);
    w.app.frames(25);
    assert_eq!(w.press("cmd+shift+y").as_deref(), Some("horizon.mission_control"));
    assert!(w.app.find("#mission-control").is_some());

    // Switch to Home draft so "Mission Control" text isn't already the page heading,
    // then verify the dock tooltip shows the live rebound shortcut.
    assert_eq!(w.press("cmd+n").as_deref(), Some("shell.new_chat"));
    assert!(w.app.find("#chat-home").is_some());
    assert!(
        w.app.find("#mission-dock >> role:button \"Mission Control\"").is_some(),
        "dock button keeps clean accessibility label"
    );
    w.app.hover("#mission-dock-home");
    let rebound_hint = if cfg!(target_os = "macos") {
        "Mission Control (⇧⌘Y)"
    } else {
        "Mission Control (Ctrl+Shift+Y)"
    };
    assert!(
        w.app.wait_until(|app| app.texts().iter().any(|t| t == rebound_hint)),
        "dock tooltip should show `{rebound_hint}`, got {:?}",
        w.app.texts()
    );

    // Unbind Mission Control via Backspace in the recorder -> hint omitted from tooltip
    assert_eq!(w.press("cmd+shift+/").as_deref(), Some("shell.shortcuts"));
    w.app.click(recorder);
    w.app.frames(5);
    w.app.key(zgx::input::Key::Backspace);
    w.app.frames(10);
    assert_eq!(w.published("horizon.mission_control"), None, "Backspace unbinds Horizon shortcut");

    w.app.key(zgx::input::Key::Escape);
    w.app.frames(25);
    w.app.hover("#mission-dock-new");
    w.app.frames(5);
    w.app.hover("#mission-dock-home");
    assert!(
        w.app.wait_until(|app| app.texts().iter().any(|t| t == "Mission Control")),
        "unbound dock tooltip should still show plain label"
    );
    assert!(
        !w.app.texts().iter().any(|t| t.starts_with("Mission Control (")),
        "unbound dock tooltip must omit parenthesized shortcut hint: {:?}",
        w.app.texts()
    );

    // Reset Mission Control back to default cmd+shift+h
    assert_eq!(w.press("cmd+shift+/").as_deref(), Some("shell.shortcuts"));
    w.app.click("#settings-page >> role:button ~\"Reset Mission Control\"");
    w.app.frames(10);
    assert_eq!(
        w.published("horizon.mission_control").as_deref(),
        Some("cmd+shift+h"),
        "Reset restores default Horizon shortcut"
    );
    assert_eq!(w.app.error(), None);
}

fn nav_back_forward_keys() -> (&'static str, &'static str) {
    if cfg!(target_os = "macos") {
        ("cmd+[", "cmd+]")
    } else {
        ("alt+arrowleft", "alt+arrowright")
    }
}

fn history_entries(w: &HorizonWindow) -> Vec<String> {
    let json: serde_json::Value = serde_json::from_str(&w.state("shell_route_history").to_json()).unwrap();
    json["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect()
}

fn seed_two_navigators_with_worker(w: &mut HorizonWindow) {
    let avatar = "navigator_agent_01_glacier_blue";
    let now = serde_json::json!({
        "state": "ready",
        "projects": [{ "id": "p", "name": "Cielon", "device": "mac", "path": "/tmp/cielon", "created": 1 }],
        "chats": [
            { "id": "nav1", "kind": "navigator", "title": "Refactor auth", "project": "p", "updated": 30,
              "status": "working", "navigator": { "avatar": avatar, "name": "Nova" } },
            { "id": "nav2", "kind": "navigator", "title": "Migrate API", "project": "p", "updated": 20,
              "status": "approval", "navigator": { "avatar": avatar, "name": "Sage" } },
            { "id": "a1", "title": "Regular chat", "project": "p", "updated": 10, "status": "done" }
        ],
        "children": {
            "nav2": [
                { "id": "worker2", "parent": "nav2", "title": "Check endpoints", "status": "blocked", "harness": "codex", "updated": 25 }
            ]
        },
        "devices": [], "archived": [], "places": { "pinned": [], "sections": [] }
    });
    w.app.host.set_state("sessions", crate::plugins::json_value(&now)).unwrap();
    w.app.frames(25);
}

#[test]
fn horizon_back_from_navigator_chat_returns_to_same_navigator_observatory() {
    let mut w = HorizonWindow::mount();
    seed_two_navigators_with_worker(&mut w);
    let (back, forward) = nav_back_forward_keys();

    // Open Constellation Rail so we can switch directly between Navigator A and Navigator B.
    assert_eq!(w.press("cmd+alt+b").as_deref(), Some("horizon.cycle_sidebar"));
    assert_eq!(w.state("horizon_sidebar_mode"), Value::from("rail"));

    w.app.click("#constellation-nav-nav1");
    w.app.frames(30);
    assert_eq!(w.route(), "/orbit/nav1");
    assert!(w.app.shown("#horizon-observatory"));

    w.app.click("#constellation-nav-nav2");
    w.app.frames(30);
    assert_eq!(w.route(), "/orbit/nav2");
    assert!(w.app.shown("#horizon-observatory"));

    // Double-click Navigator B's center hub to open its chat.
    w.app.double_click("#horizon-obs-captain");
    w.app.frames(30);
    assert_eq!(w.route(), "/session/nav2");
    assert!(!w.app.shown("#horizon-observatory"));
    assert_eq!(w.state("horizon_observatory_open"), Value::Bool(false));

    // Back must return to Navigator B's Observatory (/orbit/nav2), NOT Navigator A!
    assert_eq!(w.press(back).as_deref(), Some("router.back"));
    assert_eq!(w.route(), "/orbit/nav2");
    assert!(w.app.shown("#horizon-observatory"));
    assert_eq!(w.state("horizon_observatory_open"), Value::Bool(true));

    // Forward returns to Navigator B's chat (/session/nav2).
    assert_eq!(w.press(forward).as_deref(), Some("router.forward"));
    assert_eq!(w.route(), "/session/nav2");
    assert!(!w.app.shown("#horizon-observatory"));
    assert_eq!(w.state("horizon_observatory_open"), Value::Bool(false));

    // Pressing Back twice goes /orbit/nav2 then /orbit/nav1.
    assert_eq!(w.press(back).as_deref(), Some("router.back"));
    assert_eq!(w.route(), "/orbit/nav2");
    assert!(w.app.shown("#horizon-observatory"));

    assert_eq!(w.press(back).as_deref(), Some("router.back"));
    assert_eq!(w.route(), "/orbit/nav1");
    assert!(w.app.shown("#horizon-observatory"));

    // TitleBar Back / Forward buttons also step cleanly between chat and Observatory.
    assert_eq!(w.press(forward).as_deref(), Some("router.forward"));
    assert_eq!(w.route(), "/orbit/nav2");
    assert_eq!(w.press(forward).as_deref(), Some("router.forward"));
    assert_eq!(w.route(), "/session/nav2");
    assert!(!w.app.shown("#horizon-observatory"));

    w.app.click("#titlebar >> role:button \"Back\"");
    w.app.frames(25);
    assert_eq!(w.route(), "/orbit/nav2");
    assert!(w.app.shown("#horizon-observatory"));

    w.app.click("#titlebar >> role:button \"Forward\"");
    w.app.frames(25);
    assert_eq!(w.route(), "/session/nav2");
    assert!(!w.app.shown("#horizon-observatory"));

    assert_eq!(w.app.error(), None);
}

#[test]
fn horizon_back_from_worker_chat_and_split_returns_to_navigator_observatory() {
    let mut w = HorizonWindow::mount();
    seed_two_navigators_with_worker(&mut w);
    let (back, forward) = nav_back_forward_keys();

    assert_eq!(w.press("cmd+shift+h").as_deref(), Some("horizon.mission_control"));
    w.app.click("#mission-card-nav2");
    w.app.frames(35);
    assert_eq!(w.route(), "/orbit/nav2");
    assert!(w.app.shown("#horizon-observatory"));

    // Open orbiting worker chat from Navigator B's Observatory.
    let worker = "#horizon-station-child-worker2";
    w.app.double_click(worker);
    w.app.frames(30);
    assert_eq!(w.route(), "/session/worker2");
    assert!(!w.app.shown("#horizon-observatory"));

    // Back returns to Navigator B's Observatory (NOT stuck in chat mode!).
    assert_eq!(w.press(back).as_deref(), Some("router.back"));
    assert_eq!(w.route(), "/orbit/nav2");
    assert!(w.app.shown("#horizon-observatory"));
    assert_eq!(w.state("horizon_observatory_open"), Value::Bool(true));

    // Forward returns to the worker chat.
    assert_eq!(w.press(forward).as_deref(), Some("router.forward"));
    assert_eq!(w.route(), "/session/worker2");
    assert!(!w.app.shown("#horizon-observatory"));

    // Split beside Navigator from worker chat -> Back returns to /orbit/nav2 and collapses splits.
    w.app.click("#horizon-split-captain");
    w.app.frames(35);
    assert!(w.app.shown("#horizon-solo-captain"));
    assert_eq!(w.press(back).as_deref(), Some("router.back"));
    assert_eq!(w.route(), "/orbit/nav2");
    assert!(w.app.shown("#horizon-observatory"));
    assert!(!w.app.shown("#horizon-solo-captain"));
    assert_eq!(w.state("split.grouped").to_json(), "[]");

    // Enter split directly from Observatory context menu -> single Back returns to /orbit/nav2 and collapses splits.
    w.right_click(worker);
    w.app.frames(20);
    w.app.click("role:menuitem \"Split beside Navigator\"");
    w.app.frames(35);
    assert_eq!(w.route(), "/session/worker2");
    assert!(!w.app.shown("#horizon-observatory"));
    assert!(w.app.shown("#horizon-solo-captain"));

    assert_eq!(w.press(back).as_deref(), Some("router.back"));
    assert_eq!(w.route(), "/orbit/nav2");
    assert!(w.app.shown("#horizon-observatory"));
    assert!(!w.app.shown("#horizon-solo-captain"));
    assert_eq!(w.state("split.grouped").to_json(), "[]");

    assert_eq!(w.app.error(), None);
}

#[test]
fn horizon_back_from_direct_cross_fleet_notification_returns_to_target_navigator_observatory() {
    let mut w = HorizonWindow::mount();
    seed_two_navigators_with_worker(&mut w);
    let (back, _) = nav_back_forward_keys();

    assert_eq!(w.press("cmd+shift+h").as_deref(), Some("horizon.mission_control"));
    w.app.click("#mission-card-nav1");
    w.app.frames(35);
    assert_eq!(w.route(), "/orbit/nav1");
    assert!(w.app.shown("#horizon-observatory"));

    // Jump straight from Navigator A's Observatory to Navigator B's worker via Notifications.
    w.app.click("#horizon-notifications");
    w.app.frames(20);
    w.app.click("#horizon-notification-worker2");
    w.app.frames(30);
    assert_eq!(w.route(), "/session/worker2");
    assert!(!w.app.shown("#horizon-observatory"));

    // First Back returns to Navigator B's Observatory (/orbit/nav2), NOT Navigator A!
    assert_eq!(w.press(back).as_deref(), Some("router.back"));
    assert_eq!(w.route(), "/orbit/nav2");
    assert!(w.app.shown("#horizon-observatory"));

    // Second Back returns to Navigator A's Observatory (/orbit/nav1).
    assert_eq!(w.press(back).as_deref(), Some("router.back"));
    assert_eq!(w.route(), "/orbit/nav1");
    assert!(w.app.shown("#horizon-observatory"));

    // Jump straight from Navigator A's Observatory to Navigator B's own chat via Notifications.
    w.app.click("#horizon-notifications");
    w.app.frames(20);
    w.app.click("#horizon-notification-nav2");
    w.app.frames(30);
    assert_eq!(w.route(), "/session/nav2");
    assert!(!w.app.shown("#horizon-observatory"));

    // First Back returns to Navigator B's Observatory (/orbit/nav2), second Back to /orbit/nav1.
    assert_eq!(w.press(back).as_deref(), Some("router.back"));
    assert_eq!(w.route(), "/orbit/nav2");
    assert!(w.app.shown("#horizon-observatory"));

    assert_eq!(w.press(back).as_deref(), Some("router.back"));
    assert_eq!(w.route(), "/orbit/nav1");
    assert!(w.app.shown("#horizon-observatory"));

    assert_eq!(w.app.error(), None);
}

#[test]
fn horizon_settings_round_trip_and_sidebar_click_preserve_chat_vs_orbit_mode() {
    let mut w = HorizonWindow::mount();
    seed_two_navigators_with_worker(&mut w);
    let (back, _) = nav_back_forward_keys();

    assert_eq!(w.press("cmd+shift+h").as_deref(), Some("horizon.mission_control"));
    w.app.click("#mission-card-nav2");
    w.app.frames(35);
    assert_eq!(w.route(), "/orbit/nav2");

    // Enter Navigator B's chat.
    w.app.double_click("#horizon-obs-captain");
    w.app.frames(30);
    assert_eq!(w.route(), "/session/nav2");
    assert!(!w.app.shown("#horizon-observatory"));

    // Settings round-trip from Navigator B's chat returns to chat (not hijacked to Orbit).
    assert_eq!(w.press("cmd+,").as_deref(), Some("shell.settings"));
    assert_eq!(w.route(), "/settings/general");
    assert_eq!(w.press(back).as_deref(), Some("router.back"));
    assert_eq!(w.route(), "/session/nav2");
    assert!(!w.app.shown("#horizon-observatory"));

    // Leaving Navigator B's chat for Mission Control (/) and stepping Back stays in chat mode.
    assert_eq!(w.press("cmd+shift+h").as_deref(), Some("horizon.mission_control"));
    assert_eq!(w.route(), "/");
    assert_eq!(w.press(back).as_deref(), Some("router.back"));
    assert_eq!(w.route(), "/session/nav2");
    assert!(!w.app.shown("#horizon-observatory"));

    // Step Back once more to Navigator B's Observatory, then Settings round-trip returns to Observatory.
    assert_eq!(w.press(back).as_deref(), Some("router.back"));
    assert_eq!(w.route(), "/orbit/nav2");
    assert!(w.app.shown("#horizon-observatory"));

    assert_eq!(w.press("cmd+,").as_deref(), Some("shell.settings"));
    assert_eq!(w.route(), "/settings/general");
    assert_eq!(w.press(back).as_deref(), Some("router.back"));
    assert_eq!(w.route(), "/orbit/nav2");
    assert!(w.app.shown("#horizon-observatory"));

    // Clicking a Navigator in the standard sidebar upgrades cleanly in-place to /orbit/:id (no duplicate history).
    assert_eq!(w.press("cmd+b").as_deref(), Some("shell.toggle_sidebar"));
    w.app.frames(25);
    w.app.click("#shell-sidebar >> role:button \"Refactor auth\"");
    w.app.frames(35);
    assert_eq!(w.route(), "/orbit/nav1");
    assert!(w.app.shown("#horizon-observatory"));

    assert_eq!(w.press(back).as_deref(), Some("router.back"));
    assert_eq!(w.route(), "/orbit/nav2");
    assert!(w.app.shown("#horizon-observatory"));

    assert_eq!(w.app.error(), None);
}

#[test]
fn horizon_forget_chat_and_streamer_mode_handle_orbit_routes() {
    let mut w = HorizonWindow::mount();
    seed_two_navigators_with_worker(&mut w);

    assert_eq!(w.press("cmd+alt+b").as_deref(), Some("horizon.cycle_sidebar"));
    w.app.click("#constellation-nav-nav1");
    w.app.frames(30);
    assert_eq!(w.route(), "/orbit/nav1");

    w.app.click("#constellation-nav-nav2");
    w.app.frames(30);
    assert_eq!(w.route(), "/orbit/nav2");

    w.app.double_click("#horizon-obs-captain");
    w.app.frames(30);
    assert_eq!(w.route(), "/session/nav2");

    // Streamer Mode: allowing only nav1 hides /orbit/nav2 when clicking TitleBar Back.
    let allowed = Value::from_json(r#"{"nav1":true}"#).unwrap();
    w.app.host.set_state("screens/shell/streamer.luau::streamer_mode_allowed_chats", allowed).unwrap();
    w.app.host.set_state("screens/shell/streamer.luau::streamer_mode_active", Value::Bool(true)).unwrap();
    w.app.frames(20);
    w.app.click("#titlebar >> role:button \"Back\"");
    w.app.frames(30);
    assert_eq!(w.route(), "/orbit/nav1", "Streamer Mode skips hidden /orbit/nav2 on Back");
    assert!(w.app.shown("#horizon-observatory"));

    w.app.host.set_state("screens/shell/streamer.luau::streamer_mode_active", Value::Bool(false)).unwrap();
    w.app.frames(20);

    // Return to /orbit/nav2 and verify both /orbit/nav2 and /session/nav2 exist in history before deletion.
    w.app.click("#constellation-nav-nav2");
    w.app.frames(30);
    assert_eq!(w.route(), "/orbit/nav2");
    w.app.double_click("#horizon-obs-captain");
    w.app.frames(30);
    w.app.click("#horizon-back-observatory");
    w.app.frames(30);
    assert_eq!(w.route(), "/orbit/nav2");
    let before = history_entries(&w);
    assert!(before.iter().any(|p| p == "/orbit/nav2"), "expected /orbit/nav2 in {before:?}");
    assert!(before.iter().any(|p| p == "/session/nav2"), "expected /session/nav2 in {before:?}");

    // Delete nav2 from the sidebar drawer -> forget_chat scrubs both /orbit/nav2 and /session/nav2.
    assert_eq!(w.press("cmd+b").as_deref(), Some("shell.toggle_sidebar"));
    w.app.frames(25);
    w.right_click("#shell-sidebar >> role:button \"Migrate API\"");
    w.app.frames(20);
    w.app.click("role:menuitem \"Delete…\"");
    w.app.frames(25);
    w.app.click("role:dialog \"Delete session?\" >> role:button \"Delete\"");
    w.app.frames(35);

    assert_ne!(w.route(), "/orbit/nav2");
    assert_ne!(w.route(), "/session/nav2");
    let after = history_entries(&w);
    assert!(!after.iter().any(|p| p == "/orbit/nav2"), "forget_chat must scrub /orbit/nav2 from {after:?}");
    assert!(!after.iter().any(|p| p == "/session/nav2"), "forget_chat must scrub /session/nav2 from {after:?}");
    assert_eq!(w.app.error(), None);
}
