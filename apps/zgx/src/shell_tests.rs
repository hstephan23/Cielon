use serde_json::json;
use zgx::{
    scene::Rect,
    input::{InputEvent, Modifiers, PointerButton},
    widgets::WindowGesture,
};
use zgx_script::{ScriptHost, testing::TestApp};

const W: f32 = 1200.;
const H: f32 = 800.;
const STRIP_Y: f32 = 21.;

fn mount() -> TestApp {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui/shell_fixture.luau");
    let app = TestApp::new(|runtime| ScriptHost::new(runtime, path));
    app.ui.scene.borrow_mut().resize(W, H);
    app.frames(30);
    app
}

fn press(app: &mut TestApp, x: f32, y: f32) -> Option<WindowGesture> {
    let _ = app.ui.take_window_gesture();
    let button = PointerButton::Primary;
    app.ui.dispatch_with_modifiers(InputEvent::PointerMove { x, y }, Modifiers::default());
    app.ui.dispatch_with_modifiers(InputEvent::PointerDown { x, y, button }, Modifiers::default());
    let gesture = app.ui.take_window_gesture();
    app.ui.dispatch_with_modifiers(InputEvent::PointerUp { x, y, button }, Modifiers::default());
    app.ui.input.forget_clicks();
    app.settle();
    gesture
}

fn controls(app: &mut TestApp, targets: &[&str]) -> Vec<Rect> {
    targets
        .iter()
        .filter_map(|target| {
            app.find(target)?;
            Some(app.bounds(target))
        })
        .filter(|b| b.y < STRIP_Y && b.y + b.height > STRIP_Y)
        .collect()
}

fn dead_zones(app: &mut TestApp, targets: &[&str]) -> Vec<f32> {
    let on = controls(app, targets);
    let mut dead = Vec::new();
    let mut x = 2.;
    while x < W - 2. {
        let near = on.iter().any(|b| x >= b.x - 2. && x <= b.x + b.width + 2.);
        if !near && press(app, x, STRIP_Y) != Some(WindowGesture::Drag) {
            dead.push(x);
        }
        x += 10.;
    }
    dead
}

const BAR: &[&str] = &[
    "role:button \"Toggle sidebar\"",
    "role:button \"Back\"",
    "role:button \"Forward\"",
    "role:button \"Sidebar view options\"",
    "role:button \"Panel\"",
    "#session-tabs >> role:tab",
    "role:button \"Expand panel\"",
    "role:button \"Show session details\"",
    "role:button \"Hide session details\"",
    "role:button \"Collapse panel\"",
    "\"Resize sidebar\"",
    "\"Resize files\"",
];

#[test]
fn the_title_bar_moves_the_window_across_its_width() {
    let mut app = mount();
    let mut dead: Vec<(&str, Vec<f32>)> = Vec::new();
    dead.push(("a new chat's strip", dead_zones(&mut app, BAR)));

    app.click("#shell-sidebar >> role:button \"Fix the build\"");
    app.frames(10);
    app.click("#titlebar >> role:button \"Panel\"");
    app.frames(40);
    assert!(app.find("#panel-strip").is_some(), "the panel's tabs show in its card");
    dead.push(("a session's strip, its files open", dead_zones(&mut app, BAR)));

    let files = app.bounds("#titlebar >> role:button \"Panel\"");
    let gesture = press(&mut app, files.x + files.width / 2., files.y + files.height / 2.);
    assert_eq!(gesture, None, "the files toggle keeps its press");
    app.frames(40);
    assert_eq!(app.bounds("#shell-files").width, 0., "the files toggle closed them");

    app.click("#titlebar >> role:button \"Toggle sidebar\"");
    app.frames(40);
    dead.push(("the collapsed window's strip", dead_zones(&mut app, BAR)));
    collapsed_alone(&mut app, "collapsed");
    let tab = app.bounds("#session-tabs >> role:tab \"Fix the build\"");
    let forward = app.bounds("#titlebar >> role:button \"Forward\"");
    assert!(tab.x >= forward.x + forward.width, "the tab {tab:?} runs under the controls (Forward {forward:?})");
    let mid = |b: Rect| b.y + b.height / 2.;
    assert!((mid(tab) - mid(forward)).abs() <= 1., "the tab {tab:?} isn't on the controls' line ({forward:?})");
    app.host.reload().expect("the reload failed");
    app.frames(40);
    collapsed_alone(&mut app, "reloaded");
    assert!(app.host.run_command("shell.new_chat"));
    app.frames(40);
    collapsed_alone(&mut app, "a new chat");
    app.click("#titlebar >> role:button \"Back\"");
    app.frames(40);
    app.click("#titlebar >> role:button \"Toggle sidebar\"");
    app.frames(40);

    app.click("#shell-sidebar >> role:button \"Local\"");
    app.frames(30);
    assert!(app.find("#settings").is_some(), "settings opened");
    dead.push(("settings' strip", dead_zones(&mut app, BAR)));
    let dead: Vec<_> = dead.into_iter().filter(|(_, zones)| !zones.is_empty()).collect();
    assert!(dead.is_empty(), "points on the strip that don't move the window: {dead:?}");
}

const EDGE: f32 = 5.;

fn collapsed_alone(app: &mut TestApp, when: &str) {
    assert!(app.find("#shell-rail").is_none(), "{when}: a rail shows");
    assert_eq!(app.bounds("#shell-sidebar").width, 0., "{when}: the sidebar still shows");
    let want = W - 2. * EDGE;
    app.wait_until(|app| app.bounds("#shell-page").width == want);
    assert_eq!(app.bounds("#shell-page").width, want, "{when}: the page isn't the window's width");
}

#[test]
fn a_double_click_on_the_strip_asks_for_the_title_bars_double_click() {
    let mut app = mount();
    let (x, y, button) = (700., STRIP_Y, PointerButton::Primary);
    let mut last = None;
    for _ in 0..2 {
        app.ui.dispatch_with_modifiers(InputEvent::PointerDown { x, y, button }, Modifiers::default());
        last = app.ui.take_window_gesture();
        app.ui.dispatch_with_modifiers(InputEvent::PointerUp { x, y, button }, Modifiers::default());
    }
    app.ui.input.forget_clicks();
    assert_eq!(last, Some(WindowGesture::DoubleClick));
}

fn preview_off(app: &mut TestApp, row: &str, dx: f32, dy: f32) -> (f32, f32) {
    let node = app.target(row).expect("the row");
    let b = app.ui.scene.borrow().hit_bounds(node);
    let (x, y) = (b.x + 40., b.y + b.height / 2.);
    let button = PointerButton::Primary;
    let m = Modifiers::default();
    app.ui.dispatch_with_modifiers(InputEvent::PointerMove { x, y }, m);
    app.ui.dispatch_with_modifiers(InputEvent::PointerDown { x, y, button }, m);
    for step in 1..=4 {
        let part = step as f32 / 4.;
        app.ui.dispatch_with_modifiers(InputEvent::PointerMove { x: x + dx * part, y: y + dy * part }, m);
        app.frames(2);
    }
    let drag = app.ui.input.drag_state().expect("a drag under way");
    let preview = drag.preview.expect("its preview");
    let at = drag.preview_origin.unwrap_or_else(|| {
        let p = app.ui.scene.borrow().transformed_bounds(preview);
        (p.x, p.y)
    });
    app.key(zgx::input::Key::Escape);
    app.ui.dispatch_with_modifiers(InputEvent::PointerUp { x: x + dx, y: y + dy, button }, m);
    app.ui.input.forget_clicks();
    app.frames(30);
    (at.0 - (b.x + dx), at.1 - (b.y + dy))
}

fn assert_under_pointer(app: &mut TestApp, what: &str, title: &str) {
    let off = preview_off(app, &format!("#shell-sidebar >> role:button \"{title}\""), 30., 60.);
    assert!(
        off.0.abs() < 0.5 && off.1.abs() < 0.5,
        "{what}: the preview stood {off:?} from where \"{title}\" was grabbed"
    );
}

#[test]
fn a_dragged_session_stays_where_it_was_grabbed() {
    let mut app = mount();
    assert_under_pointer(&mut app, "a project's row", "Fix the build");
    assert_under_pointer(&mut app, "a later project's row", "Ship the release");
    assert!(app.host.run_command("section"));
    app.frames(30);
    assert_under_pointer(&mut app, "a section's row", "Answer the review");
    assert!(app.host.run_command("pin"));
    app.frames(30);
    assert_under_pointer(&mut app, "a pinned row", "Write the docs");
    assert_under_pointer(&mut app, "a project's row, with pins", "Fix the build");
    assert!(app.host.run_command("many"));
    app.frames(30);
    app.scroll("#shell-sidebar >> role:button \"Ship the release\"", 1500.);
    app.frames(30);
    let row = (1..=400)
        .map(|i| format!("Many {i}"))
        .find(|title| {
            let target = format!("#shell-sidebar >> role:button \"{title}\"");
            app.find(&target).is_some_and(|_| {
                let b = app.bounds(&target);
                b.y > 200. && b.y < 600.
            })
        })
        .expect("a row in view, scrolled");
    assert_under_pointer(&mut app, "a row down a scrolled list", &row);
}

#[test]
fn a_plugins_title_bar_controls_stand_on_glass_over_art() {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui/titlebar_fixture.luau");
    let mut app = TestApp::new(|runtime| ScriptHost::new(runtime, path));
    app.ui.scene.borrow_mut().resize(W, H);
    app.frames(60);
    let island = "#titlebar-actions-island";
    assert!(app.opacity(island) > 0.99, "over art, holding Focus: its island");
    let row = app.bounds("#titlebar-actions");
    let glass = app.bounds(island);
    assert!(glass.x < row.x && glass.x + glass.width > row.x + row.width, "round the row");
    assert!(app.host.run_command("art"));
    app.frames(60);
    assert!(app.opacity(island) < 0.01, "no art, no island");
    assert!(app.host.run_command("art"));
    assert!(app.host.run_command("empty"));
    app.frames(60);
    assert!(app.opacity(island) < 0.01, "an empty row, no island");
}

#[test]
fn the_panels_edge_follows_the_pointer_at_once_and_opening_eases() {
    let mut app = mount();
    app.ui.scene.borrow_mut().resize(1600., 800.);
    app.frames(30);
    app.click("#shell-sidebar >> role:button \"Fix the build\"");
    app.frames(5);
    app.click("#titlebar >> role:button \"Panel\"");
    app.frames(2);
    let opening = app.bounds("#shell-files").width;
    app.frames(60);
    let open = app.bounds("#shell-files").width;
    assert!(opening > 0. && opening < open, "opening eases ({opening} of {open})");
    let edge = app.bounds("\"Resize files\"");
    let (x, y) = (edge.x + edge.width / 2., edge.y + edge.height / 2.);
    let (button, m) = (PointerButton::Primary, Modifiers::default());
    app.ui.dispatch_with_modifiers(InputEvent::PointerMove { x, y }, m);
    app.ui.dispatch_with_modifiers(InputEvent::PointerDown { x, y, button }, m);
    for step in 1..=5 {
        let to = x - 10. * step as f32;
        app.ui.dispatch_with_modifiers(InputEvent::PointerMove { x: to, y }, m);
        app.frames(1);
        let w = app.bounds("#shell-files").width;
        assert!((w - (open + 10. * step as f32)).abs() < 0.5, "step {step}: {w}, wanted {}", open + 10. * step as f32);
    }
    app.ui.dispatch_with_modifiers(InputEvent::PointerUp { x: x - 50., y, button }, m);
    app.ui.input.forget_clicks();
    app.frames(30);
    assert!((app.bounds("#shell-files").width - (open + 50.)).abs() < 0.5, "it stays where it was let go");
}

#[test]
fn the_places_plugins_target_are_there() {
    let mut app = mount();
    for target in ["#shell", "#shell-sidebar", "#sidebar", "#sidebar-actions", "#titlebar", "#titlebar-actions"] {
        assert!(app.find(target).is_some(), "no {target}:\n{}", app.tree());
    }
    assert!(app.find("#sidebar-actions >> role:button \"New chat\"").is_some(), "New chat isn't in #sidebar-actions");
    assert!(app.find("#shell-sidebar >> #sidebar").is_some(), "#sidebar isn't the sidebar's");
    assert!(app.find("#rail").is_none(), "a rail with the rail off");
    app.click("#shell-sidebar >> role:button \"Local\"");
    app.frames(30);
    for target in ["#settings-nav", "#settings-page"] {
        assert!(app.find(target).is_some(), "no {target}:\n{}", app.tree());
    }
}

#[test]
fn a_rested_on_session_shows_its_card() {
    let mut app = mount();
    let row = "#sidebar >> role:button \"Write the docs\"";
    let shown = |app: &mut TestApp, text: &str| x_of(app, &format!("\"{text}\"")).is_some();
    let r = app.bounds(row);
    for dx in [20., 24., 28.] {
        zgx_script::driver::hover_at(&mut app.ui, (r.x + dx, r.y + r.height / 2.));
        app.frames(1);
    }
    assert!(!shown(&mut app, "1h ago"), "not at once");
    assert!(app.wait_until(|app| shown(app, "1h ago")), "the card shows after a rest");
    app.frames(20);
    for text in ["MacBook Pro", "Atlas", "docs"] {
        assert!(shown(&mut app, text), "the card says {text:?}");
    }
    let (x, _) = x_of(&mut app, "\"1h ago\"").unwrap();
    assert!(x > r.x + r.width + 10., "the card's text at {x} stands right of the row {r:?}");
    assert!(app.find("role:dialog \"Tooltip\"").is_none(), "no tooltip around it");
    app.click(row);
    app.frames(20);
    assert!(!shown(&mut app, "1h ago"), "a press puts it away");
}

#[test]
fn a_session_is_renamed_in_its_row() {
    let mut app = mount();
    let calls = |app: &TestApp| {
        app.host
            .states()
            .into_iter()
            .find(|(n, _)| n == "calls" || n.ends_with("::calls"))
            .map_or(String::new(), |(_, v)| match v {
                zgx_script::Value::Str(s) => s.to_string(),
                _ => String::new(),
            })
    };
    let field = "#sidebar >> role:textbox \"Session name\"";
    app.double_click("#sidebar >> role:button \"Write the docs\"");
    app.wait_until(|app| app.find(field).is_some());
    assert!(app.find(field).is_some(), "a double click opens the field");
    assert!(app.ui.input.focused() == app.target(field).ok(), "focused, to type");
    app.ui.dispatch(zgx::input::InputEvent::Text("Write the guide".into()));
    app.key(zgx::input::Key::Enter);
    app.frames(10);
    assert!(app.find(field).is_none(), "↩ closes it");
    assert!(calls(&app).contains("rename:a2:Write the guide"), "↩ keeps it: {}", calls(&app));
    assert!(app.find("#sidebar >> role:button \"Write the guide\"").is_some(), "the row says so");
    app.double_click("#sidebar >> role:button \"Write the guide\"");
    assert!(app.wait_until(|app| app.find(field).is_some()), "open again");
    app.ui.dispatch(zgx::input::InputEvent::Text("Nope".into()));
    app.key(zgx::input::Key::Escape);
    app.frames(10);
    assert!(app.find(field).is_none(), "Esc closes it");
    assert!(!calls(&app).contains("Nope"), "Esc keeps the old name");
    crate::focus_tests::keys_on_row(&mut app, "#sidebar >> role:button \"Tidy the tests\"");
    app.keys("shift+F10");
    assert!(app.wait_until(|app| app.find("role:menuitem \"Rename\"").is_some()));
    app.frames(30);
    app.click("role:menuitem \"Rename\"");
    app.wait_until(|app| app.find(field).is_some());
    assert!(app.find(field).is_some(), "the menu's Rename opens the field in the row");
    assert!(app.find("role:dialog \"Rename session\"").is_none(), "not the dialog");
}

fn shift_click(app: &mut TestApp, target: &str) {
    held_click(app, target, Modifiers { shift: true, ..Modifiers::default() });
}

fn cmd_click(app: &mut TestApp, target: &str) {
    held_click(app, target, cmd(false));
}

fn cmd_shift_click(app: &mut TestApp, target: &str) {
    held_click(app, target, cmd(true));
}

/// ⌘ on macOS, Ctrl elsewhere: the platform's own.
fn cmd(shift: bool) -> Modifiers {
    if cfg!(target_os = "macos") {
        Modifiers { meta: true, shift, ..Modifiers::default() }
    } else {
        Modifiers { control: true, shift, ..Modifiers::default() }
    }
}

fn held_click(app: &mut TestApp, target: &str, held: Modifiers) {
    let b = app.bounds(target);
    let (x, y) = (b.x + b.width / 2., b.y + b.height / 2.);
    let button = PointerButton::Primary;
    app.ui.dispatch_with_modifiers(InputEvent::PointerMove { x, y }, held);
    app.ui.dispatch_with_modifiers(InputEvent::PointerDown { x, y, button }, held);
    app.ui.dispatch_with_modifiers(InputEvent::PointerUp { x, y, button }, held);
    app.ui.input.forget_clicks();
    app.frames(10);
}
fn menu_on(app: &mut TestApp, target: &str, item: &str) {
    let b = app.bounds(target);
    zgx_script::driver::right_click_at(&mut app.ui, (b.x + b.width / 2., b.y + b.height / 2.));
    app.wait_until(|app| app.find(item).is_some());
    app.frames(20);
}
fn state_text(app: &TestApp, name: &str) -> String {
    let own = format!("::{name}");
    app.host
        .states()
        .into_iter()
        .find(|(n, _)| n == name || n.ends_with(&own))
        .map_or(String::new(), |(_, v)| format!("{v:?}"))
}

#[test]
fn shift_clicked_sessions_are_acted_on_together() {
    const BUILD: &str = "#sidebar >> role:button \"Fix the build\"";
    const DOCS: &str = "#sidebar >> role:button \"Write the docs\"";
    const TESTS: &str = "#sidebar >> role:button \"Tidy the tests\"";
    const RELEASE: &str = "#sidebar >> role:button \"Ship the release\"";
    const REVIEW: &str = "#sidebar >> role:button \"Answer the review\"";
    const PIN: &str = "role:menuitem \"Pin\"";
    const RENAME: &str = "role:menuitem \"Rename\"";
    let marks = |app: &TestApp| {
        let text = state_text(app, "shell_sidebar_marked");
        ["a1", "a2", "a3", "b1", "b2"].into_iter().filter(|id| text.contains(id)).collect::<Vec<_>>()
    };
    let mut app = mount();
    app.click(RELEASE);
    app.frames(20);
    let open = state_text(&app, "shell_selected");
    assert!(open.contains("b1"), "opened: {open}");

    shift_click(&mut app, BUILD);
    assert_eq!(marks(&app), ["a1", "a2", "a3", "b1"], "everything between");
    shift_click(&mut app, TESTS);
    assert_eq!(marks(&app), ["a3", "b1"], "nearer, fewer");
    shift_click(&mut app, REVIEW);
    assert_eq!(marks(&app), ["b1", "b2"], "the other way");
    shift_click(&mut app, DOCS);
    assert_eq!(marks(&app), ["a2", "a3", "b1"]);
    assert_eq!(state_text(&app, "shell_selected"), open, "nothing opened");

    menu_on(&mut app, TESTS, PIN);
    assert!(app.find(PIN).is_some(), "their menu:\n{}", app.tree());
    for single in [RENAME, "role:menuitem \"Copy\""] {
        assert!(app.find(single).is_none(), "{single} is one session's");
    }
    for several in ["role:menuitem \"Move to\"", "role:menuitem \"Archive\"", "role:menuitem \"Delete…\""] {
        assert!(app.find(several).is_some(), "{several}");
    }
    app.click(PIN);
    app.wait_until(|app| state_text(app, "shell_places").contains("a2"));
    app.frames(30);
    let places = state_text(&app, "shell_places");
    assert!(["a2", "a3", "b1"].iter().all(|id| places.contains(id)) && !places.contains("b2"), "those pinned: {places}");

    menu_on(&mut app, DOCS, "role:menuitem \"Unpin\"");
    app.click("role:menuitem \"Unpin\"");
    app.wait_until(|app| !state_text(app, "shell_places").contains("a2"));
    app.frames(30);
    let places = state_text(&app, "shell_places");
    assert!(!places.contains("a3") && !places.contains("b1"), "all unpinned: {places}");

    menu_on(&mut app, REVIEW, RENAME);
    assert!(app.find(RENAME).is_some(), "its own menu");
    assert!(marks(&app).is_empty(), "let go");
    app.key(zgx::input::Key::Escape);
    app.frames(30);

    shift_click(&mut app, DOCS);
    assert_eq!(marks(&app), ["a2", "a3", "b1"]);
    app.click(RELEASE);
    app.frames(10);
    assert!(marks(&app).is_empty(), "a plain click lets them go");
    shift_click(&mut app, DOCS);
    assert!(!marks(&app).is_empty());
    app.click("#sidebar-actions >> role:button \"New chat\"");
    app.frames(20);
    assert!(marks(&app).is_empty(), "a new chat lets them go");

    shift_click(&mut app, TESTS);
    assert_eq!(marks(&app), ["a3"], "the first alone");
    shift_click(&mut app, REVIEW);
    assert_eq!(marks(&app), ["a3", "b1", "b2"]);
    menu_on(&mut app, TESTS, "role:menuitem \"Delete…\"");
    app.click("role:menuitem \"Delete…\"");
    let dialog = "role:dialog \"Delete 3 sessions?\"";
    assert!(app.wait_until(|app| app.find(dialog).is_some()), "{}", app.tree());
    app.frames(30);
    app.click(&format!("{dialog} >> role:button \"Delete\""));
    assert!(app.wait_until(|app| [TESTS, RELEASE, REVIEW].iter().all(|row| app.find(row).is_none())), "all gone");
    assert!(app.find(DOCS).is_some(), "the rest stay");
}

#[test]
fn cmd_clicked_sessions_are_picked_one_by_one() {
    const BUILD: &str = "#sidebar >> role:button \"Fix the build\"";
    const DOCS: &str = "#sidebar >> role:button \"Write the docs\"";
    const TESTS: &str = "#sidebar >> role:button \"Tidy the tests\"";
    const RELEASE: &str = "#sidebar >> role:button \"Ship the release\"";
    const REVIEW: &str = "#sidebar >> role:button \"Answer the review\"";
    let marks = |app: &TestApp| {
        let text = state_text(app, "shell_sidebar_marked");
        ["a1", "a2", "a3", "b1", "b2"].into_iter().filter(|id| text.contains(id)).collect::<Vec<_>>()
    };
    let mut app = mount();
    app.click(RELEASE);
    app.frames(20);
    let open = state_text(&app, "shell_selected");
    assert!(open.contains("b1"), "opened: {open}");

    cmd_click(&mut app, BUILD);
    assert_eq!(marks(&app), ["a1", "b1"], "the open one and it");
    cmd_click(&mut app, TESTS);
    assert_eq!(marks(&app), ["a1", "a3", "b1"], "one more, none between");
    cmd_click(&mut app, BUILD);
    assert_eq!(marks(&app), ["a3", "b1"], "taken away again");
    assert_eq!(state_text(&app, "shell_selected"), open, "nothing opened");

    cmd_click(&mut app, RELEASE);
    assert_eq!(marks(&app), ["a3"], "the open one taken away, others kept");
    let fill = |app: &mut TestApp, row: &str| {
        let id = app.target(row).unwrap_or_else(|e| panic!("{row}: {e:?}"));
        match app.ui.scene.borrow().kind(id) {
            zgx::scene::NodeKind::Panel { quad, .. } | zgx::scene::NodeKind::Quad(quad) => quad.fill,
            other => panic!("{row} paints no box: {other:?}"),
        }
    };
    app.ui.dispatch_with_modifiers(InputEvent::PointerMove { x: W - 40., y: H / 2. }, Modifiers::default());
    app.frames(40);
    let (opened, plain, picked) = (fill(&mut app, RELEASE), fill(&mut app, BUILD), fill(&mut app, TESTS));
    assert_ne!(opened, plain, "the open one unmarked still shows as open");
    assert_ne!(opened, picked, "and not as marked");
    cmd_click(&mut app, RELEASE);
    assert_eq!(marks(&app), ["a3", "b1"], "back in");

    cmd_click(&mut app, BUILD);
    shift_click(&mut app, DOCS);
    assert_eq!(marks(&app), ["a1", "a2"], "⇧ alone marks the run from the last one picked, and only it");

    cmd_click(&mut app, REVIEW);
    assert_eq!(marks(&app), ["a1", "a2", "b2"]);
    cmd_shift_click(&mut app, RELEASE);
    assert_eq!(marks(&app), ["a1", "a2", "b1", "b2"], "⌘⇧ adds the run, keeping the rest");
    shift_click(&mut app, TESTS);
    assert_eq!(marks(&app), ["a3", "b1", "b2"], "the anchor stayed where ⌘ last put it");
    cmd_click(&mut app, TESTS);
    assert_eq!(marks(&app), ["b1", "b2"], "one taken out of the run");

    menu_on(&mut app, RELEASE, "role:menuitem \"Archive\"");
    assert!(app.find("role:menuitem \"Move to\"").is_some(), "their menu:\n{}", app.tree());
    assert!(app.find("role:menuitem \"Rename\"").is_none(), "not one session's");
    app.key(zgx::input::Key::Escape);
    app.frames(30);

    app.click(BUILD);
    app.frames(10);
    assert!(marks(&app).is_empty(), "a plain click lets them go");
    cmd_click(&mut app, BUILD);
    assert!(marks(&app).is_empty(), "the open one alone, taken away, leaves none");
}

#[test]
fn a_shift_click_skips_what_is_folded_away() {
    let mut app = mount();
    app.click("#sidebar >> role:button \"Answer the review\"");
    app.frames(20);
    app.click("#sidebar >> role:button \"Atlas\"");
    app.frames(60);
    assert!(app.find("#sidebar >> role:button \"Write the docs\"").is_none(), "folded:\n{}", app.tree());
    shift_click(&mut app, "#sidebar >> role:button \"Fix the build\"");
    let marked = state_text(&app, "shell_sidebar_marked");
    assert!(["a1", "b1", "b2"].iter().all(|id| marked.contains(id)), "{marked}");
    assert!(!marked.contains("a2") && !marked.contains("a3"), "hidden ones left: {marked}");
}

fn x_of(app: &mut TestApp, selector: &str) -> Option<(f32, f32)> {
    let target = zgx_script::driver::parse(selector).ok()?;
    app.ui.prepare_frame();
    let found = zgx_script::driver::find_all(&app.ui, &app.handle, &target).unwrap_or_default();
    let scene = app.ui.scene.borrow();
    let id = found.into_iter().find(|&id| scene.layout_visible(id))?;
    let b = scene.transformed_bounds(id);
    Some((b.x, b.width))
}

#[test]
fn a_sessions_copy_menu_copies_and_says_so() {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui/shell_fixture.luau");
    let mut app = TestApp::with_desktop(|runtime| ScriptHost::new(runtime, path.clone()));
    app.ui.scene.borrow_mut().resize(W, H);
    app.frames(30);
    crate::focus_tests::keys_on_row(&mut app, "#sidebar >> role:button \"Write the docs\"");
    app.keys("shift+F10");
    assert!(app.wait_until(|app| app.find("role:menuitem \"Copy\"").is_some()));
    app.frames(20);
    app.click("role:menuitem \"Copy\"");
    assert!(app.wait_until(|app| app.find("role:menuitem \"Harness session ID\"").is_some()), "the submenu:\n{}", app.tree());
    assert!(app.find("role:menuitem \"Codex conversation link\"").is_some(), "a Codex thread's link");
    app.frames(20);
    app.click("role:menuitem \"Codex conversation link\"");
    app.wait_until(|app| !app.desktop.as_ref().unwrap().clipboard().is_empty());
    assert_eq!(app.desktop.as_ref().unwrap().clipboard(), "codex://threads/th%207%2Fa", "its id encoded, as production's");
    assert!(app.wait_until(|app| app.find("\"Codex conversation link copied\"").is_some()), "said so");
    let mut app = TestApp::with_desktop(|runtime| ScriptHost::new(runtime, path.clone()));
    app.ui.scene.borrow_mut().resize(W, H);
    app.frames(30);
    crate::focus_tests::keys_on_row(&mut app, "#sidebar >> role:button \"Tidy the tests\"");
    app.keys("shift+F10");
    assert!(app.wait_until(|app| app.find("role:menuitem \"Copy\"").is_some()));
    app.frames(20);
    app.click("role:menuitem \"Copy\"");
    assert!(app.wait_until(|app| app.find("role:menuitem \"Session ID\"").is_some()));
    assert!(app.find("role:menuitem \"Harness session ID\"").is_none(), "no harness id, none offered");
    app.frames(20);
    app.click("role:menuitem \"Cielon conversation link\"");
    assert!(
        app.wait_until(|app| app.desktop.as_ref().unwrap().clipboard().starts_with("cielon://open/chat/a3?workspace=")),
        "the Zeron link: {:?}",
        app.desktop.as_ref().unwrap().clipboard()
    );
    assert!(app.wait_until(|app| app.find("\"Cielon conversation link copied\"").is_some()), "said so");
}

#[test]
fn deleting_a_session_asks_first() {
    let mut app = mount();
    let calls = |app: &TestApp| {
        app.host.states().into_iter().find(|(n, _)| n == "calls" || n.ends_with("::calls")).map_or(String::new(), |(_, v)| match v {
            zgx_script::Value::Str(s) => s.to_string(),
            _ => String::new(),
        })
    };
    let ask = |app: &mut TestApp| {
        crate::focus_tests::keys_on_row(app, "#sidebar >> role:button \"Tidy the tests\"");
        app.keys("shift+F10");
        assert!(app.wait_until(|app| app.find("role:menuitem \"Delete…\"").is_some()));
        app.frames(20);
        app.click("role:menuitem \"Delete…\"");
        let open = |app: &mut TestApp| {
            app.host.states().into_iter().any(|(n, v)| n.ends_with("::shell_delete_open") && v == zgx_script::Value::Bool(true))
        };
        assert!(app.wait_until(|app| open(app)), "the question");
        app.frames(60);
        app.ui.prepare_frame();
    };
    ask(&mut app);
    assert!(app.find("\"“Tidy the tests” will be permanently deleted. This can’t be undone.\"").is_some(), "its title in it:\n{}", app.tree());
    app.click("role:dialog \"Delete session?\" >> role:button \"Cancel\"");
    app.frames(30);
    assert!(!calls(&app).contains("delete:a3"), "Cancel keeps it");
    let mut app = mount();
    ask(&mut app);
    app.click("role:dialog \"Delete session?\" >> role:button \"Delete\"");
    assert!(app.wait_until(|app| calls(app).contains("delete:a3")), "Delete deletes it: {}", calls(&app));
}

#[test]
fn the_panels_edge_resizes_from_the_keys() {
    let mut app = mount();
    app.click("#shell-sidebar >> role:button \"Fix the build\"");
    app.frames(20);
    app.click("#titlebar >> role:button \"Panel\"");
    app.frames(60);
    let edge = app.target("role:slider \"Resize files\"").expect("the edge, a slider of the panel's width");
    assert!(app.ui.input.focus(&app.ui.scene, Some(edge)), "it takes focus");
    let w = |app: &mut TestApp| app.bounds("#shell-files").width;
    let open = w(&mut app);
    app.keys("shift+ArrowRight");
    app.frames(40);
    assert!((w(&mut app) - (open - 64.)).abs() < 0.5, "⇧→ four steps narrower: {} from {open}", w(&mut app));
    app.key(zgx::input::Key::ArrowLeft);
    app.frames(40);
    assert!((w(&mut app) - (open - 64. + 16.)).abs() < 0.5, "← a step wider: {}", w(&mut app));
    for _ in 0..40 {
        app.key(zgx::input::Key::ArrowLeft);
    }
    app.frames(40);
    let side = app.bounds("#shell-sidebar").width;
    assert!(W - side - w(&mut app) >= 300. - 0.5, "the chat keeps its least");
}

#[test]
fn a_session_dropped_on_the_chat_is_mentioned() {
    use zgx::input::{InputEvent, PointerButton};
    let mut app = mount();
    app.click("#sidebar >> role:button \"Fix the build\"");
    app.frames(20);
    let row = app.bounds("#sidebar >> role:button \"Write the docs\"");
    let to = app.bounds("#chat-composer");
    let (x0, y0) = (row.x + 40., row.y + row.height / 2.);
    let (x1, y1) = (to.x + to.width / 2., to.y + to.height / 2.);
    let button = PointerButton::Primary;
    app.ui.dispatch(InputEvent::PointerMove { x: x0, y: y0 });
    app.ui.dispatch(InputEvent::PointerDown { x: x0, y: y0, button });
    for i in 1..=12 {
        let t = i as f32 / 12.;
        app.ui.dispatch(InputEvent::PointerMove { x: x0 + (x1 - x0) * t, y: y0 + (y1 - y0) * t });
        app.frames(1);
    }
    app.frames(5);
    assert!(app.find("#chat-drop-mention").is_some(), "carried over the chat: Drop to mention\n{}", app.tree());
    assert!(app.find("#chat-drop").is_none(), "not Drop to attach");
    app.ui.dispatch(InputEvent::PointerUp { x: x1, y: y1, button });
    app.ui.input.forget_clicks();
    app.frames(20);
    assert!(app.find("#chat-drop-mention").is_none(), "dropped: gone");
    assert!(app.find("#chat-composer >> \"Write the docs\"").is_some(), "a chip for it on the composer:\n{}", app.tree());
}

fn said(app: &TestApp) -> String {
    app.host.states().into_iter().find(|(n, _)| n == "calls" || n.ends_with("::calls")).map_or(String::new(), |(_, v)| match v {
        zgx_script::Value::Str(s) => s.to_string(),
        _ => String::new(),
    })
}

fn project_menu(app: &mut TestApp, project: &str, item: &str) {
    let head = app.bounds(&format!("#sidebar >> \"{project}\""));
    zgx_script::driver::right_click_at(&mut app.ui, (head.x + head.width / 2., head.y + head.height / 2.));
    let item = format!("role:menuitem \"{item}\"");
    assert!(app.wait_until(|app| app.find(&item).is_some()), "the project's menu:\n{}", app.tree());
    app.frames(20);
    app.click(&item);
}

fn dialog_open(app: &TestApp, name: &str) -> bool {
    app.host.states().into_iter().any(|(n, v)| n.ends_with(&format!("::{name}")) && v == zgx_script::Value::Bool(true))
}

#[test]
fn a_projects_header_renames_it() {
    let mut app = mount();
    project_menu(&mut app, "Borealis", "Edit project…");
    assert!(app.wait_until(|app| dialog_open(app, "project_edit_open")), "the question");
    app.frames(60);
    assert_eq!(app.text("role:dialog \"Edit project\" >> role:textbox"), "Borealis", "its name to start from");
    app.fill("role:dialog \"Edit project\" >> role:textbox", "  Aurora  ");
    app.frames(10);
    app.click("role:dialog \"Edit project\" >> role:button \"Save\"");
    assert!(app.wait_until(|app| said(app).contains("rename_project:borealis:Aurora")), "renamed, trimmed: {}", said(&app));
    assert!(app.wait_until(|app| app.find("#sidebar >> \"Aurora\"").is_some()), "its header says so");
}

#[test]
fn removing_a_project_asks_first() {
    let mut app = mount();
    project_menu(&mut app, "Borealis", "Remove…");
    assert!(app.wait_until(|app| dialog_open(app, "shell_project_remove_open")), "the question");
    app.frames(60);
    app.ui.prepare_frame();
    assert!(
        app.find("\"Removing “Borealis” permanently deletes its 2 sessions on devbox. This can’t be undone.\"").is_some(),
        "what goes with it:\n{}",
        app.tree()
    );
    app.click("role:dialog \"Remove project?\" >> role:button \"Cancel\"");
    app.frames(30);
    assert!(!said(&app).contains("delete_project"), "Cancel keeps it");
    let mut app = mount();
    project_menu(&mut app, "Borealis", "Remove…");
    assert!(app.wait_until(|app| dialog_open(app, "shell_project_remove_open")));
    app.frames(60);
    app.click("role:dialog \"Remove project?\" >> role:button \"Remove\"");
    assert!(app.wait_until(|app| said(app).contains("delete_project:borealis")), "Remove removes it: {}", said(&app));
    assert!(
        app.wait_until(|app| {
            app.frames(1);
            app.find("#sidebar >> role:button \"Ship the release\"").is_none()
        }),
        "its sessions with it"
    );
}

#[test]
fn a_tab_carried_near_an_end_of_its_strip_scrolls_it() {
    let mut app = mount();
    app.ui.scene.borrow_mut().resize(800., H);
    app.frames(30);
    assert!(app.host.run_command("partner_chats"));
    app.frames(10);
    app.click("#shell-sidebar >> role:button \"Answer the review\"");
    app.frames(30);
    let rows: Vec<String> = ["a1", "a2", "a3", "b1", "b2"]
        .iter()
        .enumerate()
        .map(|(i, id)| format!(r#"{{"kind":"row","key":"{id}","children":[{{"kind":"leaf","id":"{id}"}},{{"kind":"leaf","id":"p{}"}}]}}"#, i + 1))
        .collect();
    let tabs = zgx_script::Value::from_json(&format!("[{}]", rows.join(","))).unwrap();
    app.host.set_state("screens/shell/split.luau::inset_split_trees", tabs).unwrap();
    app.frames(60);
    let room = app.bounds("#session-tabs-scroll");
    let first = app.bounds("#session-tab-a1").x;
    assert!(first < room.x - 1., "the strip overflows, scrolled past its start: a1 at {first}, the strip at {}", room.x);
    let from = app.bounds("#session-tab-b2");
    let (x, y) = (from.x + from.width / 2., from.y + from.height / 2.);
    let button = PointerButton::Primary;
    app.ui.dispatch(InputEvent::PointerMove { x, y });
    app.ui.dispatch(InputEvent::PointerDown { x, y, button });
    app.frames(2);
    let to = room.x + 8.;
    for i in 1..=20 {
        let px = x + (to - x) * i as f32 / 20.;
        app.ui.dispatch(InputEvent::PointerMove { x: px, y });
        app.frames(1);
    }
    let held = app.bounds("#session-tab-a1").x;
    app.frames(60);
    let after = app.bounds("#session-tab-a1").x;
    assert!(after > held + 20., "held near the start, the strip scrolls toward it: a1 {held} then {after}");
    app.ui.dispatch(InputEvent::PointerUp { x: to, y, button });
    app.ui.input.forget_clicks();
    app.frames(60);
    let shell = app.bounds("#shell");
    let from = app.bounds("#session-tab-a2");
    let (x, y) = (from.x + from.width / 2., from.y + from.height / 2.);
    app.ui.dispatch(InputEvent::PointerMove { x, y });
    app.ui.dispatch(InputEvent::PointerDown { x, y, button });
    app.frames(2);
    for i in 1..=20 {
        app.ui.dispatch(InputEvent::PointerMove { x: x + i as f32 * 5., y: y + i as f32 * 15. });
        app.frames(1);
    }
    app.frames(20);
    let held = app.bounds("#shell");
    assert_eq!(held, shell, "held off the strip, the window's content keeps its room");
    app.ui.dispatch(InputEvent::PointerUp { x: x + 100., y: y + 300., button });
    app.ui.input.forget_clicks();
    app.frames(60);
    assert_eq!(app.error(), None);
}

#[test]
fn multi_org_switcher_and_settings_luau_suites_pass() {
    let ui = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui");
    for filter in [
        "multi-org:",
        "search switches tabs on General, Browser, and Organization, and Cloud joins Workspace without a duplicate heading",
        "opening a page asks once a visit, not again as it builds again",
        "a member who isn't an admin sees roles, not the ways to change them",
    ] {
        let report = zgx_script::test_runner::run(&ui, Some(filter), |outcome| {
            if let Some(failure) = &outcome.failure {
                eprintln!("{}: {failure}", outcome.name);
            }
        })
        .expect("luau tests run");
        assert!(!report.outcomes.is_empty(), "no test matched {filter:?}");
        assert_eq!(report.failed(), 0, "{filter}: {report:?}");
    }
}

#[test]
fn multiplayer_m2_luau_suite_passes() {
    let ui = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui");
    let report = zgx_script::test_runner::run(&ui, Some("multiplayer-m2:"), |outcome| {
        if let Some(failure) = &outcome.failure {
            eprintln!("{}: {failure}", outcome.name);
        }
    })
    .expect("luau tests run");
    assert!(!report.outcomes.is_empty(), "no test matched multiplayer-m2:");
    assert_eq!(report.failed(), 0, "multiplayer-m2: {report:?}");
}

#[test]
fn multiplayer_m3_luau_suite_passes() {
    let ui = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui");
    let report = zgx_script::test_runner::run(&ui, Some("multiplayer-m3:"), |outcome| {
        if let Some(failure) = &outcome.failure {
            eprintln!("{}: {failure}", outcome.name);
        }
    })
    .expect("luau tests run");
    assert!(!report.outcomes.is_empty(), "no test matched multiplayer-m3:");
    assert_eq!(report.failed(), 0, "multiplayer-m3: {report:?}");
}

#[test]
fn multiplayer_harden_luau_suite_passes() {
    let ui = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui");
    let report = zgx_script::test_runner::run(&ui, Some("multiplayer-harden:"), |outcome| {
        if let Some(failure) = &outcome.failure {
            eprintln!("{}: {failure}", outcome.name);
        }
    })
    .expect("luau tests run");
    assert!(!report.outcomes.is_empty(), "no test matched multiplayer-harden:");
    assert_eq!(report.failed(), 0, "multiplayer-harden: {report:?}");
}

#[test]
fn cloud_usage_luau_suite_passes() {
    let ui = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui");
    let report = zgx_script::test_runner::run(&ui, Some("cloud-usage:"), |outcome| {
        if let Some(failure) = &outcome.failure {
            eprintln!("{}: {failure}", outcome.name);
        }
    })
    .expect("luau tests run");
    assert!(!report.outcomes.is_empty(), "no test matched cloud-usage:");
    assert_eq!(report.failed(), 0, "cloud-usage: {report:?}");
}

#[test]
fn api_costs_luau_suite_passes() {
    let ui = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui");
    for filter in ["api-costs:", "API usage:", "chart:"] {
        let report = zgx_script::test_runner::run(&ui, Some(filter), |outcome| {
            if let Some(failure) = &outcome.failure {
                eprintln!("{}: {failure}", outcome.name);
            }
        })
        .expect("luau tests run");
        assert!(!report.outcomes.is_empty(), "no test matched {filter:?}");
        assert_eq!(report.failed(), 0, "{filter}: {report:?}");
    }
}

#[test]
fn multiplayer_m4_luau_suite_passes() {
    let ui = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui");
    let report = zgx_script::test_runner::run(&ui, Some("multiplayer-m4:"), |outcome| {
        if let Some(failure) = &outcome.failure {
            eprintln!("{}: {failure}", outcome.name);
        }
    })
    .expect("luau tests run");
    assert!(!report.outcomes.is_empty(), "no test matched multiplayer-m4:");
    assert_eq!(report.failed(), 0, "multiplayer-m4: {report:?}");
}

#[test]
fn multiplayer_m5_luau_suite_passes() {
    let ui = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui");
    let report = zgx_script::test_runner::run(&ui, Some("multiplayer-m5:"), |outcome| {
        if let Some(failure) = &outcome.failure {
            eprintln!("{}: {failure}", outcome.name);
        }
    })
    .expect("luau tests run");
    assert!(!report.outcomes.is_empty(), "no test matched multiplayer-m5:");
    assert_eq!(report.failed(), 0, "multiplayer-m5: {report:?}");
}

#[test]
fn multiplayer_guest_bar_luau_suite_passes() {
    let ui = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui");
    let report = zgx_script::test_runner::run(&ui, Some("multiplayer-guest-bar:"), |outcome| {
        if let Some(failure) = &outcome.failure {
            eprintln!("{}: {failure}", outcome.name);
        }
    })
    .expect("luau tests run");
    assert!(!report.outcomes.is_empty(), "no test matched multiplayer-guest-bar:");
    assert_eq!(report.failed(), 0, "multiplayer-guest-bar: {report:?}");
}

#[test]
fn multiplayer_control_grants_luau_suite_passes() {
    let ui = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui");
    let report = zgx_script::test_runner::run(&ui, Some("multiplayer-control-grants:"), |outcome| {
        if let Some(failure) = &outcome.failure {
            eprintln!("{}: {failure}", outcome.name);
        }
    })
    .expect("luau tests run");
    assert!(!report.outcomes.is_empty(), "no test matched multiplayer-control-grants:");
    assert_eq!(report.failed(), 0, "multiplayer-control-grants: {report:?}");
}

#[test]
fn multiplayer_antigravity_tos_luau_suite_passes() {
    let ui = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui");
    let report = zgx_script::test_runner::run(&ui, Some("multiplayer-antigravity-tos"), |outcome| {
        if let Some(failure) = &outcome.failure {
            eprintln!("{}: {failure}", outcome.name);
        }
    })
    .expect("luau tests run");
    assert!(!report.outcomes.is_empty(), "no test matched multiplayer-antigravity-tos");
    assert_eq!(report.failed(), 0, "multiplayer-antigravity-tos: {report:?}");
}

#[test]
fn zeron_v2_antigravity_tos_composer_and_lane_error_mapping_passes() {
    use crate::plugins::live;

    let ui = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui");
    let root = tempfile::tempdir().expect("tempdir");
    let templates = root.path().join("templates");
    live::sync_zeron(&ui, &templates).expect("sync_zeron");
    live::compose(&templates, "zeron-v2", &Default::default(), false).expect("compose zeron-v2");
    let live_dir = templates.join(live::LIVE);
    for entry in std::fs::read_dir(&ui).expect("read ui dir").flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(".luau") && !live_dir.join(&name).exists() {
            std::fs::copy(entry.path(), live_dir.join(&name)).expect("copy fixture");
        }
    }
    let tests_dir = live_dir.join("tests");
    std::fs::create_dir_all(&tests_dir).expect("create tests dir");
    std::fs::copy(
        ui.join("tests/multiplayer_antigravity_tos.test.luau"),
        tests_dir.join("multiplayer_antigravity_tos.test.luau"),
    )
    .expect("copy antigravity tos test");

    let report = zgx_script::test_runner::run(&live_dir, Some("multiplayer-antigravity-tos-composer:"), |outcome| {
        if let Some(failure) = &outcome.failure {
            eprintln!("{}: {failure}", outcome.name);
        }
    })
    .expect("zeron-v2 luau tests run");
    assert!(!report.outcomes.is_empty(), "no test matched multiplayer-antigravity-tos-composer:");
    assert_eq!(report.failed(), 0, "zeron-v2 multiplayer-antigravity-tos-composer: {report:?}");
}

#[test]
fn sidebar_time_ago_and_shared_activity_luau_suites_pass() {
    let ui = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui");
    for filter in [
        "a row's time moves on as the clock does",
        "the clock moves as a corner would read otherwise",
        "corners hours old don't move the clock",
        "a timer firing in the same wall-clock second still re-arms due",
        "system.wake refreshes a stale clock",
        "shared activity:",
    ] {
        let report = zgx_script::test_runner::run(&ui, Some(filter), |outcome| {
            if let Some(failure) = &outcome.failure {
                eprintln!("{}: {failure}", outcome.name);
            }
        })
        .expect("luau tests run");
        assert!(!report.outcomes.is_empty(), "no test matched {filter:?}");
        assert_eq!(report.failed(), 0, "{filter}: {report:?}");
    }
}

#[test]
fn shared_split_button_is_inset_from_the_row_corner() {
    let mut app = mount();
    assert!(app.host.run_command("settings_stub.sign_in"));
    app.frames(20);
    assert!(app.host.run_command("multiplayer_stub.seed_default"));
    app.frames(20);
    app.click("#shell-sidebar >> role:button \"Fix the build\"");
    app.frames(20);
    app.hover("#shared-row-sh_direct_viewer");
    app.frames(10);
    let row = app.bounds("#shared-row-sh_direct_viewer");
    let button = app.bounds("#shared-split-sh_direct_viewer");
    let top = button.y - row.y;
    let right = row.x + row.width - button.x - button.width;
    assert!(
        (top - 4.).abs() <= 0.5 && (right - 4.).abs() <= 0.5,
        "shared split button {button:?} in {row:?} has top={top}, right={right}"
    );
    assert_eq!(app.error(), None);
}

#[test]
fn sidebar_navigators_and_views_luau_suites_pass() {
    let ui = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui");
    for filter in [
        "sidebar lens:",
        "sidebar navigators:",
        "sidebar projects:",
        "Activity:",
        "the sidebar opens with Activity",
        "the Archived shelf starts folded",
        "every Organize setting",
        "folding at each level",
        "the view menu: both levels",
        "groups stand the most recently active first",
        "a collapsed group still lists its sessions",
        "a group taller than the list folds",
        "empty projects fold into one row",
        "with Archived shown, an empty project stays",
        "a device's header under its project",
        "the rail's tiles and an open flyout",
        "every folded section's count ends on the same line",
        "every sidebar view option draws a side chat",
        "sidebar sharing:",
        "brought back, it can be archived again",
        "on the shelf it has its project's icon",
        "a group folds and opens in one motion",
        "a session with nothing under it reads as before",
        "its side chats are said, as many as go",
        "subagents and side chats are named both",
        "a refused delete says so, and the session stays",
        "a delete the host makes says nothing",
        "sidebar-mp-polish:",
    ] {
        let report = zgx_script::test_runner::run(&ui, Some(filter), |outcome| {
            if let Some(failure) = &outcome.failure {
                eprintln!("FAIL {}: {failure}", outcome.name);
            }
        })
        .expect("luau tests run");
        assert!(!report.outcomes.is_empty(), "no test matched {filter:?}");
        assert_eq!(report.failed(), 0, "{filter}: {report:?}");
    }
}

fn assert_chat_stage(app: &mut TestApp) -> Rect {
    assert!(app.find("#home-headline-row >> \"Start a session anywhere\"").is_some());
    assert!(app.shown("#home-chat-hero"));
    assert!(app.shown("#home-horizon-arc"));
    assert!(app.find("#home-horizon-zenith").is_some(), "active agent zenith station must render");
    assert!(app.find("#home-horizon-add").is_some(), "subtle add-agent station must render");
    assert!(app.find("#home-ribbon-top").is_none());
    assert!(app.find("#home-ribbon-bottom").is_none());
    assert!(app.find("#home-navigator-hero").is_none());
    assert!(app.find("#home-navigator-logo").is_none());
    let pane = app.bounds("#chat-home");
    let arc = app.bounds("#home-horizon-arc");
    let headline = app.bounds("#home-headline-row");
    let preferred: f32 = if pane.height >= 560. { 156. } else if pane.height >= 460. { 112. } else { 72. };
    let available = headline.y - pane.y - 20.;
    assert!(
        arc.height >= 60. && (arc.height - preferred.min(available)).abs() <= 1.,
        "expected responsive Horizon Arc height above {headline:?} in {pane:?}, got {arc:?}"
    );
    assert!(
        (arc.x + arc.width / 2. - (pane.x + pane.width / 2.)).abs() <= 1.
            && arc.y >= pane.y + 8.
            && arc.y + arc.height <= headline.y - 8.,
        "Horizon Arc {arc:?} must be centered and clear of the top of {pane:?} and {headline:?}"
    );
    arc
}

fn assert_captain_stage(app: &mut TestApp) -> Rect {
    assert!(app.find("#home-chat-hero").is_none());
    assert!(app.find("#home-horizon-arc").is_none());
    assert!(app.find("#home-headline-row >> \"Chart a mission with your fleet\"").is_some());
    assert!(app.find("#home-navigator-hero >> role:button \"Change Navigator icon\"").is_some());
    let pane = app.bounds("#chat-home");
    let logo = app.bounds("#home-navigator-logo");
    let headline = app.bounds("#home-headline-row");
    let preferred: f32 = if pane.height >= 640. {
        204.
    } else if pane.height >= 520. {
        164.
    } else if pane.height >= 440. {
        120.
    } else {
        76.
    };
    assert!(app.shown("#home-compass"));
    let gap = if pane.height >= 560. { 18. } else { 6. };
    let clearance = gap + if pane.height >= 520. { 20. } else { 4. };
    let available = headline.y - pane.y - clearance;
    assert!(
        logo.width == logo.height && logo.width >= 60. && (logo.width - preferred.min(available)).abs() <= 1.,
        "expected a responsive square Captain above {headline:?} in {pane:?}, got {logo:?}"
    );
    assert!(
        (logo.x + logo.width / 2. - (pane.x + pane.width / 2.)).abs() <= 1.
            && logo.y >= pane.y + 4.
            && (logo.y + logo.height - (headline.y - gap)).abs() <= 1.,
        "Captain {logo:?} must be centered and anchored {gap}px above {headline:?} in {pane:?}"
    );
    logo
}

#[test]
fn home_kind_thumb_is_concentric_and_matches_the_checked_radio() {
    use zgx::layout::Length;

    for theme in ["light", "dark"] {
        let mut app = mount();
        assert!(app.host.run_command(&format!("theme_{theme}")));
        // Auto positioning can land on the same content origin even if zgx dropped the insets.
        let node = app.target("#home-kind-segmented-thumb").unwrap();
        let style = app.ui.scene.borrow().style(node);
        let inset = style.layout_options.expect("explicit thumb insets").inset;
        assert_eq!([inset.left, inset.top], [Some(Length::Px(2.)); 2]);

        for (kind, label, index) in [("standard", "Chat", 1), ("navigator", "Navigator", 2)] {
            if kind == "navigator" {
                app.click("#home-kind-segmented >> \"Navigator\"");
            }
            app.frames(20);
            assert_eq!(state_json(&app, "navigator_new_kind"), kind);
            let track = app.bounds("#home-kind-segmented");
            let thumb = app.bounds("#home-kind-segmented-thumb");
            let radio = app.target(&format!("#home-kind-segmented >> role:radio[{index}]")).unwrap();
            assert_eq!(app.ui.semantics.borrow().get(radio).unwrap().checked, Some(true));
            let segment = app.ui.scene.borrow().bounds(radio);
            let top = thumb.y - track.y;
            let bottom = track.y + track.height - thumb.y - thumb.height;
            let outer = if kind == "standard" {
                thumb.x - track.x
            } else {
                track.x + track.width - thumb.x - thumb.width
            };
            assert_eq!((track.width, track.height), (214., 32.));
            assert_eq!((thumb.width, thumb.height), (104., 26.));
            assert!(
                (top - bottom).abs() <= 0.5 && (top - outer).abs() <= 0.5 && (outer - 3.).abs() <= 0.5,
                "{theme} {label} thumb {thumb:?} in {track:?} has top={top}, bottom={bottom}, outer={outer}"
            );
            assert_eq!(thumb, segment, "{theme} {label} thumb must cover its checked radio");
            assert_navigator_clean(&app);
        }
    }
}

#[test]
fn navigator_home_and_settings_render_cleanly() {
    let mut app = mount();
    app.frames(20);
    let headline = app.bounds("#home-headline-row");
    let switcher = app.bounds("#home-kind-switch");
    let seg = app.bounds("#home-kind-segmented");
    let thumb = app.bounds("#home-kind-segmented-thumb");
    let composer = app.bounds("#chat-composer");
    eprintln!("HEADLINE: {headline:?}\nSWITCHER: {switcher:?}\nSEG: {seg:?}\nTHUMB: {thumb:?}\nCOMPOSER: {composer:?}");
    assert!(switcher.width > 80. && switcher.height >= 24., "Chat|Navigator switcher must have visible size: {switcher:?}");
    assert!(
        ((seg.x + seg.width * 0.5) - (composer.x + composer.width * 0.5)).abs() <= 1.0,
        "Chat|Navigator pill ({seg:?}) must be horizontally centered over composer ({composer:?})"
    );
    let top_inset = thumb.y - seg.y;
    let bot_inset = (seg.y + seg.height) - (thumb.y + thumb.height);
    let left_inset = thumb.x - seg.x;
    assert!(
        (top_inset - bot_inset).abs() <= 0.5 && (top_inset - left_inset).abs() <= 0.5 && top_inset >= 2.0,
        "Chat thumb ({thumb:?}) must sit concentrically inset inside track ({seg:?}): top={top_inset} bot={bot_inset} left={left_inset}"
    );
    assert!(
        switcher.y + switcher.height <= composer.y - 8.,
        "Chat|Navigator switcher ({switcher:?}) must sit clearly above composer ({composer:?}) with zero overlap"
    );
    assert!(
        headline.y + headline.height <= switcher.y,
        "Headline ({headline:?}) must not overlap Chat|Navigator switcher ({switcher:?})"
    );

    // Check frame-to-frame stability (zero oscillation/flicker)
    let mut rects = Vec::new();
    for _ in 0..10 {
        app.frame();
        let b = app.bounds("#home-kind-switch");
        rects.push((b.x.round() as i32, b.y.round() as i32, b.width.round() as i32, b.height.round() as i32));
    }
    assert!(rects.windows(2).all(|w| w[0] == w[1]), "Home switcher flickered across frames: {rects:?}");

    assert_chat_stage(&mut app);

    // Switch to Navigator mode and verify prominent logo + controls sit cleanly with zero overlap
    app.click("#home-kind-switch >> \"Navigator\"");
    app.frames(15);
    let home_logo = assert_captain_stage(&mut app);
    assert_eq!(home_logo.width, 202., "At 1200x800 the Captain leaves room for Polaris above the cap");
    // A tall window can fit Polaris and the full-size Captain.
    app.ui.scene.borrow_mut().resize(W, 900.);
    app.frames(15);
    assert_eq!(assert_captain_stage(&mut app).width, 204., "Tall window should render full 204px Captain");
    app.ui.scene.borrow_mut().resize(W, H);
    app.frames(15);
    assert_eq!(assert_captain_stage(&mut app), home_logo);
    let nav_headline = app.bounds("#home-headline-row");
    let nav_switcher = app.bounds("#home-kind-switch");
    let nav_seg = app.bounds("#home-kind-segmented");
    let nav_thumb = app.bounds("#home-kind-segmented-thumb");
    let nav_right_inset = (nav_seg.x + nav_seg.width) - (nav_thumb.x + nav_thumb.width);
    let nav_top_inset = nav_thumb.y - nav_seg.y;
    assert!(
        (nav_top_inset - nav_right_inset).abs() <= 0.5 && nav_thumb.x > nav_seg.x + nav_seg.width * 0.45,
        "Navigator thumb ({nav_thumb:?}) must glide to the right segment with concentric inset inside ({nav_seg:?}): top={nav_top_inset} right={nav_right_inset}"
    );
    assert!(
        nav_headline.y + nav_headline.height <= nav_switcher.y,
        "Navigator headline ({nav_headline:?}) must not overlap switcher ({nav_switcher:?})"
    );
    assert!(
        home_logo.y + home_logo.height <= nav_switcher.y,
        "Home Navigator logo ({home_logo:?}) must not overlap switcher ({nav_switcher:?})"
    );
    assert!(
        home_logo.y + home_logo.height <= composer.y,
        "Home Navigator logo ({home_logo:?}) must not overlap composer ({composer:?})"
    );
    assert!(app.find("#home-navigator-controls").is_some(), "Navigator controls should appear below composer");
    let controls = app.bounds("#home-navigator-controls");
    eprintln!("CONTROLS: {controls:?}");
    assert!(
        controls.y >= composer.y + composer.height + 6.,
        "Navigator controls ({controls:?}) must sit cleanly below composer ({composer:?})"
    );

    // The identity pill opens the editor without a separate "Icon:" button.
    let control_buttons = zgx_script::driver::find_all(
        &app.ui,
        &app.handle,
        &zgx_script::driver::parse("#home-navigator-controls >> role:button").unwrap(),
    )
    .unwrap();
    assert_eq!(
        control_buttons.len(),
        4,
        "Navigator controls should show Navigator identity, Fleet preset, Mission options, and Configure fleet"
    );
    assert!(app.find("#home-navigator-identity").is_some());
    assert!(app.find("#home-navigator-controls >> role:button \"Fleet preset\"").is_some());
    assert!(app.find("#home-navigator-options").is_some());
    assert!(app.find("#home-navigator-configure").is_some());
    assert!(app.find("#home-navigator-controls >> role:button \"Configure fleet\"").is_some());
    assert!(
        app.find("#home-navigator-controls >> \"Icon:\"").is_none(),
        "Duplicate Icon button must be removed from #home-navigator-controls"
    );

    // Switching Fleet preset to Cross-Review Fleet automatically reflects Reviewer in #home-navigator-options
    assert_eq!(
        app.text("#home-navigator-options"),
        "Match Navigator",
        "Auto Fleet starts with Match Navigator summary and no Reviewer badge"
    );
    app.click("#home-navigator-controls >> role:button \"Fleet preset\"");
    app.frames(15);
    assert!(app.find("role:listbox >> \"Cross-Review Fleet\"").is_some(), "Fleet dropdown should open");
    app.click("role:listbox >> \"Cross-Review Fleet\"");
    app.frames(20);
    assert!(
        app.text("#home-navigator-options").contains("Reviewer"),
        "Switching to Cross-Review Fleet should include Reviewer in #home-navigator-options, got {:?}",
        app.text("#home-navigator-options")
    );
    app.click("#home-navigator-controls >> role:button \"Fleet preset\"");
    app.frames(15);
    app.click("role:listbox >> \"Auto Fleet\"");
    app.frames(20);
    assert!(
        !app.text("#home-navigator-options").contains("Reviewer"),
        "Switching back to Auto Fleet should remove Reviewer from #home-navigator-options, got {:?}",
        app.text("#home-navigator-options")
    );
    assert_eq!(app.text("#home-navigator-options"), "Match Navigator");

    // Clicking the Captain twice toggles the picker. Both keyboard activation
    // keys reach the same choices and Escape returns focus to the trigger.
    app.click("#home-navigator-logo");
    app.frames(10);
    let picker = app.bounds("#home-avatar-picker");
    assert!(picker.width >= 300. && picker.height >= 100., "Avatar picker must have real size: {picker:?}");
    app.click("#home-navigator-logo");
    app.frames(15);
    assert!(!app.shown("#home-avatar-picker"));
    for key in [zgx::input::Key::Enter, zgx::input::Key::Space] {
        let button = app.target("#home-navigator-logo").unwrap();
        app.ui.input.focus(&app.ui.scene, Some(button));
        app.key(key);
        app.frames(12);
        assert!(app.find("#home-avatar-picker >> role:radio \"Cosmic Navy\"").is_some());
        app.keys("Escape");
        app.frames(15);
        assert!(!app.shown("#home-avatar-picker"));
    }
    app.click("#home-navigator-logo");
    app.frames(12);
    app.click("#home-avatar-picker >> role:radio \"Cosmic Navy\"");
    app.frames(15);
    assert!(!app.shown("#home-avatar-picker"));
    assert_eq!(state_json(&app, "navigator_new_avatar"), "navigator_agent_14_cosmic_navy");
    assert!(
        app.find("#home-navigator-controls >> \"Icon: Cosmic Navy\"").is_none(),
        "No duplicate Icon: Cosmic Navy button should render on #home-navigator-controls"
    );
    assert_eq!(assert_captain_stage(&mut app), home_logo);
    assert_eq!(app.bounds("#home-headline-row"), nav_headline);
    assert_eq!(app.bounds("#home-kind-switch"), nav_switcher);
    assert_eq!(app.bounds("#chat-composer"), composer);

    // Open #home-navigator-options popover and verify Threads, Worker access, and Reviewer gate controls
    app.click("#home-navigator-options");
    app.frames(15);
    assert!(app.shown("#home-navigator-options-popover"), "Mission options popover should open");
    assert!(app.find("#home-navigator-options-popover >> role:button \"Threads\"").is_some(), "Threads select should render");
    assert!(app.find("#home-navigator-options-popover >> role:button \"Worker access\"").is_some(), "Worker access select should render");
    assert!(app.find("#home-navigator-options-popover >> role:switch \"Reviewer gate\"").is_some(), "Reviewer gate switch should render");
    // Changing Threads inside the popover updates the compact summary
    app.click("#home-navigator-options-popover >> role:button \"Threads\"");
    app.frames(12);
    app.click("role:menuitem \"4\"");
    app.frames(12);
    assert_eq!(app.text("#home-navigator-options"), "Match Navigator · 4 threads");
    app.click("#home-navigator-options-popover >> role:button \"Threads\"");
    app.frames(12);
    app.click("role:menuitem \"Auto\"");
    app.frames(12);
    assert_eq!(app.text("#home-navigator-options"), "Match Navigator");
    app.keys("Escape");
    app.frames(15);
    assert!(!app.shown("#home-navigator-options-popover"));

    // Clicking icon-only Configure fleet button opens Settings -> Navigator with #navigator-crew-editor for Auto Fleet
    assert!(
        app.find("#home-navigator-configure >> \"Configure fleet\"").is_none(),
        "Configure fleet button on Home should be icon-only without visible text"
    );
    let home_cfg = app.bounds("#home-navigator-configure");
    assert_eq!(home_cfg.width, home_cfg.height, "Home Configure fleet button should be square icon-only: {home_cfg:?}");
    app.click("#home-navigator-configure");
    app.frames(25);
    assert!(app.find("#settings").is_some(), "Configure button should navigate to Settings");
    assert!(app.find("#navigator-crew-editor").is_some(), "Fleet Editor should open inline for Auto Fleet");
    let editor_bounds = app.bounds("#navigator-crew-editor");
    assert!(
        editor_bounds.width >= 300. && editor_bounds.height >= 200.,
        "Fleet Editor must have real layout bounds: {editor_bounds:?}"
    );
    assert!(app.find("#navigator-crew-editor >> \"Auto Fleet\"").is_some(), "Fleet Editor should show Auto Fleet");
    assert!(app.find("#navigator-crew-editor >> \"All connected (Auto)\"").is_some(), "Allowed Harnesses pool should render");

    // Verify Fleet Defaults Worker Access dropdown offers Match Navigator
    let crew_access_sel = "#navigator-crew-editor >> \"Inherit global default\"";
    let ca_y = app.bounds(crew_access_sel).y;
    if ca_y > 700. {
        app.scroll("#settings-navigator-tabs", (ca_y - 350.).max(0.));
        app.frames(15);
    }
    app.click(crew_access_sel);
    app.frames(10);
    assert!(
        app.find("role:menuitem \"Match Navigator (live Access pill)\"").is_some(),
        "Fleet Worker Access select should offer Match Navigator"
    );
    app.click("role:menuitem \"Match Navigator (live Access pill)\"");
    app.frames(10);

    assert!(app.find("#crew-editor-roles").is_some(), "Subagent Roles & Threads section should render");
    let roles_bounds = app.bounds("#crew-editor-roles");
    assert!(
        roles_bounds.width >= 300. && roles_bounds.height >= 120.,
        "Fleet Editor roles section must have valid bounds: {roles_bounds:?}"
    );
    assert!(app.find("#crew-role-implementer").is_some(), "Auto Fleet should render implementer role");
    assert!(
        app.find("#crew-role-implementer >> \"Enabled\"").is_none(),
        "Decluttered RoleCard header should not render literal Enabled text"
    );
    assert!(
        app.find("#crew-role-implementer >> \"Access: Follow Fleet\"").is_some(),
        "Per-role Access dropdown should render inside role card"
    );
    assert!(app.find("#crew-role-scout").is_some(), "Auto Fleet should render scout role");
    assert!(app.find("#crew-role-reviewer").is_some(), "Auto Fleet should render reviewer role");
    assert!(app.find("#crew-role-integrator").is_some(), "Auto Fleet should render integrator role");

    // RoleCard ⋯ menu exposes Move up / Move down / Remove role
    let role_actions_sel = "#crew-role-implementer >> role:button \"Actions for implementer\"";
    scroll_into_view(&mut app, "#settings-navigator-tabs", role_actions_sel);
    app.click(role_actions_sel);
    app.frames(15);
    assert!(app.find("role:menuitem \"Move up\"").is_some(), "Role actions menu should show Move up");
    assert!(app.find("role:menuitem \"Move down\"").is_some(), "Role actions menu should show Move down");
    assert!(app.find("role:menuitem \"Remove role\"").is_some(), "Role actions menu should show Remove role");
    let move_up_item = app.target("role:menuitem \"Move up\"").unwrap();
    assert!(
        app.ui.semantics.borrow().get(move_up_item).unwrap().disabled,
        "Move up should be disabled for the first role"
    );
    app.keys("Escape");
    app.frames(12);

    // Scroll the settings scroll view into #crew-editor-roles and pin a harness & model on implementer
    let pin_sel = "#crew-role-implementer >> \"+ Pin harness & model\"";
    let pin_y = app.bounds(pin_sel).y;
    if pin_y > 700. {
        app.scroll("#settings-navigator-tabs", (pin_y - 350.).max(0.));
        app.frames(15);
    }
    app.click(pin_sel);
    app.frames(15);
    assert!(app.find("#crew-role-implementer >> \"#1 Primary\"").is_some(), "Pinning should render #1 Primary target");
    assert!(app.find("#crew-role-implementer >> \"+ Add fallback\"").is_some(), "Pinning should render + Add fallback button");

    // Scroll down to Add Role bar, quick-add tester, then save
    let tester_sel = "#crew-editor-roles >> \"+ tester\"";
    let tester_y = app.bounds(tester_sel).y;
    if tester_y > 700. {
        app.scroll("#crew-role-implementer", (tester_y - 350.).max(0.));
        app.frames(15);
    }
    app.click(tester_sel);
    app.frames(15);
    assert!(app.find("#crew-role-tester").is_some(), "Quick-adding tester should render tester role");

    let save_sel = "#navigator-crew-editor >> \"Save Fleet\"";
    let save_y = app.bounds(save_sel).y;
    if save_y > 700. {
        app.scroll("#crew-role-tester", (save_y - 350.).max(0.));
        app.frames(15);
    }
    app.click(save_sel);
    app.frames(15);
    assert!(app.find("#navigator-crew-editor").is_none(), "Fleet Editor should close after Save Fleet");
    // Reset scroll back to top of Settings -> Navigator before continuing
    if app.bounds("#settings-navigator-tabs").y < 60. {
        app.scroll("#settings >> \"Fleet Presets\"", -2500.);
        app.frames(15);
    }

    // Return to Home, set an explicit Reviewer gate override on Auto Fleet via #home-navigator-options-popover,
    // then verify changing Default Fleet Preset in Settings clears the stale override cleanly.
    app.click("#settings-nav >> \"Back to chats\"");
    app.frames(15);
    assert_eq!(app.text("#home-navigator-options"), "Match Navigator");
    app.click("#home-navigator-options");
    app.frames(15);
    assert!(app.find("#home-navigator-options-popover").is_some());
    app.click("#home-navigator-options-popover >> role:switch \"Reviewer gate\"");
    app.frames(15);
    assert!(
        app.text("#home-navigator-options").contains("Reviewer"),
        "Enabling Reviewer gate switch should update #home-navigator-options summary, got {:?}",
        app.text("#home-navigator-options")
    );
    app.keys("Escape");
    app.frames(15);

    // Open Settings -> Navigator and verify BOTH tabs render completely
    app.click("#shell-sidebar >> role:button \"Local\"");
    app.frames(25);
    assert!(app.find("#settings").is_some(), "settings opened");
    app.click("#settings >> \"Navigator\"");
    app.frames(20);
    assert!(app.find("#settings-navigator-tabs").is_some(), "Settings -> Navigator tabs should render");
    assert!(app.find("#settings >> \"Default Fleet Preset\"").is_some(), "Fleet tab rows should render");
    assert!(
        app.find("#settings >> \"Match Navigator (default)\"").is_some(),
        "Default Worker Access should show Match Navigator (default)"
    );
    assert!(app.find("#settings >> \"Default Navigator Icon\"").is_some(), "Avatar picker section should render");
    assert!(app.find("#settings >> \"Random (default)\"").is_some(), "Random default avatar option should render");

    // Switching Default Fleet Preset in Settings to Cloud Parallel Fleet clears the stale Reviewer gate override
    app.click("#settings >> role:button \"Choose default fleet\"");
    app.frames(15);
    app.click("role:menuitem \"Cloud Parallel Fleet\"");
    app.frames(15);

    app.click("#settings-navigator-tabs >> \"Guardrails & Landing\"");
    app.frames(20);
    assert!(app.find("#settings >> \"Max concurrent workers\"").is_some(), "Guardrails tab rows should render");
    assert!(app.find("#settings >> \"Max delegation depth\"").is_some(), "Max delegation depth row should render");
    assert!(app.find("#settings >> \"Navigator write access\"").is_some(), "Navigator write access row should render");
    assert!(app.find("#settings >> \"Git landing commit style\"").is_some(), "Landing style row should render");

    // Return to Home: stale Reviewer override was cleared by Settings Default Fleet Preset change
    app.click("#settings-nav >> \"Back to chats\"");
    app.frames(15);
    assert!(
        !app.text("#home-navigator-options").contains("Reviewer"),
        "Changing Default Fleet Preset in Settings should clear stale Reviewer override, got {:?}",
        app.text("#home-navigator-options")
    );
    assert_eq!(app.text("#home-navigator-options"), "Match Navigator");
    // Switch back to standard Chat so persisted state is clean
    app.click("#home-kind-switch >> \"Chat\"");
    app.frames(10);
    assert!(app.find("#home-navigator-controls").is_none(), "Navigator controls hide in Chat mode");
    assert_chat_stage(&mut app);

    // Verify Mission Board tab renders cleanly when opening a Navigator session with tasks & guardrail pause
    app.click("#shell-sidebar >> role:button \"Fix the build\"");
    app.frames(15);
    app.host
        .shared("chat.session", zgx_script::Value::Nil)
        .set(
            zgx_script::Value::from_json(
                r#"{
                    "id": "a1",
                    "state": "idle",
                    "title": "Fix the build",
                    "kind": "navigator",
                    "access": "full-access",
                    "navigator": {
                        "crewPresetId": "cross-review",
                        "avatar": "navigator_agent_04_cyberpunk_violet",
                        "maxConcurrentWorkers": 6,
                        "readOnlyNavigator": true
                    },
                    "mission": {
                        "missionId": "m-test",
                        "goal": "Refactor the authentication parser, wire live Match Navigator permission inheritance across workers, and verify complete test coverage before landing.",
                        "wave": 2,
                        "status": "pausedGuardrail",
                        "pauseReason": { "kind": "retryLimit", "taskId": "t1", "attempts": 3 },
                        "updatedAt": "2026-12-21T18:00:00Z",
                        "tasks": [
                            {
                                "id": "t1",
                                "title": "Implement parser cleanup",
                                "role": "implementer",
                                "status": "reviewing",
                                "isolation": "worktree",
                                "harness": "claude-code",
                                "model": "claude-sonnet-4",
                                "branch": "cielon/nav-t1",
                                "workerChatId": "w1",
                                "diffAdded": 42,
                                "diffRemoved": 11,
                                "review": { "verdict": "approved", "harness": "codex" }
                            },
                            {
                                "id": "t2",
                                "title": "Audit shared config",
                                "role": "scout",
                                "status": "running",
                                "isolation": "shared",
                                "harness": "codex",
                                "model": "gpt-5.3-codex",
                                "workerChatId": "w2"
                            },
                            {
                                "id": "t3",
                                "title": "Run final integration suite",
                                "role": "tester",
                                "status": "planned",
                                "isolation": "auto",
                                "dependsOn": ["t1", "t2"]
                            },
                            {
                                "id": "t4",
                                "title": "Bootstrap mission state",
                                "role": "scout",
                                "status": "landed",
                                "isolation": "shared"
                            }
                        ]
                    }
                }"#,
            )
            .expect("json"),
        );
    app.frames(30);
    assert!(app.find("#mission-board-tab").is_some(), "Mission Board should auto-open and render for Navigator chat");
    assert!(app.find("#mission-navigator-logo").is_some(), "Prominent Navigator logo should render on Mission Board");
    let mission_logo = app.bounds("#mission-navigator-logo");
    assert!(
        mission_logo.width >= 50. && mission_logo.height >= 50.,
        "Mission Board Navigator logo must be >= 50x50: {mission_logo:?}"
    );
    assert!(app.find("#mission-board-tab >> \"Mission · Wave 2\"").is_some(), "Mission wave header should render");
    assert!(app.find("#mission-board-tab >> \"Guardrail pause\"").is_some(), "Guardrail pause banner should render");
    assert!(app.find("#mission-board-tab >> \"Implement parser cleanup\"").is_some(), "Mission task row should render");
    assert!(app.find("#mission-board-tab >> \"Reviewer approved\"").is_some(), "Review verdict badge should render");
    assert!(
        app.find("#mission-board-tab >> \"Reviewer gate\"").is_some(),
        "Mission Board on cross-review with omitted requireReviewer should still show Reviewer gate badge"
    );
    assert!(app.find("#mission-board-tab >> \"Max 6 threads\"").is_some(), "Mission Board should show effective thread cap badge");
    assert!(app.find("#mission-configure-crew").is_some(), "Mission Configure fleet button should render");
    assert!(
        app.find("#mission-board-header >> role:button \"Configure fleet\"").is_some(),
        "Mission Configure fleet icon button should carry Configure fleet accessible label"
    );
    assert!(
        app.find("#mission-configure-crew >> \"Configure fleet\"").is_none(),
        "Mission Configure fleet button should be icon-only without visible text"
    );
    let mission_cfg = app.bounds("#mission-configure-crew");
    assert_eq!(mission_cfg.width, mission_cfg.height, "Mission Configure fleet button should be square icon-only: {mission_cfg:?}");
    assert!(app.find("#mission-board-footer >> \"Open fleet in Split (3)\"").is_some());

    // Header shows resolved Match Navigator (Full access) badge instead of confusing standalone Read-only
    assert!(
        app.find("#mission-worker-access >> \"Match Navigator (Full access)\"").is_some(),
        "Mission Board header should show resolved Match Navigator (Full access) badge"
    );
    assert!(
        app.find("#mission-board-tab >> \"Read-only\"").is_none(),
        "Confusing standalone Read-only badge should be removed"
    );
    assert!(
        app.find("#mission-write-phase").is_none(),
        "Direct write unlocked badge must not appear while mission has active/paused tasks"
    );

    // Long mission goal (>115 chars) renders a 2-line preview with click-to-expand that wraps cleanly across lines
    let full_goal = "Refactor the authentication parser, wire live Match Navigator permission inheritance across workers, and verify complete test coverage before landing.";
    let preview_goal = app.text("#mission-board-goal");
    assert!(
        preview_goal.ends_with('…') && preview_goal.len() < full_goal.len(),
        "Long mission goal should start as a truncated preview, got {preview_goal:?}"
    );
    assert!(
        app.find("#mission-board-tab >> role:button \"Show more\"").is_some(),
        "Collapsed long goal should expose Show more toggle"
    );
    let preview_bounds = app.bounds("#mission-board-goal");
    app.click("#mission-board-tab >> role:button \"Show more\"");
    app.frames(15);
    assert!(
        app.find("#mission-board-tab >> role:button \"Show less\"").is_some(),
        "Expanded goal should expose Show less toggle"
    );
    assert_eq!(
        app.text("#mission-board-goal"),
        full_goal,
        "Clicking Show more should reveal the full mission goal"
    );
    let tab_bounds = app.bounds("#mission-board-tab");
    let goal_bounds = app.bounds("#mission-board-goal");
    assert!(
        goal_bounds.width > 100. && goal_bounds.width <= tab_bounds.width + 1.,
        "Mission goal ({goal_bounds:?}) must stay within panel width ({tab_bounds:?})"
    );
    assert!(
        goal_bounds.height >= 36. && goal_bounds.height > preview_bounds.height,
        "Expanded long mission goal must wrap cleanly across multiple lines: preview={preview_bounds:?}, expanded={goal_bounds:?}"
    );

    // Completed shelf defaults collapsed while active/planned/needs tasks exist
    assert!(app.find("#mission-shelf-completed-head").is_some(), "Completed shelf header should render");
    assert!(
        app.find("#mission-task-t4").is_none(),
        "Completed shelf must start collapsed while active tasks exist"
    );

    // Settled worktree task shows Land button; running shared task does NOT show Land
    assert!(app.find("#mission-task-t1 >> \"Land\"").is_some(), "Reviewing worktree task should render Land button");
    assert!(app.find("#mission-task-t2 >> \"Land\"").is_none(), "Running shared checkout task must NOT render Land button");

    // Planned task shows Waiting on dependencies and no noisy Discard button row
    assert!(
        app.find("#mission-task-t3 >> \"Waiting on: Implement parser cleanup, Audit shared config\"").is_some(),
        "Planned task with dependsOn should display Waiting on dependencies"
    );
    assert!(app.find("#mission-task-t3 >> \"Discard\"").is_none(), "Planned task should not show noisy Discard button");
    assert!(app.find("#mission-task-t3 >> \"Land\"").is_none(), "Planned task must not show Land button");

    // Live worker approval in chat.asks + chat.ask_details reactively renders approval card WITHOUT changing chat.session
    app.host
        .shared("chat.ask_details", zgx_script::Value::Nil)
        .set(
            zgx_script::Value::from_json(
                r#"{ "w2": { "request": "req-42", "kind": "approval", "command": "cargo test -p zeron-engine" } }"#,
            )
            .expect("json"),
        );
    app.host
        .shared("chat.asks", zgx_script::Value::Nil)
        .set(zgx_script::Value::from_json(r#"{ "w2": "approval" }"#).expect("json"));
    app.frames(20);
    assert!(app.find("#mission-approval-w2").is_some(), "Live worker approval card should render reactively");
    assert!(app.find("#mission-approval-w2 >> \"Needs approval\"").is_some(), "Approval card should show Needs approval badge");
    assert!(app.find("#mission-approval-w2 >> \"Allow once\"").is_some(), "Approval card should show Allow once button");
    assert!(app.find("#mission-approval-w2 >> \"Deny\"").is_some(), "Approval card should show Deny button");
    assert!(
        app.find("#mission-task-t2 >> \"Needs approval\"").is_some(),
        "Task card badge should elevate reactively to Needs approval"
    );

    // Once all tasks are landed with zero active workers/asks, Mission Board shows Direct write unlocked
    app.host
        .shared("chat.asks", zgx_script::Value::Nil)
        .set(zgx_script::Value::from_json(r#"{}"#).expect("json"));
    app.host
        .shared("chat.ask_details", zgx_script::Value::Nil)
        .set(zgx_script::Value::from_json(r#"{}"#).expect("json"));
    app.host
        .shared("chat.session", zgx_script::Value::Nil)
        .set(
            zgx_script::Value::from_json(
                r#"{
                    "id": "a1",
                    "state": "idle",
                    "title": "Fix the build",
                    "kind": "navigator",
                    "access": "full-access",
                    "navigator": {
                        "crewPresetId": "cross-review",
                        "avatar": "navigator_agent_04_cyberpunk_violet",
                        "maxConcurrentWorkers": 6,
                        "writePolicy": "whenQuiescent"
                    },
                    "mission": {
                        "missionId": "m-test",
                        "goal": "All changes landed cleanly.",
                        "wave": 2,
                        "status": "active",
                        "updatedAt": "2026-12-21T18:05:00Z",
                        "tasks": [
                            {
                                "id": "t1",
                                "title": "Implement parser cleanup",
                                "role": "implementer",
                                "status": "landed",
                                "isolation": "worktree"
                            }
                        ]
                    }
                }"#,
            )
            .expect("json"),
        );
    app.frames(25);
    assert!(
        app.find("#mission-write-phase >> \"Direct write unlocked\"").is_some(),
        "Quiescent Navigator with all tasks landed should display Direct write unlocked badge"
    );
    // Completed shelf auto-opens once all tasks complete and supports manual collapse/expand
    assert!(
        app.find("#mission-task-t1").is_some(),
        "Completed shelf should auto-open when all tasks complete"
    );
    app.click("#mission-shelf-completed-head");
    app.frames(15);
    assert!(app.find("#mission-task-t1").is_none(), "Manual click should collapse Completed shelf");
    app.click("#mission-shelf-completed-head");
    app.frames(15);
    assert!(app.find("#mission-task-t1").is_some(), "Manual click should re-open Completed shelf");
}

fn open_navigator_settings(app: &mut TestApp) {
    app.click("#shell-sidebar >> role:button \"Local\"");
    app.frames(25);
    assert!(app.find("#settings").is_some(), "settings opened");
    app.click("#settings >> \"Navigator\"");
    app.frames(20);
    assert!(
        app.find("#settings-navigator-tabs").is_some(),
        "Settings -> Navigator overview should render:\n{}",
        app.tree()
    );
}

fn scroll_into_view(app: &mut TestApp, _scroll_anchor: &str, target: &str) {
    for _ in 0..4 {
        let b = app.bounds(target);
        if b.y >= 90. && b.y + b.height <= 740. {
            return;
        }
        let delta = if b.y > 700. {
            (b.y - 340.).max(120.)
        } else {
            -((340. - b.y).max(120.))
        };
        app.scroll("#settings", delta);
        app.frames(12);
    }
}

fn stub_calls_json(app: &TestApp) -> Vec<String> {
    let own = "::settings_stub_calls";
    app.host
        .states()
        .into_iter()
        .find(|(n, _)| n == "settings_stub_calls" || n.ends_with(own))
        .map(|(_, v)| {
            v.list()
                .iter()
                .filter_map(|item| match item {
                    zgx_script::Value::Str(s) => Some(s.to_string()),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default()
}

fn state_json(app: &TestApp, name: &str) -> serde_json::Value {
    let suffix = format!("::{name}");
    let (_, state) = app.host.states().into_iter()
        .find(|(n, _)| n == name || n.ends_with(&suffix))
        .unwrap_or_else(|| panic!("missing state {name}"));
    serde_json::from_str(&state.to_json()).unwrap()
}

fn set_json_state(app: &TestApp, name: &str, value: serde_json::Value) {
    app.host.set_state(name, zgx_script::Value::from_json(&value.to_string()).unwrap()).unwrap();
}

fn assert_navigator_clean(app: &TestApp) {
    assert_eq!(app.error(), None);
    let lint: Vec<_> = app.host.warnings().into_iter().filter(|w| w.contains("design lint")).collect();
    assert!(lint.is_empty(), "Navigator design lint warnings:\n{}", lint.join("\n"));
}

#[test]
fn navigator_displays_engine_presets_as_fleets_without_renaming_custom_presets() {
    let mut app = mount();
    let mut profile = state_json(&app, "settings_stub_navigator");
    let engine = cielon_proto::builtin_crew_presets();
    let mut presets = json!(engine);
    presets.as_array_mut().unwrap().push(json!({"id": "external", "name": "Pilot group"}));
    profile["presets"] = presets;
    set_json_state(&app, "settings_stub_navigator", profile);
    app.click("#home-kind-switch >> \"Navigator\"");
    app.frames(15);
    let display = state_json(&app, "navigator_presets");
    let saved = state_json(&app, "navigator_settings");
    for (i, name) in ["Auto Fleet", "Cross-Review Fleet", "Cloud Parallel Fleet"].iter().enumerate() {
        assert_eq!(display[i]["id"], engine[i].id);
        assert_eq!(display[i]["name"], *name);
        assert_eq!(saved["presets"][i]["name"], engine[i].name);
    }
    assert_eq!(display[3]["name"], "Pilot group");
    assert_eq!(navigator_settings_writes(&app), 0);
    assert_navigator_clean(&app);
}

#[test]
fn navigator_home_identity_customizes_name_and_resets_only_the_color() {
    let mut app = mount();
    let config = |app: &TestApp| -> serde_json::Value {
        assert!(app.host.run_command("settings_stub.navigator_config"));
        let calls = stub_calls_json(app);
        let payload = calls.last().unwrap().strip_prefix("navigator.new_config:").unwrap();
        serde_json::from_str(payload).unwrap()
    };
    app.click("#home-kind-switch >> \"Navigator\"");
    app.frames(15);
    app.click("#home-navigator-identity");
    app.frames(10);
    app.type_text("#navigator-name-input", "Polaris");
    let initial_hue = state_json(&app, "navigator_new_accent_hue");
    app.click("#navigator-color-try-another");
    app.frames(5);
    let custom = config(&app);
    assert_eq!(custom["name"], "Polaris");
    assert!(custom["accentHue"].as_u64().is_some_and(|h| h < 360), "{custom}");
    assert_ne!(custom["accentHue"], initial_hue);

    app.click("#navigator-color-reset");
    app.frames(5);
    let reset = config(&app);
    assert_eq!(reset["name"], "Polaris");
    assert!(reset.get("accentHue").is_none(), "{reset}");
    assert_navigator_clean(&app);
}

#[test]
fn navigator_home_inherits_the_profile_until_a_choice_is_made() {
    let mut app = mount();
    let config = |app: &TestApp| -> serde_json::Value {
        assert!(app.host.run_command("settings_stub.navigator_config"));
        let calls = stub_calls_json(app);
        let payload = calls.last().unwrap().strip_prefix("navigator.new_config:").unwrap();
        serde_json::from_str(payload).unwrap()
    };
    let mut profile = state_json(&app, "settings_stub_navigator");
    profile["defaultCrewPresetId"] = json!("cross-review");
    profile["defaultAvatar"] = json!("navigator_agent_01_glacier_blue");
    set_json_state(&app, "settings_stub_navigator", profile);

    // No settings reply yet. Omitting these fields lets the engine apply its defaults.
    assert_eq!(state_json(&app, "navigator_loaded"), false);
    let cold = config(&app);
    assert!(cold.get("crewPresetId").is_none() && cold.get("avatar").is_none(), "{cold}");

    app.click("#home-kind-switch >> \"Navigator\"");
    app.frames(15);
    assert_eq!(config(&app)["crewPresetId"], "cross-review");
    assert_eq!(state_json(&app, "navigator_new_avatar"), "navigator_agent_01_glacier_blue");
    assert!(
        app.find("#home-navigator-controls >> \"Icon: Glacier Blue\"").is_none(),
        "Duplicate Icon button was removed from #home-navigator-controls"
    );
    app.click("#home-navigator-logo");
    app.frames(10);
    app.click("#home-avatar-picker >> role:radio \"Random (default)\"");
    app.frames(10);
    for _ in 0..2 {
        let choice = config(&app);
        assert!(choice["avatar"].as_str().unwrap().starts_with("navigator_agent_"), "{choice}");
        assert_eq!(state_json(&app, "navigator_new_avatar"), "random");
    }
    set_json_state(&app, "navigator_new_crew", json!(""));
    set_json_state(&app, "navigator_new_avatar", json!(""));
    let unset = config(&app);
    assert_eq!(unset["crewPresetId"], "cross-review");
    assert!(unset.get("avatar").is_none());
    assert_navigator_clean(&app);
}

#[test]
fn navigator_random_home_avatar_varies_matches_new_chat_and_hashes_all_identities() {
    let mut app = mount();
    let config = |app: &TestApp| -> serde_json::Value {
        assert!(app.host.run_command("settings_stub.navigator_config"));
        let calls = stub_calls_json(app);
        let payload = calls.last().unwrap().strip_prefix("navigator.new_config:").unwrap();
        serde_json::from_str(payload).unwrap()
    };

    // With defaultAvatar = None (Random), entering Navigator Home picks a random Captain,
    // uses that Captain for the new chat, and rolls fresh distinct Captains across chats.
    app.click("#home-kind-switch >> \"Navigator\"");
    app.frames(15);
    assert_eq!(state_json(&app, "navigator_new_avatar"), "");
    let shown_first = state_json(&app, "navigator_random_avatar").as_str().unwrap().to_string();
    assert!(shown_first.starts_with("navigator_agent_"), "{shown_first}");
    let first_cfg = config(&app);
    assert_eq!(
        first_cfg["avatar"].as_str(),
        Some(shown_first.as_str()),
        "new Navigator chat should use the random Captain shown on Home"
    );

    // Consecutive new chats roll distinct random Captains and do not stick to Cyber Charcoal.
    let mut seen = std::collections::HashSet::from([shown_first.clone()]);
    let mut prev = shown_first;
    for _ in 0..8 {
        let next = config(&app)["avatar"].as_str().unwrap().to_string();
        assert!(next.starts_with("navigator_agent_"), "{next}");
        assert_ne!(next, prev, "consecutive random Navigator chats should not repeat the same Captain");
        seen.insert(next.clone());
        prev = next;
    }
    assert!(seen.len() >= 4, "expected varied random Captains, got {seen:?}");
    assert!(
        seen.iter().any(|id| id != "navigator_agent_09_cyber_charcoal"),
        "random Navigator must not always default to Cyber Charcoal"
    );

    // Pinning Cyber Charcoal and switching back to Random immediately rolls away from Cyber Charcoal.
    app.click("#home-navigator-logo");
    app.frames(10);
    app.click("#home-avatar-picker >> role:radio \"Cyber Charcoal\"");
    app.frames(10);
    assert_eq!(state_json(&app, "navigator_new_avatar"), "navigator_agent_09_cyber_charcoal");
    app.click("#home-navigator-logo");
    app.frames(10);
    app.click("#home-avatar-picker >> role:radio \"Random (default)\"");
    app.frames(10);
    assert_eq!(state_json(&app, "navigator_new_avatar"), "random");
    let after_random = state_json(&app, "navigator_random_avatar").as_str().unwrap().to_string();
    assert_ne!(
        after_random, "navigator_agent_09_cyber_charcoal",
        "selecting Random must roll away from the previously pinned Cyber Charcoal"
    );

    // Re-entering Navigator mode from Chat rolls a fresh random Captain.
    app.click("#home-kind-switch >> \"Chat\"");
    app.frames(10);
    app.click("#home-kind-switch >> \"Navigator\"");
    app.frames(15);
    let after_reenter = state_json(&app, "navigator_random_avatar").as_str().unwrap().to_string();
    assert_ne!(after_reenter, after_random, "returning to Navigator Home should roll a fresh Captain");

    // Fallback FNV-1a hashing in Luau must distribute across all 16 avatars (not collapse via float64 overflow).
    assert!(app.host.run_command("settings_stub.navigator_avatar_distribution"));
    let calls = stub_calls_json(&app);
    let dist_payload = calls.last().unwrap().strip_prefix("navigator.avatar_distribution:").unwrap();
    let dist: serde_json::Map<String, serde_json::Value> = serde_json::from_str(dist_payload).unwrap();
    assert_eq!(dist.len(), 16, "fallback hash should reach all 16 Navigator avatars: {dist:?}");
    assert_navigator_clean(&app);
}

#[test]
fn navigator_home_remount_from_session_rolls_a_new_random_captain() {
    let mut app = mount();
    app.click("#home-kind-switch >> \"Navigator\"");
    app.frames(15);
    assert_eq!(state_json(&app, "navigator_new_avatar"), "");
    let first = state_json(&app, "navigator_random_avatar").as_str().unwrap().to_string();
    assert!(first.starts_with("navigator_agent_"), "{first}");

    // Unrelated reactive updates while staying on Navigator Home must NOT re-roll the Captain.
    app.ui.scene.borrow_mut().resize(1120., 760.);
    app.frames(10);
    app.ui.scene.borrow_mut().resize(W, H);
    app.frames(10);
    app.click("#home-navigator-controls >> role:button \"Fleet preset\"");
    app.frames(12);
    app.click("role:listbox >> \"Cross-Review Fleet\"");
    app.frames(15);
    app.click("#home-navigator-options");
    app.frames(12);
    app.keys("Escape");
    app.frames(12);
    assert_eq!(
        state_json(&app, "navigator_random_avatar").as_str(),
        Some(first.as_str()),
        "staying on Navigator Home must not re-roll on unrelated reactive updates"
    );

    // Home -> Session -> Home via Cmd+N (shell.new_chat) unmounts and remounts Home and rolls a fresh Captain.
    app.click("#shell-sidebar >> role:button \"Fix the build\"");
    app.frames(15);
    assert!(app.find("#chat-home").is_none(), "Home should unmount while viewing a session");
    assert!(app.host.run_command("shell.new_chat"));
    app.frames(15);
    assert!(app.find("#chat-home").is_some(), "Home should remount on shell.new_chat");
    assert!(app.shown("#home-navigator-hero"));
    let second = state_json(&app, "navigator_random_avatar").as_str().unwrap().to_string();
    assert!(second.starts_with("navigator_agent_"), "{second}");
    assert_ne!(
        second, first,
        "returning to Navigator Home from a session via Cmd+N must roll a distinct random Captain"
    );

    // Home -> Session -> Home via sidebar + New chat also rolls a fresh Captain.
    app.click("#shell-sidebar >> role:button \"Write the docs\"");
    app.frames(15);
    assert!(app.find("#chat-home").is_none());
    app.click("#shell-sidebar >> role:button \"New chat\"");
    app.frames(15);
    assert!(app.find("#chat-home").is_some());
    let third = state_json(&app, "navigator_random_avatar").as_str().unwrap().to_string();
    assert!(third.starts_with("navigator_agent_"), "{third}");
    assert_ne!(
        third, second,
        "returning to Navigator Home from a session via + New chat must roll a distinct random Captain"
    );

    // Pinned avatars must stay pinned across Home -> Session -> Home remounts.
    app.click("#home-navigator-logo");
    app.frames(10);
    app.click("#home-avatar-picker >> role:radio \"Glacier Blue\"");
    app.frames(12);
    assert_eq!(state_json(&app, "navigator_new_avatar"), "navigator_agent_01_glacier_blue");
    app.click("#shell-sidebar >> role:button \"Fix the build\"");
    app.frames(15);
    assert!(app.host.run_command("shell.new_chat"));
    app.frames(15);
    assert_eq!(state_json(&app, "navigator_new_avatar"), "navigator_agent_01_glacier_blue");
    assert!(app.find("#home-captain-badge >> #home-badge-navigator_agent_01_glacier_blue").is_some());
    assert_navigator_clean(&app);
}

#[test]
fn navigator_new_navigator_button_from_session_rolls_a_new_random_captain() {
    // 1. Default shell sidebar + New Navigator button from a session
    let mut app = mount();
    assert!(app.host.run_command("navigator_chats"));
    app.frames(25);
    app.click("#home-kind-switch >> \"Navigator\"");
    app.frames(15);
    let first = state_json(&app, "navigator_random_avatar").as_str().unwrap().to_string();
    assert!(first.starts_with("navigator_agent_"), "{first}");

    app.click("#shell-sidebar >> role:button \"Refactor auth\"");
    app.frames(15);
    assert!(app.find("#chat-home").is_none());
    app.hover("#shell-sidebar >> role:button \"Navigators\"");
    app.frames(20);
    app.click("#shell-sidebar >> role:button \"New Navigator\"");
    app.frames(20);
    assert_eq!(state_json(&app, "navigator_new_kind"), "navigator");
    assert!(app.find("#chat-home").is_some());
    let second = state_json(&app, "navigator_random_avatar").as_str().unwrap().to_string();
    assert!(second.starts_with("navigator_agent_"), "{second}");
    assert_ne!(
        second, first,
        "clicking + New Navigator from a session must roll a distinct random Captain"
    );

    // Also when returning from a session while new_kind was standard (Chat)
    app.click("#home-kind-switch >> \"Chat\"");
    app.frames(10);
    app.click("#shell-sidebar >> role:button \"Fix the build\"");
    app.frames(15);
    assert!(app.find("#chat-home").is_none());
    app.hover("#shell-sidebar >> role:button \"Navigators\"");
    app.frames(20);
    app.click("#shell-sidebar >> role:button \"New Navigator\"");
    app.frames(20);
    assert_eq!(state_json(&app, "navigator_new_kind"), "navigator");
    let third = state_json(&app, "navigator_random_avatar").as_str().unwrap().to_string();
    assert!(third.starts_with("navigator_agent_"), "{third}");
    assert_ne!(
        third, second,
        "clicking + New Navigator from a session after Chat mode must roll a distinct random Captain"
    );
    assert_navigator_clean(&app);

    // 2. Cielon Horizon Constellation Rail + New Navigator button from a session
    use crate::plugins::live;
    let ui = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui");
    let root = tempfile::tempdir().expect("tempdir");
    let templates = root.path().join("templates");
    live::sync_zeron(&ui, &templates).expect("sync_zeron");
    live::compose(&templates, "cielon-horizon", &Default::default(), false).expect("compose cielon-horizon");
    let live_dir = templates.join(live::LIVE);
    for entry in std::fs::read_dir(&ui).expect("read ui dir").flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(".luau") && !live_dir.join(&name).exists() {
            std::fs::copy(entry.path(), live_dir.join(&name)).expect("copy fixture");
        }
    }
    let fixture = live_dir.join("shell_fixture.luau");
    let mut horizon = TestApp::new(|runtime| {
        crate::plugins::lend_design_system(ScriptHost::new(runtime, fixture.clone()), &fixture)
    });
    horizon.ui.scene.borrow_mut().resize(1240., 820.);
    horizon.frames(30);
    horizon.click("#home-kind-switch >> \"Navigator\"");
    horizon.frames(15);
    let h1 = state_json(&horizon, "navigator_random_avatar").as_str().unwrap().to_string();
    assert!(horizon.host.run_command("shell.session_1"));
    horizon.frames(20);
    assert!(horizon.find("#chat-home").is_none());
    horizon.host.set_state("horizon_sidebar_mode", "rail".into()).unwrap();
    horizon.frames(15);
    horizon.click("#constellation-new-navigator");
    horizon.frames(20);
    assert_eq!(state_json(&horizon, "navigator_new_kind"), "navigator");
    assert!(horizon.find("#chat-home").is_some());
    let h2 = state_json(&horizon, "navigator_random_avatar").as_str().unwrap().to_string();
    assert_ne!(
        h2, h1,
        "Constellation Rail + New Navigator from a session must roll a distinct random Captain"
    );
    assert_navigator_clean(&horizon);
}

#[test]
fn navigator_consecutive_home_chats_match_displayed_captain_departure_and_create_payload() {
    use crate::plugins::live;
    use std::sync::{Arc, Mutex};

    let ui = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui");
    let root = tempfile::tempdir().expect("tempdir");
    let templates = root.path().join("templates");
    live::sync_zeron(&ui, &templates).expect("sync_zeron");

    for template in ["default", "zeron-v2"] {
        let path = if template == "default" {
            ui.join("shell_fixture.luau")
        } else {
            live::compose(&templates, template, &Default::default(), false).expect("compose template");
            let live_dir = templates.join(live::LIVE);
            for entry in std::fs::read_dir(&ui).expect("read ui dir").flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.ends_with(".luau") && !live_dir.join(&name).exists() {
                    std::fs::copy(entry.path(), live_dir.join(&name)).expect("copy fixture");
                }
            }
            live_dir.join("shell_fixture.luau")
        };

        let created: Arc<Mutex<Vec<serde_json::Value>>> = Arc::new(Mutex::new(Vec::new()));
        let created_cb = Arc::clone(&created);
        let mut app = TestApp::new(|runtime| {
            let host = crate::plugins::lend_design_system(ScriptHost::new(runtime, path.clone()), &path);
            let created_inner = Arc::clone(&created_cb);
            host.async_action("sessions.create", move |args| {
                let created_task = Arc::clone(&created_inner);
                let payload: serde_json::Value = serde_json::from_str(&args.to_json()).unwrap();
                async move {
                    let mut list = created_task.lock().unwrap();
                    let next_id = if list.is_empty() { "a1" } else { "a2" };
                    list.push(payload);
                    Ok(zgx_script::Value::Str(next_id.into()))
                }
            });
            host
        });
        app.ui.scene.borrow_mut().resize(W, H);
        app.frames(30);
        set_json_state(&app, "motion_reduce", json!(false));

        // 1. First Navigator chat from Home
        app.click("#home-kind-switch >> \"Navigator\"");
        app.frames(20);
        let shown_1 = state_json(&app, "navigator_random_avatar").as_str().unwrap().to_string();
        assert!(shown_1.starts_with("navigator_agent_"), "{template}: {shown_1}");
        assert!(
            app.find(&format!("#home-captain-badge >> #home-badge-{shown_1}")).is_some(),
            "{template}: Home badge must show first random Captain {shown_1}"
        );
        app.type_text("role:textbox \"Message\"", "First mission");
        app.frames(25);
        app.keys("Enter");
        app.frames(5);
        assert!(
            app.find(&format!("#home-departure >> #home-badge-{shown_1}")).is_some(),
            "{template}: departure animation must match first displayed Captain {shown_1}"
        );
        app.frames(55);
        assert!(app.find("#chat-home").is_none(), "{template}: first created chat should open session");

        // 2. Return to Home via Cmd+N and create a second consecutive Navigator chat
        assert!(app.host.run_command("shell.new_chat"));
        app.frames(20);
        assert!(app.find("#chat-home").is_some(), "{template}: Home should remount");
        let shown_2 = state_json(&app, "navigator_random_avatar").as_str().unwrap().to_string();
        assert!(shown_2.starts_with("navigator_agent_"), "{template}: {shown_2}");
        assert_ne!(
            shown_2, shown_1,
            "{template}: returning to Home after creating a Navigator chat must roll a distinct Captain"
        );
        assert!(
            app.find(&format!("#home-captain-badge >> #home-badge-{shown_2}")).is_some(),
            "{template}: Home badge must show second random Captain {shown_2}"
        );
        app.type_text("role:textbox \"Message\"", "Second mission");
        app.frames(25);
        app.keys("Enter");
        app.frames(5);
        assert!(
            app.find(&format!("#home-departure >> #home-badge-{shown_2}")).is_some(),
            "{template}: departure animation must match second displayed Captain {shown_2}"
        );
        app.frames(55);

        let payloads = created.lock().unwrap();
        assert_eq!(payloads.len(), 2, "{template}: expected 2 sessions.create calls, got {payloads:?}");
        assert_eq!(payloads[0]["kind"], "navigator", "{template}: {payloads:?}");
        assert_eq!(
            payloads[0]["navigator"]["avatar"].as_str(),
            Some(shown_1.as_str()),
            "{template}: first created chat must use first Home Captain"
        );
        assert_eq!(payloads[1]["kind"], "navigator", "{template}: {payloads:?}");
        assert_eq!(
            payloads[1]["navigator"]["avatar"].as_str(),
            Some(shown_2.as_str()),
            "{template}: second created chat must use second Home Captain"
        );
        assert_ne!(
            payloads[0]["navigator"]["avatar"],
            payloads[1]["navigator"]["avatar"],
            "{template}: consecutive Navigator chats must use distinct Captains"
        );
        assert_navigator_clean(&app);
    }
}

#[test]
fn navigator_revisits_refresh_presets_and_connections_without_replacing_a_dirty_draft() {
    const GENERAL: &str = "#settings-nav >> role:tab \"General\"";
    const NAVIGATOR: &str = "#settings-nav >> role:tab \"Navigator\"";
    const NAME: &str = "#navigator-crew-editor >> role:textbox \"Fleet name\"";
    let mut app = mount();
    open_navigator_settings(&mut app);
    app.click(GENERAL);
    app.frames(15);
    let mut profile = state_json(&app, "settings_stub_navigator");
    profile["presets"] = json!([{"id": "external", "name": "External fleet", "roles": []}]);
    set_json_state(&app, "settings_stub_navigator", profile.clone());
    set_json_state(&app, "settings_stub_navigator_harnesses", json!([
        {"harness": "cursor", "displayName": "New connection", "connected": true}
    ]));
    app.click(NAVIGATOR);
    app.frames(20);
    assert!(app.find("#settings >> \"External fleet\"").is_some());
    let configure = "#settings >> role:button \"Configure\"[4]";
    scroll_into_view(&mut app, "#settings-navigator-tabs", configure);
    app.click(configure);
    app.frames(20);
    assert_eq!(app.text(NAME), "External fleet");
    assert!(app.find("#navigator-crew-editor >> role:checkbox \"New connection\"").is_some());
    app.fill(NAME, "Local draft");
    app.frames(10);

    // The sidebar routes a dirty editor back through Navigator and asks whether to discard.
    profile["presets"] = json!([
        {"id": "external", "name": "External rename", "roles": []},
        {"id": "second", "name": "Other window", "roles": []}
    ]);
    set_json_state(&app, "settings_stub_navigator", profile);
    app.click(GENERAL);
    app.frames(25);
    app.click("role:dialog \"Discard unsaved changes?\" >> \"Keep editing\"");
    app.frames(20);
    assert_eq!(state_json(&app, "navigator_settings")["presets"][0]["name"], "External rename");
    assert_eq!(app.text(NAME), "Local draft");
    let save = "#navigator-crew-editor >> \"Save Fleet\"";
    scroll_into_view(&mut app, "#navigator-crew-editor", save);
    app.click(save);
    app.frames(20);
    let saved = state_json(&app, "settings_stub_navigator");
    assert_eq!(saved["presets"][0]["name"], "Local draft");
    assert_eq!(saved["presets"][1]["name"], "Other window");
    assert_navigator_clean(&app);
}

#[test]
fn navigator_revisit_ignores_late_settings_and_harness_replies() {
    let mut app = mount();
    open_navigator_settings(&mut app);
    let revisit = |app: &mut TestApp| {
        app.click("#settings-nav >> role:tab \"General\"");
        app.frames(15);
        app.click("#settings-nav >> role:tab \"Navigator\"");
        app.frames(20);
    };
    set_json_state(&app, "settings_stub_hold_navigator_reads", json!(true));
    revisit(&mut app);
    let choice = "#settings >> role:button \"Choose default fleet\"";
    let button = app.target(choice).unwrap();
    assert!(app.ui.semantics.borrow().get(button).unwrap().disabled, "cannot save a stale snapshot");

    let mut profile = state_json(&app, "settings_stub_navigator");
    profile["presets"] = json!([{"id": "latest", "name": "Latest fleet"}]);
    set_json_state(&app, "settings_stub_navigator", profile);
    set_json_state(&app, "settings_stub_navigator_harnesses", json!([{"harness": "cursor", "connected": true}]));
    set_json_state(&app, "settings_stub_hold_navigator_reads", json!(false));
    revisit(&mut app);
    let button = app.target(choice).unwrap();
    assert!(!app.ui.semantics.borrow().get(button).unwrap().disabled);
    assert!(app.host.run_command("settings_stub.release_mutations_ok"));
    app.frames(15);
    assert!(app.find("#settings >> \"Latest fleet\"").is_some());
    assert_eq!(state_json(&app, "navigator_crew")["harnesses"][0]["harness"], "cursor");
    assert_navigator_clean(&app);
}

#[test]
fn navigator_keeps_a_dirty_draft_if_another_window_removes_the_preset() {
    let mut app = mount();
    let original = state_json(&app, "settings_stub_navigator");
    let mut profile = original.clone();
    profile["presets"] = json!([{"id": "external", "name": "External fleet"}]);
    set_json_state(&app, "settings_stub_navigator", profile);
    open_navigator_settings(&mut app);
    let configure = "#settings >> role:button \"Configure\"[4]";
    scroll_into_view(&mut app, "#settings-navigator-tabs", configure);
    app.click(configure);
    app.frames(20);
    let name = "#navigator-crew-editor >> role:textbox \"Fleet name\"";
    app.fill(name, "Keep my edits");
    set_json_state(&app, "settings_stub_navigator", original);
    app.click("#settings-nav >> role:tab \"General\"");
    app.frames(25);
    app.click("role:dialog \"Discard unsaved changes?\" >> \"Keep editing\"");
    app.frames(20);
    assert!(app.find("#navigator-crew-editor >> \"Fleet removed in another window\"").is_some());
    assert_eq!(app.text(name), "Keep my edits");
    let save = "#navigator-crew-editor >> \"Save Fleet\"";
    scroll_into_view(&mut app, "#navigator-crew-editor", save);
    app.click(save);
    app.frames(20);
    assert_eq!(state_json(&app, "settings_stub_navigator")["presets"][0]["name"], "Keep my edits");
    assert_navigator_clean(&app);
}

#[test]
fn navigator_revisit_does_not_race_an_outstanding_save() {
    let mut app = mount();
    open_navigator_settings(&mut app);
    assert!(app.host.run_command("settings_stub.hold_mutations"));
    app.click("#settings >> role:button \"Choose default fleet\"");
    app.frames(10);
    app.click("role:menuitem \"Cross-Review Fleet\"");
    app.frames(10);
    assert_eq!(state_json(&app, "navigator_saving"), true);
    let reads = |app: &TestApp| stub_calls_json(app).iter()
        .filter(|c| matches!(c.as_str(), "settings.engine:GetNavigatorSettings" | "settings.engine:ListCrew"))
        .count();
    let before = reads(&app);
    assert!(before >= 2);
    app.click("#settings-nav >> role:tab \"General\"");
    app.frames(15);
    app.click("#settings-nav >> role:tab \"Navigator\"");
    app.frames(20);
    assert_eq!(reads(&app), before);
    assert!(app.host.run_command("settings_stub.release_mutations_ok"));
    app.frames(15);
    assert_eq!(state_json(&app, "navigator_saving"), false);
    assert_eq!(state_json(&app, "navigator_settings")["defaultCrewPresetId"], "cross-review");
    assert_navigator_clean(&app);
}

fn choose_crew_option(app: &mut TestApp, selector: &str, value: &str) {
    scroll_into_view(app, "#navigator-crew-editor", selector);
    app.click(selector);
    app.frames(10);
    app.click(&format!("role:menuitem \"{value}\""));
    app.frames(12);
}

fn save_crew(app: &mut TestApp) {
    let save = "#navigator-crew-editor >> \"Save Fleet\"";
    scroll_into_view(app, "#navigator-crew-editor", save);
    app.click(save);
    app.frames(20);
}

fn navigator_settings_writes(app: &TestApp) -> usize {
    stub_calls_json(app)
        .iter()
        .filter(|call| *call == "settings.engine:SetNavigatorSettings")
        .count()
}

#[test]
fn navigator_crew_isolation_guides_primary_and_fallback_destinations() {
    const ROLE: &str = "#crew-role-implementer";
    const ISOLATION: &str = "#crew-role-implementer >> role:button \"Isolation\"";
    const PRIMARY: &str = "#crew-role-implementer >> role:button \"Destination\"[1]";
    const FALLBACK: &str = "#crew-role-implementer >> role:button \"Destination\"[2]";
    let mut app = mount();
    assert!(app.host.run_command("fixture.box_online"));
    open_navigator_settings(&mut app);
    app.click("#settings >> role:button \"Configure\"[1]");
    app.frames(20);
    choose_crew_option(&mut app, ISOLATION, "Cloud sandbox");
    for label in ["+ Pin harness & model", "+ Add fallback"] {
        let button = format!("{ROLE} >> \"{label}\"");
        scroll_into_view(&mut app, ROLE, &button);
        app.click(&button);
        app.frames(12);
    }
    assert_eq!(app.text(PRIMARY), "Cloud");
    assert_eq!(app.text(FALLBACK), "Cloud");
    let cloud_warning = "#crew-role-implementer >> \"Set #2 to Cloud for Cloud sandbox isolation.\"";
    choose_crew_option(&mut app, FALLBACK, "Local host");
    assert!(app.find(cloud_warning).is_some());
    save_crew(&mut app);
    assert_eq!(navigator_settings_writes(&app), 0);
    let error = "#navigator-crew-editor >> \"Check the implementer role. Set #2 to Cloud for Cloud sandbox isolation.\"";
    assert!(app.find(error).is_some());
    choose_crew_option(&mut app, FALLBACK, "Cloud");
    assert!(app.find(cloud_warning).is_none());

    choose_crew_option(&mut app, ISOLATION, "Remote");
    choose_crew_option(&mut app, PRIMARY, "Local host");
    choose_crew_option(&mut app, FALLBACK, "devbox");
    let remote_warning = "#crew-role-implementer >> \"Set #1 to another computer for Remote isolation.\"";
    assert!(app.find(remote_warning).is_some());
    choose_crew_option(&mut app, PRIMARY, "devbox");
    assert!(app.find(remote_warning).is_none());
    save_crew(&mut app);
    assert_eq!(navigator_settings_writes(&app), 1);
    let profile = state_json(&app, "settings_stub_navigator");
    let role = &profile["presets"][0]["roles"][0];
    assert_eq!(role["defaultIsolation"], "remote");
    assert_eq!(role["preferred"].as_array().unwrap().len(), 2);
    for entry in role["preferred"].as_array().unwrap() {
        assert_eq!(entry["target"], json!({"kind": "device", "deviceId": "box"}));
    }
    assert_navigator_clean(&app);
}

#[test]
fn navigator_crew_save_rejects_this_device_until_remote_isolation_targets_another_computer() {
    const ROLE: &str = "#crew-role-implementer";
    const PRIMARY: &str = "#crew-role-implementer >> role:button \"Destination\"[1]";
    let mut app = mount();
    // The local MacBook and offline devbox both precede the connected Mac Studio.
    assert!(app.host.run_command("fixture.more_devices"));
    open_navigator_settings(&mut app);
    app.click("#settings >> role:button \"Configure\"[1]");
    app.frames(20);
    choose_crew_option(&mut app, "#navigator-crew-editor >> role:button \"Default Execution Target\"", "MacBook Pro");
    choose_crew_option(&mut app, "#crew-role-implementer >> role:button \"Isolation\"", "Remote");
    let inherited = "#crew-role-implementer >> \"Remote isolation requires another computer. Change the fleet default or pin a target.\"";
    assert!(app.find(inherited).is_some(), "the fleet default is this computer");
    save_crew(&mut app);
    assert_eq!(navigator_settings_writes(&app), 0);
    assert!(app.find("#navigator-crew-editor >> \"Fleet not saved\"").is_some());

    let pin = "#crew-role-implementer >> \"+ Pin harness & model\"";
    scroll_into_view(&mut app, ROLE, pin);
    app.click(pin);
    app.frames(12);
    assert_eq!(app.text(PRIMARY), "Mac Studio");
    assert!(app.find(inherited).is_none());
    let warning = "#crew-role-implementer >> \"Set #1 to another computer for Remote isolation.\"";
    choose_crew_option(&mut app, PRIMARY, "MacBook Pro");
    assert!(app.find(warning).is_some(), "a local device ID cannot satisfy Remote isolation");
    let collapse = "#crew-role-implementer >> role:button \"Collapse implementer\"";
    scroll_into_view(&mut app, ROLE, collapse);
    app.click(collapse);
    app.frames(12);
    assert!(app.find(PRIMARY).is_none());
    save_crew(&mut app);
    assert_eq!(navigator_settings_writes(&app), 0);
    assert!(app.find("#navigator-crew-editor").is_some());
    let error = "#navigator-crew-editor >> \"Check the implementer role. Set #1 to another computer for Remote isolation.\"";
    assert!(app.find(error).is_some());
    assert_eq!(app.text(PRIMARY), "MacBook Pro", "Save should reopen the invalid role");
    let bounds = app.bounds(warning);
    assert!(bounds.y >= 0. && bounds.y + bounds.height <= H, "warning should be visible: {bounds:?}");

    choose_crew_option(&mut app, PRIMARY, "Mac Studio");
    assert!(app.find(warning).is_none());
    assert!(app.find(error).is_none());
    save_crew(&mut app);
    assert_eq!(navigator_settings_writes(&app), 1);
    assert!(app.find("#navigator-crew-editor").is_none());
    let profile = state_json(&app, "settings_stub_navigator");
    let role = &profile["presets"][0]["roles"][0];
    assert_eq!(role["defaultIsolation"], "remote");
    assert_eq!(role["preferred"][0]["target"], json!({"kind": "device", "deviceId": "studio"}));
    assert_navigator_clean(&app);
}

#[test]
fn navigator_crew_save_skips_disabled_roles_with_invalid_isolation() {
    let mut app = mount();
    // Even an unchanged preset can have a collapsed role inheriting the local host.
    let mut profile = state_json(&app, "settings_stub_navigator");
    profile["presets"] = json!([{
        "id": "auto-crew", "name": "Auto Fleet", "defaultTarget": {"kind": "sameHost"},
        "roles": [{"role": "implementer"}, {"role": "scout", "defaultIsolation": "remote"}]
    }]);
    set_json_state(&app, "settings_stub_navigator", profile);
    open_navigator_settings(&mut app);
    app.click("#settings >> role:button \"Configure\"[1]");
    app.frames(20);
    let isolation = "#crew-role-scout >> role:button \"Isolation\"";
    assert!(app.find(isolation).is_none());
    save_crew(&mut app);
    assert_eq!(navigator_settings_writes(&app), 0, "Local host cannot satisfy Remote isolation");
    assert_eq!(app.text(isolation), "Remote");
    let toggle = "#crew-role-scout >> role:switch \"Enable scout\"";
    scroll_into_view(&mut app, "#navigator-crew-editor", toggle);
    app.click(toggle);
    app.frames(12);
    assert!(app.find("#navigator-crew-editor >> \"Fleet not saved\"").is_none());
    save_crew(&mut app);
    assert_eq!(navigator_settings_writes(&app), 1);
    assert!(app.find("#navigator-crew-editor").is_none());
    assert_eq!(state_json(&app, "settings_stub_navigator")["presets"][0]["roles"][1]["enabled"], false);
    assert_navigator_clean(&app);
}

fn show_mission(app: &mut TestApp, navigator: serde_json::Value, mission: serde_json::Value) {
    set_json_state(app, "chat.session", json!({
        "id": "a1", "title": "Fix the build", "state": "idle", "kind": "navigator",
        "navigator": navigator, "mission": mission
    }));
    app.frames(40);
}

#[test]
fn navigator_mission_board_clips_and_scrolls_tasks_between_fixed_header_and_footer() {
    let mut app = mount();
    app.click("#shell-sidebar >> role:button \"Fix the build\"");
    app.frames(15);
    let tasks: Vec<_> = (1..=25)
        .map(|i| json!({
            "id": format!("t{i}"), "title": format!("Task {i}"), "role": "implementer",
            "status": "landed", "workerChatId": format!("w{i}")
        }))
        .collect();
    let mut session = json!({
        "id": "a1", "title": "Fix the build", "state": "idle", "kind": "navigator",
        "navigator": {}, "api_usage": { "total_usd": 89.29 },
        "mission": { "status": "active", "goal": "Fix the build", "tasks": tasks }
    });
    set_json_state(&app, "chat.session", session.clone());
    app.frames(40);

    for width in [280., 360.] {
        set_json_state(&app, "shell_panel_right_now", json!(width));
        app.frames(45);
        let pane = app.bounds("#shell-files");
        let panel = app.bounds("#mission-board-tab");
        let header = app.bounds("#mission-board-header");
        let view = app.bounds("#mission-board-scroll");
        let footer = app.bounds("#mission-board-footer");
        assert_eq!(pane.width, width);
        assert_eq!(pane.intersection(panel), Some(panel));
        assert!(view.height > 0. && footer.height > 0.);
        assert_eq!(panel.intersection(view), Some(view));
        assert_eq!(panel.intersection(footer), Some(footer));
        assert!(
            header.y + header.height <= view.y && view.y + view.height <= footer.y,
            "header {header:?}, viewport {view:?} and footer {footer:?} must not overlap"
        );
        assert_eq!(app.text("#mission-board-footer"), "$89.29 · 0 active · 25 tasks");

        let scroll = app.target("#mission-board-scroll").unwrap();
        let wheel = |app: &mut TestApp, dy| {
            zgx_script::driver::wheel(&mut app.ui, scroll, 0., dy, Some(false));
            app.frames(30);
        };
        let check_rows = |app: &mut TestApp| {
            assert_eq!(app.bounds("#mission-board-header"), header);
            assert_eq!(app.bounds("#mission-board-scroll"), view);
            assert_eq!(app.bounds("#mission-board-footer"), footer);
            let (_, split) = zgx_script::driver::reach(&app.ui, &app.handle, "#mission-board-footer >> role:button")
                .expect("Open fleet in Split must be clickable");
            assert_eq!(footer.intersection(split), Some(split));
            for i in 1..=25 {
                let row = app.target(&format!("#mission-task-t{i}")).unwrap();
                let scene = app.ui.scene.borrow();
                let bounds = scene.bounds(row);
                assert_eq!(
                    scene.visible_bounds(row),
                    bounds.intersection(view),
                    "task {i} at {bounds:?} must be clipped to {view:?}"
                );
            }
        };

        check_rows(&mut app);
        let first = app.bounds("#mission-task-t1");
        assert_eq!(first.intersection(view), Some(first));
        let distance = app.bounds("#mission-task-t25").y - view.y;
        assert!(distance > view.height);
        wheel(&mut app, distance);
        check_rows(&mut app);
        let last = app.bounds("#mission-task-t25");
        assert_eq!(last.intersection(view), Some(last));
        assert!(!app.bounds("#mission-task-t1").intersects(view));

        // A live update to the same mission keeps the reader at the last task.
        let title = format!("Verify layout at {width}px");
        session["mission"]["tasks"][24]["title"] = json!(title);
        set_json_state(&app, "chat.session", session.clone());
        app.frames(20);
        assert_eq!(app.text("#mission-task-t25"), title);
        assert_eq!(app.bounds("#mission-task-t25"), last);
        wheel(&mut app, -distance);
        check_rows(&mut app);
        assert_eq!(app.bounds("#mission-task-t1"), first);
    }
    assert_navigator_clean(&app);
}

#[test]
fn navigator_mission_avatar_grid_fits_narrow_panels() {
    let mut app = mount();
    app.click("#shell-sidebar >> role:button \"Fix the build\"");
    app.frames(15);
    show_mission(&mut app, json!({}), json!({"status": "active", "tasks": []}));

    for width in [360_f32, 280.] {
        // Set the rendered pane directly so the shell's usual resize minimum cannot mask overflow.
        app.host.set_state("shell_panel_right_now", zgx_script::Value::Num(width.into())).unwrap();
        app.frames(45);
        assert_eq!(app.bounds("#shell-files").width, width);
        let panel = app.bounds("#mission-board-tab");
        assert!((width - 2.0..=width).contains(&panel.width), "board inside the pane border: {panel:?}");
        app.click("#mission-navigator-logo");
        app.frames(20);
        let popover = app.bounds("#mission-avatar-popover");
        assert!(
            popover.x > panel.x && popover.x + popover.width < panel.x + panel.width,
            "popover {popover:?} must fit inside panel {panel:?}"
        );
        let inside = |b: Rect| {
            assert!(
                b.x > popover.x && b.x + b.width < popover.x + popover.width
                    && b.y > popover.y && b.y + b.height < popover.y + popover.height,
                "{b:?} must be strictly inside {popover:?} at {width} points"
            );
        };
        inside(app.bounds("#mission-avatar-popover >> role:radiogroup"));
        let radios = zgx_script::driver::parse("#mission-avatar-popover >> role:radio").unwrap();
        let cells = zgx_script::driver::find_all(&app.ui, &app.handle, &radios).unwrap();
        assert_eq!(cells.len(), 16);
        let mut bounds: Vec<Rect> = Vec::new();
        for (i, cell) in cells.into_iter().enumerate() {
            let b = app.ui.scene.borrow().bounds(cell);
            assert!(b.width >= 30. && b.height >= 30., "avatar {i} collapsed: {b:?}");
            inside(b);
            if i % 4 > 0 {
                let left = bounds[i - 1];
                assert!(b.y == left.y && b.x > left.x + left.width, "avatars overlap: {left:?}, {b:?}");
            }
            if i >= 4 {
                let above = bounds[i - 4];
                assert!(b.x == above.x && b.y > above.y + above.height, "avatars overlap: {above:?}, {b:?}");
            }
            bounds.push(b);
        }
        app.click("#mission-avatar-popover >> role:radio \"Matrix Green\"");
        app.frames(15);
        assert!(stub_calls_json(&app).last().unwrap().contains("navigator_agent_16_matrix_green"));
    }
    assert_navigator_clean(&app);
}

#[test]
fn navigator_mission_reviewer_only_task_opens_its_side_chat() {
    let mut app = mount();
    app.click("#shell-sidebar >> role:button \"Fix the build\"");
    app.frames(15);
    show_mission(&mut app, json!({}), json!({
        "status": "active",
        "tasks": [{
            "id": "review", "title": "Review changes", "role": "reviewer",
            "status": "reviewing", "isolation": "shared", "reviewerChatId": "reviewer-1"
        }]
    }));
    assert!(app.find("#mission-task-review >> \"Land\"").is_none());
    app.click("#mission-task-review >> \"Review changes\"");
    app.frames(20);
    let panel = &state_json(&app, "panel_sessions")["chat:a1"];
    let active = panel["tabs"].as_array().unwrap().iter().find(|t| t["id"] == panel["active"]).unwrap();
    assert_eq!(active["kind"], "side_chat");
    assert_eq!(active["chat"], "reviewer-1");
    assert_navigator_clean(&app);
}

#[test]
fn navigator_guardrail_retry_limit_honors_the_paused_task_override() {
    let mut app = mount();
    app.click("#shell-sidebar >> role:button \"Fix the build\"");
    app.frames(15);
    let config = json!({"maxRetriesPerTask": 10});
    let mut board = json!({
        "status": "pausedGuardrail",
        "pauseReason": {"kind": "retryLimit", "taskId": "t2", "attempts": 3},
        "tasks": [
            {"id": "t1", "title": "Other task", "status": "landed", "maxAttempts": 9},
            {"id": "t2", "title": "Retry me", "status": "failed", "attempts": 3, "maxAttempts": 0}
        ]
    });
    show_mission(&mut app, config.clone(), board.clone());
    let capped = app.target("#mission-shelf-needs >> role:button \"At max (10 retries)\"").unwrap();
    assert!(app.ui.semantics.borrow().get(capped).unwrap().disabled, "zero inherits the global limit");

    board["tasks"][1]["maxAttempts"] = json!(3);
    show_mission(&mut app, config, board);
    let add = "#mission-shelf-needs >> role:button \"Add 2 retries\"";
    let button = app.target(add).expect("the paused task has room for two more retries");
    assert!(!app.ui.semantics.borrow().get(button).unwrap().disabled);
    app.click(add);
    app.frames(15);
    assert!(stub_calls_json(&app).iter().any(|call| {
        call.starts_with("settings.engine:ContinueNavigator:") && call.contains("\"extraRetries\":2")
    }));
    assert_navigator_clean(&app);
}

#[test]
fn navigator_guardrail_extensions_stop_at_the_engine_limits() {
    let mut app = mount();
    app.click("#shell-sidebar >> role:button \"Fix the build\"");
    app.frames(15);
    for (reason, key, limit, available, capped) in [
        (json!({"kind": "retryLimit", "taskId": "t1", "attempts": 3}), "maxRetriesPerTask", 10, "Add 1 retry", "At max (10 retries)"),
        (json!({"kind": "concurrencyCap", "limit": 4}), "maxConcurrentWorkers", 12, "Allow +1 worker", "At max (12 workers)"),
        (json!({"kind": "depthLimit", "maxDepth": 1}), "maxDepth", 3, "Allow deeper nesting", "At max depth (3)"),
    ] {
        let board = json!({"status": "pausedGuardrail", "pauseReason": reason, "tasks": []});
        // The reason stays the same when only the effective limit changes.
        show_mission(&mut app, json!({(key): limit - 1}), board.clone());
        let button = app.target(&format!("#mission-shelf-needs >> role:button \"{available}\"")).unwrap();
        assert!(!app.ui.semantics.borrow().get(button).unwrap().disabled);
        show_mission(&mut app, json!({(key): limit}), board);
        let selector = format!("#mission-shelf-needs >> role:button \"{capped}\"");
        let button = app.target(&selector).unwrap();
        assert!(app.ui.semantics.borrow().get(button).unwrap().disabled, "{key} at {limit} must be disabled");
        app.click(&selector);
        app.frames(5);
        assert!(!stub_calls_json(&app).iter().any(|c| c.starts_with("settings.engine:ContinueNavigator:")));
    }
    assert_navigator_clean(&app);
}

#[test]
fn navigator_crew_editor_fallback_chain_and_transactional_flows() {
    let mut app = mount();
    open_navigator_settings(&mut app);

    // Open Auto Fleet in dedicated Fleet Editor sub-view
    app.click("#settings >> role:button \"Configure\"[1]");
    app.frames(20);
    assert!(app.find("#navigator-crew-editor").is_some(), "Fleet Editor sub-view should open");
    assert!(app.find("#crew-role-implementer").is_some(), "implementer role card should render");
    assert!(app.find("#crew-role-scout").is_some(), "scout role card should render");

    // Verify collapsed role cards can expand cleanly
    assert!(
        app.find("#crew-role-scout >> \"+ Pin harness & model\"").is_none(),
        "scout role card should start collapsed on Auto Fleet"
    );
    scroll_into_view(&mut app, "#settings-navigator-tabs", "#crew-role-scout >> role:button \"Expand scout\"");
    app.click("#crew-role-scout >> role:button \"Expand scout\"");
    app.frames(15);
    assert!(
        app.find("#crew-role-scout >> \"+ Pin harness & model\"").is_some(),
        "Expanding scout role card should reveal its routing chain"
    );
    app.click("#crew-role-scout >> role:button \"Collapse scout\"");
    app.frames(15);

    // Pin #1 Primary, then click + Add fallback twice to add #2 Fallback and #3 Fallback.
    // Verifies the table.unpack fix so ALL 3 fallback targets render visibly at once.
    scroll_into_view(&mut app, "#settings-navigator-tabs", "#crew-role-implementer >> \"+ Pin harness & model\"");
    app.click("#crew-role-implementer >> \"+ Pin harness & model\"");
    app.frames(15);
    assert!(app.find("#crew-role-implementer >> \"#1 Primary\"").is_some(), "#1 Primary should render");
    assert!(app.find("#crew-role-implementer >> \"+ Add fallback\"").is_some(), "+ Add fallback should render");

    // Verify ListCrew modelDetails & reasoningLevels populate Model and Reasoning pickers
    scroll_into_view(&mut app, "#crew-role-implementer", "#crew-role-implementer >> role:button \"Model\"");
    app.click("#crew-role-implementer >> role:button \"Model\"");
    app.frames(15);
    assert!(
        app.find("\"Claude Sonnet 4.6\"").is_some(),
        "Model picker should populate from ListCrew modelDetails (search={:?})",
        app.find("role:textbox \"Search models\"")
    );
    app.click("\"Claude Sonnet 4.6\"");
    app.frames(15);
    app.click("#crew-role-implementer >> role:button \"Reasoning\"");
    app.frames(15);
    assert!(
        app.find("role:listbox >> \"High\"").is_some(),
        "Reasoning picker should populate from ListCrew modelDetails.reasoningLevels"
    );
    app.click("role:listbox >> \"High\"");
    app.frames(15);

    scroll_into_view(&mut app, "#crew-role-implementer", "#crew-role-implementer >> \"+ Add fallback\"");
    app.click("#crew-role-implementer >> \"+ Add fallback\"");
    app.frames(15);
    assert!(app.find("#crew-role-implementer >> \"#2 Fallback\"").is_some(), "#2 Fallback should render");

    scroll_into_view(&mut app, "#crew-role-implementer", "#crew-role-implementer >> \"+ Add fallback\"");
    app.click("#crew-role-implementer >> \"+ Add fallback\"");
    app.frames(15);

    assert!(app.find("#crew-role-implementer >> \"#1 Primary\"").is_some(), "#1 Primary must remain visible");
    assert!(app.find("#crew-role-implementer >> \"#2 Fallback\"").is_some(), "#2 Fallback must remain visible");
    assert!(app.find("#crew-role-implementer >> \"#3 Fallback\"").is_some(), "#3 Fallback must render visibly");
    assert!(
        app.find("#crew-role-implementer >> \"2 fallbacks\"").is_some(),
        "Role header should summarize 2 fallbacks"
    );

    let b1 = app.bounds("#crew-role-implementer >> \"#1 Primary\"");
    let b2 = app.bounds("#crew-role-implementer >> \"#2 Fallback\"");
    let b3 = app.bounds("#crew-role-implementer >> \"#3 Fallback\"");
    assert!(
        b1.height > 10. && b2.height > 10. && b3.height > 10. && b1.y < b2.y && b2.y < b3.y,
        "All 3 targets must lay out vertically with real height: b1={b1:?}, b2={b2:?}, b3={b3:?}"
    );

    // Reorder: move #2 Fallback (Codex) up to #1 Primary
    scroll_into_view(&mut app, "#crew-role-implementer", "#crew-role-implementer >> role:button \"Move target up\"[2]");
    app.click("#crew-role-implementer >> role:button \"Move target up\"[2]");
    app.frames(15);
    assert!(
        app.find("#crew-role-implementer >> \"Codex\"[1]").is_some()
            && app.find("#crew-role-implementer >> \"Codex\"[2]").is_some(),
        "Moving #2 (Codex) up should show Codex in BOTH role summary header and #1 Primary select:\n{}",
        app.tree()
    );
    let summary_y = app.bounds("#crew-role-implementer >> \"Codex\"[1]").y;
    let primary_y = app.bounds("#crew-role-implementer >> \"#1 Primary\"").y;
    assert!(
        summary_y < primary_y,
        "Role summary header (y={summary_y}) should display Codex above #1 Primary (y={primary_y})"
    );

    // Remove #3 Fallback, verify only #1 and #2 remain, then add #3 back so all 3 persist on save
    scroll_into_view(&mut app, "#crew-role-implementer", "#crew-role-implementer >> role:button \"Remove target\"[3]");
    app.click("#crew-role-implementer >> role:button \"Remove target\"[3]");
    app.frames(15);
    assert!(app.find("#crew-role-implementer >> \"#3 Fallback\"").is_none(), "Removed #3 Fallback should disappear");
    assert!(app.find("#crew-role-implementer >> \"1 fallback\"").is_some(), "Header should update to 1 fallback");

    scroll_into_view(&mut app, "#crew-role-implementer", "#crew-role-implementer >> \"+ Add fallback\"");
    app.click("#crew-role-implementer >> \"+ Add fallback\"");
    app.frames(15);
    assert!(app.find("#crew-role-implementer >> \"#3 Fallback\"").is_some(), "#3 Fallback re-added");

    // Save Fleet and verify persistence after reopening Fleet Editor
    scroll_into_view(&mut app, "#crew-role-implementer", "#navigator-crew-editor >> \"Save Fleet\"");
    app.click("#navigator-crew-editor >> \"Save Fleet\"");
    app.frames(20);
    assert!(app.find("#navigator-crew-editor").is_none(), "Fleet Editor should close after Save Fleet");
    assert!(app.find("#settings >> \"Customized\"").is_some(), "Auto Fleet should show Customized badge after save");

    // Reopen Auto Fleet and verify all 3 targets persisted
    app.click("#settings >> role:button \"Configure\"[1]");
    app.frames(20);
    assert!(app.find("#crew-role-implementer >> \"#1 Primary\"").is_some(), "#1 Primary persisted");
    assert!(app.find("#crew-role-implementer >> \"#2 Fallback\"").is_some(), "#2 Fallback persisted");
    assert!(app.find("#crew-role-implementer >> \"#3 Fallback\"").is_some(), "#3 Fallback persisted");
    assert!(app.find("#crew-role-implementer >> \"2 fallbacks\"").is_some(), "2 fallbacks badge persisted");
    app.click("#settings-navigator-tabs >> role:button \"Back to Navigator\"");
    app.frames(15);
    assert!(app.find("#navigator-crew-editor").is_none(), "Clean Back closes editor without discard prompt");

    // Transactional Create: + New fleet -> Cancel without saving persists nothing
    scroll_into_view(&mut app, "#settings-navigator-tabs", "#settings >> \"+ New fleet\"");
    app.click("#settings >> \"+ New fleet\"");
    app.frames(20);
    assert!(app.find("#navigator-crew-editor >> \"New fleet\"").is_some(), "New fleet editor should open");
    app.fill("#navigator-crew-editor >> role:textbox \"Fleet name\"", "Ghost Fleet");
    app.frames(10);
    scroll_into_view(&mut app, "#navigator-crew-editor", "#navigator-crew-editor >> role:button \"Cancel\"");
    app.click("#navigator-crew-editor >> role:button \"Cancel\"");
    app.frames(15);
    assert!(
        app.find("role:dialog \"Discard unsaved changes?\"").is_some(),
        "Canceling dirty New fleet should show discard confirmation dialog"
    );
    app.click("role:dialog \"Discard unsaved changes?\" >> role:button \"Discard changes\"");
    app.frames(20);
    assert!(app.find("#navigator-crew-editor").is_none(), "Discard closes New fleet editor");
    assert!(app.find("#settings >> \"Ghost Fleet\"").is_none(), "Canceled New fleet must NOT persist");

    // Transactional Duplicate: Duplicate Auto Fleet -> Cancel does NOT persist Auto Fleet Copy
    scroll_into_view(&mut app, "#settings-navigator-tabs", "#settings >> role:button \"More actions for Auto Fleet\"");
    app.click("#settings >> role:button \"More actions for Auto Fleet\"");
    app.frames(15);
    app.click("\"Duplicate\"");
    app.frames(20);
    assert!(app.find("#navigator-crew-editor >> \"Duplicate fleet\"").is_some(), "Duplicate fleet editor should open");
    assert_eq!(
        app.text("#navigator-crew-editor >> role:textbox \"Fleet name\""),
        "Auto Fleet Copy",
        "Duplicate draft should prefill Auto Fleet Copy"
    );
    scroll_into_view(&mut app, "#navigator-crew-editor", "#navigator-crew-editor >> role:button \"Cancel\"");
    app.click("#navigator-crew-editor >> role:button \"Cancel\"");
    app.frames(20);
    assert!(
        app.find("#navigator-crew-editor").is_none(),
        "Cancel on untouched Duplicate closes immediately (cancel bounds={:?}):\n{}",
        app.bounds("#navigator-crew-editor >> role:button \"Cancel\""),
        app.tree()
    );
    assert!(app.find("#settings >> \"Auto Fleet Copy\"").is_none(), "Canceled Duplicate must NOT persist");

    // Confirmed Reset to default for customized Auto Fleet
    scroll_into_view(&mut app, "#settings-navigator-tabs", "#settings >> role:button \"More actions for Auto Fleet\"");
    app.click("#settings >> role:button \"More actions for Auto Fleet\"");
    app.frames(15);
    app.click("\"Reset to default\"");
    app.frames(15);
    let reset_dialog = "role:dialog \"Reset Auto Fleet to default?\"";
    assert!(app.find(reset_dialog).is_some(), "Reset to default should show confirmation dialog");
    app.click(&format!("{reset_dialog} >> role:button \"Cancel\""));
    app.frames(15);
    assert!(app.find("#settings >> \"Customized\"").is_some(), "Cancel on Reset keeps Auto Fleet customized");

    app.click("#settings >> role:button \"More actions for Auto Fleet\"");
    app.frames(15);
    app.click("\"Reset to default\"");
    app.frames(15);
    app.click(&format!("{reset_dialog} >> role:button \"Reset to default\""));
    app.frames(20);
    assert!(app.find("#settings >> \"Customized\"").is_none(), "Confirmed Reset clears Customized badge");

    // Create custom fleet QA Squad, save it, then test confirmed Remove dialog
    scroll_into_view(&mut app, "#settings-navigator-tabs", "#settings >> \"+ New fleet\"");
    app.click("#settings >> \"+ New fleet\"");
    app.frames(20);
    app.fill("#navigator-crew-editor >> role:textbox \"Fleet name\"", "QA Squad");
    app.frames(10);
    scroll_into_view(&mut app, "#navigator-crew-editor", "#navigator-crew-editor >> \"Save Fleet\"");
    app.click("#navigator-crew-editor >> \"Save Fleet\"");
    app.frames(20);
    assert!(app.find("#settings >> \"QA Squad\"").is_some(), "Saved custom fleet should appear in Fleet Presets");

    scroll_into_view(&mut app, "#settings-navigator-tabs", "#settings >> role:button \"More actions for QA Squad\"");
    app.click("#settings >> role:button \"More actions for QA Squad\"");
    app.frames(15);
    app.click("\"Remove\"");
    app.frames(15);
    let remove_dialog = "role:dialog \"Remove QA Squad?\"";
    assert!(app.find(remove_dialog).is_some(), "Remove should show confirmation dialog");
    app.click(&format!("{remove_dialog} >> role:button \"Cancel\""));
    app.frames(15);
    assert!(app.find("#settings >> \"QA Squad\"").is_some(), "Cancel on Remove keeps custom fleet");

    app.click("#settings >> role:button \"More actions for QA Squad\"");
    app.frames(15);
    app.click("\"Remove\"");
    app.frames(15);
    app.click(&format!("{remove_dialog} >> role:button \"Remove\""));
    app.frames(20);
    assert!(app.find("#settings >> \"QA Squad\"").is_none(), "Confirmed Remove deletes custom fleet");
    assert_navigator_clean(&app);
}

#[test]
fn navigator_settings_overview_avatar_and_guardrails() {
    let mut app = mount();
    open_navigator_settings(&mut app);

    // Compact avatar row + popover on Fleet & Presets tab
    assert!(app.find("#settings >> \"Default Navigator Icon\"").is_some());
    assert!(app.find("#settings >> \"Random (default)\"").is_some());
    app.click("#settings >> role:button \"Change Navigator icon\"");
    app.frames(15);
    assert!(
        app.find("#settings-navigator-avatar-picker").is_some(),
        "Avatar picker popover should open from Change button"
    );
    app.click("#settings-navigator-avatar-picker >> role:radio \"Glacier Blue\"");
    app.frames(20);
    assert!(
        !app.tree()
            .lines()
            .any(|l| l.contains("#settings-navigator-avatar-picker") && !l.contains(" hidden")),
        "Popover hides after picking an avatar"
    );
    assert!(app.find("#settings >> \"Glacier Blue\"").is_some(), "Compact avatar row updates to Glacier Blue");

    // Reopen popover and restore Random (default)
    app.click("#settings >> role:button \"Change Navigator icon\"");
    app.frames(15);
    app.click("#settings-navigator-avatar-picker >> role:radio \"Random (default)\"");
    app.frames(15);
    assert!(app.find("#settings >> \"Random (default)\"").is_some(), "Compact avatar row restores Random (default)");

    // Switch to Guardrails & Landing tab and test NumberStepper, Select, and Budget field
    app.click("#settings-navigator-tabs >> \"Guardrails & Landing\"");
    app.frames(20);
    assert!(app.find("#settings >> \"Max concurrent workers\"").is_some());
    assert!(app.find("#settings >> \"Max fix waves per task\"").is_some());
    assert!(app.find("#settings >> \"Max delegation depth\"").is_some());
    assert!(app.find("#settings >> \"Stall watchdog timeout\"").is_some());
    assert!(app.find("#settings >> \"Soft mission budget (USD)\"").is_some());
    assert!(app.find("#settings >> \"Navigator write access\"").is_some());
    assert!(app.find("#settings >> \"Git landing commit style\"").is_some());

    // NumberStepper: increment Concurrent worker limit (default 4 -> 5) and Fix wave limit (default 3 -> 4)
    let workers_spin = "#settings >> role:spinbutton \"Concurrent worker limit\"";
    assert_eq!(app.text(workers_spin), "4", "Default concurrent workers should be 4");
    app.click(workers_spin);
    app.key(zgx::input::Key::ArrowUp);
    app.frames(15);
    assert_eq!(app.text(workers_spin), "5", "NumberStepper ArrowUp should save 5");

    let retries_spin = "#settings >> role:spinbutton \"Fix wave limit per task\"";
    assert_eq!(app.text(retries_spin), "3", "Default fix waves should be 3");
    app.click(retries_spin);
    app.key(zgx::input::Key::ArrowUp);
    app.frames(15);
    assert_eq!(app.text(retries_spin), "4", "NumberStepper ArrowUp should save 4");

    // ds.Select controls on Guardrails & Landing
    app.click("#settings >> role:button \"Delegation depth\"");
    app.frames(15);
    app.click("role:menuitem \"2 · Nested fleets\"");
    app.frames(15);
    assert!(app.find("#settings >> \"2 · Nested fleets\"").is_some());

    app.click("#settings >> role:button \"Time without progress\"");
    app.frames(15);
    app.click("role:menuitem \"10 minutes\"");
    app.frames(15);
    assert!(app.find("#settings >> \"10 minutes\"").is_some());

    // Budget field validation + valid commit
    let budget = "#settings >> role:textbox \"Soft mission budget in USD\"";
    scroll_into_view(&mut app, "#settings-navigator-tabs", budget);
    app.fill(budget, "abc");
    app.key(zgx::input::Key::Enter);
    app.frames(15);
    assert!(
        app.find("#settings >> \"Enter a positive amount or leave blank.\"").is_some(),
        "Invalid budget input should display inline error"
    );
    app.fill(budget, "12.5");
    app.key(zgx::input::Key::Enter);
    app.frames(15);
    assert!(
        app.find("#settings >> \"Enter a positive amount or leave blank.\"").is_none(),
        "Valid budget input should clear error"
    );

    scroll_into_view(&mut app, "#settings-navigator-tabs", "#settings >> role:button \"Write access policy\"");
    app.click("#settings >> role:button \"Write access policy\"");
    app.frames(15);
    app.click("role:menuitem \"Always read-only\"");
    app.frames(15);
    assert!(app.find("#settings >> \"Always read-only\"").is_some());

    scroll_into_view(&mut app, "#settings-navigator-tabs", "#settings >> role:button \"Landing style\"");
    app.click("#settings >> role:button \"Landing style\"");
    app.frames(15);
    app.click("role:menuitem \"Squash per task\"");
    app.frames(15);
    assert!(app.find("#settings >> \"Squash per task\"").is_some());

    // Round-trip tabs and verify saved settings persist
    scroll_into_view(&mut app, "#settings-navigator-tabs", "#settings-navigator-tabs >> \"Fleet & Presets\"");
    app.click("#settings-navigator-tabs >> \"Fleet & Presets\"");
    app.frames(15);
    app.click("#settings-navigator-tabs >> \"Guardrails & Landing\"");
    app.frames(20);
    assert_eq!(app.text(workers_spin), "5", "Concurrent worker limit persisted across tab switch");
    assert_eq!(app.text(retries_spin), "4", "Fix wave limit persisted across tab switch");
    assert_eq!(app.text(budget), "12.5", "Soft mission budget persisted across tab switch");
    assert!(app.find("#settings >> \"2 · Nested fleets\"").is_some());
    assert!(app.find("#settings >> \"Always read-only\"").is_some());
    assert!(app.find("#settings >> \"Squash per task\"").is_some());
    assert_navigator_clean(&app);
}

#[test]
fn navigator_mission_board_activity_shelves_and_guardrails() {
    let mut app = mount();
    app.click("#shell-sidebar >> role:button \"Fix the build\"");
    app.frames(15);

    let set_board = |app: &mut TestApp, pause_reason_json: &str| {
        let json = format!(
            r#"{{
                "id": "a1",
                "state": "idle",
                "title": "Fix the build",
                "kind": "navigator",
                "access": "full-access",
                "navigator": {{
                    "crewPresetId": "cross-review",
                    "avatar": "navigator_agent_04_cyberpunk_violet",
                    "maxConcurrentWorkers": 6,
                    "writePolicy": "whenQuiescent"
                }},
                "mission": {{
                    "missionId": "m-activity",
                    "goal": "Redesign the Mission Board with calm Activity shelves, enforce custom role names, and wire reason-specific guardrail recovery without leaking budget params.",
                    "wave": 2,
                    "status": "pausedGuardrail",
                    "pauseReason": {pause_reason_json},
                    "updatedAt": "2026-12-21T18:00:00Z",
                    "tasks": [
                        {{
                            "id": "t1",
                            "title": "Implement parser cleanup",
                            "role": "implementer",
                            "status": "reviewing",
                            "isolation": "worktree",
                            "harness": "claude-code",
                            "model": "claude-sonnet-4-6",
                            "branch": "cielon/nav-t1",
                            "workerChatId": "w1",
                            "diffAdded": 42,
                            "diffRemoved": 11,
                            "review": {{ "verdict": "approved", "harness": "codex" }}
                        }},
                        {{
                            "id": "t2",
                            "title": "Polish mission shelf hierarchy",
                            "role": "custom",
                            "roleName": "ui-and-visual-specialist",
                            "status": "running",
                            "isolation": "shared",
                            "harness": "codex",
                            "model": "gpt-5.3-codex",
                            "workerChatId": "w2"
                        }},
                        {{
                            "id": "t3",
                            "title": "Run final integration suite",
                            "role": "tester",
                            "status": "planned",
                            "isolation": "auto",
                            "dependsOn": ["t1", "t2"]
                        }},
                        {{
                            "id": "t4",
                            "title": "Migrate legacy config",
                            "role": "implementer",
                            "status": "failed",
                            "isolation": "worktree",
                            "harness": "antigravity",
                            "branch": "cielon/nav-t4",
                            "lastError": "cargo test failed with 1 error"
                        }},
                        {{
                            "id": "t5",
                            "title": "Audit existing routes",
                            "role": "scout",
                            "status": "landed",
                            "isolation": "shared",
                            "harness": "claude-code"
                        }}
                    ]
                }}
            }}"#
        );
        app.host
            .shared("chat.session", zgx_script::Value::Nil)
            .set(zgx_script::Value::from_json(&json).expect("valid session json"));
        app.frames(25);
    };

    // Start with retryLimit guardrail pause
    set_board(&mut app, r#"{ "kind": "retryLimit", "taskId": "t1", "attempts": 3 }"#);

    // 1. De-duplicated header + #mission-crew-switcher + #mission-worker-access (with Fleet default)
    assert!(app.find("#mission-board-tab").is_some(), "Mission Board should auto-open");
    assert!(app.find("#mission-navigator-logo").is_some());
    assert!(app.find("#mission-crew-switcher >> \"Cross-Review Fleet\"").is_some());
    app.click("#mission-crew-switcher");
    app.frames(15);
    assert!(app.find("#mission-crew-popover").is_some(), "Fleet switcher popover should open");
    assert!(app.find("#mission-crew-popover >> \"Auto Fleet\"").is_some());
    assert!(app.find("#mission-crew-popover >> \"Configure fleets…\"").is_some());
    app.click("#mission-crew-switcher");
    app.frames(15);

    assert!(app.find("#mission-worker-access >> \"Match Navigator (Full access)\"").is_some());
    app.click("#mission-worker-access");
    app.frames(15);
    assert!(app.find("#mission-access-popover").is_some(), "Worker access popover should open");
    assert!(
        app.find("#mission-access-popover >> \"Fleet default\"").is_some(),
        "Worker access popover must offer Fleet default option"
    );
    assert!(app.find("#mission-access-popover >> \"Supervised\"").is_some());
    assert!(app.find("#mission-access-popover >> \"Full access\"").is_some());
    app.click("#mission-worker-access");
    app.frames(15);

    // 2. Scrollable #mission-board-goal wraps cleanly inside panel width
    let tab_bounds = app.bounds("#mission-board-tab");
    let goal_bounds = app.bounds("#mission-board-goal");
    assert!(
        goal_bounds.width > 100. && goal_bounds.width <= tab_bounds.width + 1. && goal_bounds.height >= 30.,
        "Scrollable mission goal should wrap cleanly inside panel: goal={goal_bounds:?}, tab={tab_bounds:?}"
    );

    // 3. All 4 collapsible Activity shelves render and collapse/expand cleanly
    for shelf in [
        "#mission-shelf-needs",
        "#mission-shelf-working",
        "#mission-shelf-planned",
        "#mission-shelf-completed",
    ] {
        assert!(app.find(shelf).is_some(), "Expected Activity shelf {shelf}");
    }
    assert!(app.find("#mission-shelf-needs-head >> \"Needs you\"").is_some());
    assert!(
        app.find("#mission-shelf-working-head >> \"Working\"[1]").is_some(),
        "Working shelf head should display Working:\n{}",
        app.tree()
    );
    assert!(app.find("#mission-shelf-planned-head >> \"Planned\"").is_some());
    assert!(app.find("#mission-shelf-completed-head >> \"Completed\"[1]").is_some());

    // Collapse & expand Working shelf
    assert!(app.find("#mission-task-t1").is_some());
    app.click("#mission-shelf-working-head");
    app.frames(15);
    assert!(app.find("#mission-task-t1").is_none(), "Collapsing Working shelf should hide working tasks");
    app.click("#mission-shelf-working-head");
    app.frames(15);
    assert!(app.find("#mission-task-t1").is_some(), "Expanding Working shelf should show working tasks");

    // 4. Custom roleName displays on task row (NOT generic "custom")
    assert!(
        app.find("#mission-task-t2 >> \"ui-and-visual-specialist · gpt-5.3-codex · shared\"").is_some(),
        "Custom role task must display its roleName on the task row:\n{}",
        app.tree()
    );

    // 5. Land eligibility & Completed shelf default-collapsed behavior
    assert!(
        app.find("#mission-task-t1 >> \"Land\"").is_some(),
        "Reviewing worktree task MUST render Land button"
    );
    assert!(
        app.find("#mission-task-t2 >> \"Land\"").is_none(),
        "Running shared task must NOT render Land button"
    );
    assert!(
        app.find("#mission-task-t4").is_none(),
        "Completed shelf should start collapsed while active tasks exist"
    );
    assert!(
        app.find("#mission-task-t5").is_none(),
        "Landed task in Completed shelf should stay hidden until opened"
    );
    app.click("#mission-shelf-completed-head");
    app.frames(15);
    assert!(
        app.find("#mission-task-t4 >> \"Failed\"").is_some(),
        "Opening Completed shelf should render Failed badge on failed task"
    );
    assert!(
        app.find("#mission-task-t4 >> \"Land\"").is_none(),
        "Failed task must NOT render Land button"
    );
    assert!(
        app.find("#mission-task-t5").is_some(),
        "Opening Completed shelf should reveal landed task"
    );

    // 6. Reason-specific Guardrail pause buttons & exact ContinueNavigator RPC payloads
    // 6a. retryLimit -> "Add 2 retries" (MUST send extraRetries:2 and MUST NOT send extraBudgetUsd!)
    assert!(
        app.find("#mission-shelf-needs >> \"Add 2 retries\"").is_some(),
        "retryLimit pause must show Add 2 retries button"
    );
    app.click("#mission-shelf-needs >> \"Add 2 retries\"");
    app.frames(15);
    let retry_call = stub_calls_json(&app)
        .into_iter()
        .rev()
        .find(|c| c.starts_with("settings.engine:ContinueNavigator:"))
        .expect("ContinueNavigator RPC should be recorded for retryLimit");
    assert!(
        retry_call.contains("\"extraRetries\":2"),
        "retryLimit ContinueNavigator must send extraRetries:2, got: {retry_call}"
    );
    assert!(
        !retry_call.contains("extraBudgetUsd"),
        "retryLimit ContinueNavigator must NOT send extraBudgetUsd, got: {retry_call}"
    );

    // 6b. softBudget -> "Raise budget (+$2)" (sends extraBudgetUsd:2)
    set_board(&mut app, r#"{ "kind": "softBudget", "spentUsd": 5.10, "capUsd": 5.00 }"#);
    assert!(
        app.find("#mission-shelf-needs >> \"Raise budget (+$2)\"").is_some(),
        "softBudget pause must show Raise budget (+$2) button"
    );
    app.click("#mission-shelf-needs >> \"Raise budget (+$2)\"");
    app.frames(15);
    let budget_call = stub_calls_json(&app)
        .into_iter()
        .rev()
        .find(|c| c.starts_with("settings.engine:ContinueNavigator:"))
        .expect("ContinueNavigator RPC should be recorded for softBudget");
    assert!(
        budget_call.contains("\"extraBudgetUsd\":2"),
        "softBudget ContinueNavigator must send extraBudgetUsd:2, got: {budget_call}"
    );

    // 6c. concurrencyCap -> "Allow +2 workers" (sends extraConcurrency:2)
    set_board(&mut app, r#"{ "kind": "concurrencyCap", "limit": 4 }"#);
    assert!(
        app.find("#mission-shelf-needs >> \"Allow +2 workers\"").is_some(),
        "concurrencyCap pause must show Allow +2 workers button"
    );
    app.click("#mission-shelf-needs >> \"Allow +2 workers\"");
    app.frames(15);
    let conc_call = stub_calls_json(&app)
        .into_iter()
        .rev()
        .find(|c| c.starts_with("settings.engine:ContinueNavigator:"))
        .expect("ContinueNavigator RPC should be recorded for concurrencyCap");
    assert!(
        conc_call.contains("\"extraConcurrency\":2"),
        "concurrencyCap ContinueNavigator must send extraConcurrency:2, got: {conc_call}"
    );

    // 6d. depthLimit -> "Allow deeper nesting" (sends extraDepth:1)
    set_board(&mut app, r#"{ "kind": "depthLimit", "maxDepth": 1 }"#);
    assert!(
        app.find("#mission-shelf-needs >> \"Allow deeper nesting\"").is_some(),
        "depthLimit pause must show Allow deeper nesting button"
    );
    app.click("#mission-shelf-needs >> \"Allow deeper nesting\"");
    app.frames(15);
    let depth_call = stub_calls_json(&app)
        .into_iter()
        .rev()
        .find(|c| c.starts_with("settings.engine:ContinueNavigator:"))
        .expect("ContinueNavigator RPC should be recorded for depthLimit");
    assert!(
        depth_call.contains("\"extraDepth\":1"),
        "depthLimit ContinueNavigator must send extraDepth:1, got: {depth_call}"
    );

    // 7. Live #mission-approval-* card renders reactively in Needs you shelf
    app.host
        .shared("chat.ask_details", zgx_script::Value::Nil)
        .set(
            zgx_script::Value::from_json(
                r#"{ "w2": { "request": "req-99", "kind": "approval", "command": "cargo test --manifest-path apps/zgx/Cargo.toml" } }"#,
            )
            .expect("json"),
        );
    app.host
        .shared("chat.asks", zgx_script::Value::Nil)
        .set(zgx_script::Value::from_json(r#"{ "w2": "approval" }"#).expect("json"));
    app.frames(20);
    assert!(app.find("#mission-approval-w2").is_some(), "Live approval card should render");
    assert!(app.find("#mission-approval-w2 >> \"Needs approval\"").is_some());
    assert!(app.find("#mission-approval-w2 >> \"Allow once\"").is_some());
    assert!(app.find("#mission-approval-w2 >> \"Deny\"").is_some());
    assert!(app.find("#mission-task-t2 >> \"Needs approval\"").is_some());

    // 8. Direct write unlocked when quiescent
    app.host
        .shared("chat.asks", zgx_script::Value::Nil)
        .set(zgx_script::Value::from_json(r#"{}"#).expect("json"));
    app.host
        .shared("chat.ask_details", zgx_script::Value::Nil)
        .set(zgx_script::Value::from_json(r#"{}"#).expect("json"));
    app.host
        .shared("chat.session", zgx_script::Value::Nil)
        .set(
            zgx_script::Value::from_json(
                r#"{
                    "id": "a1",
                    "state": "idle",
                    "title": "Fix the build",
                    "kind": "navigator",
                    "access": "full-access",
                    "navigator": {
                        "crewPresetId": "cross-review",
                        "avatar": "navigator_agent_04_cyberpunk_violet",
                        "writePolicy": "whenQuiescent"
                    },
                    "mission": {
                        "missionId": "m-activity",
                        "goal": "All tasks landed.",
                        "wave": 2,
                        "status": "active",
                        "updatedAt": "2026-12-21T18:10:00Z",
                        "tasks": [
                            { "id": "t1", "title": "Implement parser cleanup", "role": "implementer", "status": "landed", "isolation": "worktree" }
                        ]
                    }
                }"#,
            )
            .expect("json"),
        );
    app.frames(25);
    assert!(
        app.find("#mission-write-phase >> \"Direct write unlocked\"").is_some(),
        "Quiescent Navigator with all tasks landed must display Direct write unlocked"
    );

    // 9. Clicking Configure fleet on Mission Board navigates into Fleet Editor for Cross-Review Fleet
    app.click("#mission-configure-crew");
    app.frames(25);
    assert!(app.find("#settings").is_some(), "Mission Configure fleet opens Settings");
    assert!(
        app.find("#navigator-crew-editor >> \"Cross-Review Fleet\"").is_some(),
        "Mission Configure fleet opens Fleet Editor for Cross-Review Fleet"
    );
    assert_navigator_clean(&app);
}

#[test]
fn home_compass_follows_a_draft_across_modes_and_replays_the_greeting_after_clearing() {
    let mut app = mount();
    assert!(app.host.run_command("catalog_multi_agent"));
    app.frames(24);
    app.click("#home-kind-switch >> \"Navigator\"");
    set_json_state(&app, "navigator_new_avatar", json!("navigator_agent_01_glacier_blue"));
    app.frames(100);
    let hand = app.target("#home-navigator-logo >> .navigator-waving-hand").unwrap();
    let degrees = |app: &TestApp| app.ui.scene.borrow().local_transform(hand).rotate.to_degrees();
    for _ in 0..12 {
        app.frame();
        assert!((degrees(&app) - 4.).abs() < 0.01, "the initial wave should come to rest");
    }
    set_json_state(&app, "chat.composer.cargo", json!([{"id":"one", "kind":"file", "name":"notes.md", "path":"/notes.md"}]));
    app.frames(25);
    assert!(!app.shown("#home-navigator-hero"));
    assert!(app.shown("#home-compass"));
    assert!(app.shown("#home-captain-badge"));
    assert!(app.find("#home-captain-badge >> #home-badge-navigator_agent_01_glacier_blue").is_some());
    set_json_state(&app, "chat.composer.cargo", json!([]));
    app.frames(24);
    assert!(app.shown("#home-navigator-hero"));
    assert!(!app.shown("#home-captain-badge"));
    assert!((degrees(&app) - 4.).abs() > 2., "clearing the last attachment should replay the greeting");

    set_json_state(&app, "motion_reduce", json!(true));
    app.type_text("role:textbox \"Message\"", "Keep the same draft");
    app.frames(2);
    assert!(app.shown("#home-captain-badge"));
    assert!(!app.shown("#home-navigator-hero"));
    app.click("#home-kind-switch >> \"Chat\"");
    set_json_state(&app, "chat_model", json!("codex/gpt-5.4"));
    app.frames(3);
    assert!(app.shown("#home-agent-badge"));
    assert!(app.find("#home-agent-badge >> #home-badge-codex").is_some());
    assert!(!app.shown("#home-captain-badge"));
    assert!(app.shown("#home-compass"));
    assert!(!app.shown("#home-chat-hero"));
    assert_eq!(state_json(&app, "chat.composer.text"), "Keep the same draft");
    assert_navigator_clean(&app);
}

#[test]
fn home_compass_hands_off_only_the_first_send_and_respects_reduced_motion() {
    for (nav, reduced) in [(true, false), (false, false), (false, true)] {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui/shell_fixture.luau");
        let mut app = TestApp::new(|runtime| {
            let host = ScriptHost::new(runtime, path);
            host.async_action("sessions.create", |_| async {
                Ok(zgx_script::Value::Str("a2".into()))
            });
            host
        });
        app.ui.scene.borrow_mut().resize(W, H);
        app.frames(30);
        set_json_state(&app, "motion_reduce", json!(reduced));
        let id = if nav {
            app.click("#home-kind-switch >> \"Navigator\"");
            set_json_state(&app, "navigator_new_avatar", json!("navigator_agent_01_glacier_blue"));
            "#home-badge-navigator_agent_01_glacier_blue"
        } else {
            "#home-badge-claude-code"
        };
        app.type_text("role:textbox \"Message\"", "Start here");
        app.frames(25);
        let origin = app.bounds(id);
        app.keys("Enter");
        app.frames(5);
        assert_eq!(state_json(&app, "fixture_sent")[0]["text"], "Start here", "send should not wait for the animation");
        assert_eq!(app.find("#home-departure").is_some(), !reduced);
        if !reduced {
            let dest = app.bounds(&format!("#home-departure >> {id}"));
            assert!((origin.x - dest.x).abs() <= 1. && (origin.y - dest.y).abs() <= 1.,
                "departure should stay at the selected icon: {origin:?} vs {dest:?}");
        }
        app.frames(55);
        assert!(app.find("#home-departure").is_none());
        app.type_text("role:textbox \"Message\"", "Reply");
        app.keys("Enter");
        app.frames(4);
        assert_eq!(state_json(&app, "fixture_sent")[1]["text"], "Reply");
        assert!(app.find("#home-departure").is_none());
        assert_navigator_clean(&app);
    }
}

#[test]
fn navigator_captain_greets_on_hover_and_click_and_settles_while_drafting() {
    let mut app = mount();
    app.click("#home-kind-switch >> \"Navigator\"");
    app.frames(30);
    let hand = app.target("#home-navigator-logo >> .navigator-waving-hand").unwrap();
    let degrees = |app: &TestApp| app.ui.scene.borrow().local_transform(hand).rotate.to_degrees();
    for gesture in ["hover", "click"] {
        if gesture == "hover" {
            app.hover("#home-navigator-logo");
        } else {
            app.click("#home-navigator-logo");
        }
        // Count full returns to the outer turn within one second.
        let (mut inward, mut waves) = (false, 0);
        for _ in 0..60 {
            app.frame();
            let angle = degrees(&app);
            if angle < -12. {
                inward = true;
            } else if inward && angle > 14. {
                waves += 1;
                inward = false;
            }
        }
        assert_eq!(waves, 2, "{gesture} should trigger two quick waves");
    }
    app.keys("Escape");
    app.frames(20);
    app.type_text("role:textbox \"Message\"", "Start a mission");
    app.frames(25);
    assert!((degrees(&app) - 4.).abs() < 0.01);
    assert!(!app.shown("#home-navigator-hero"));
    assert!(!app.shown("#home-headline-row"));
    assert_navigator_clean(&app);
}

#[test]
fn navigator_home_captain_waves_without_overlapping_or_flickering_across_sizes() {
    use crate::plugins::live;
    use zgx_gpu::GpuRenderer;

    let ui = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui");
    let templates = tempfile::tempdir().unwrap();
    live::sync_zeron(&ui, templates.path()).unwrap();

    for (label, w, h, theme) in [
        ("desktop", 1240., 820., "dark"),
        ("laptop", 1200., 760., "light"),
        ("compact", 1020., 660., "dark"),
        ("narrow", 820., 640., "dark"),
        ("medium", 1020., 560., "dark"),
        ("minimum", 760., 500., "light"),
        ("wide", 1500., 900., "dark"),
        ("cielon-liquid", 1240., 820., "dark"),
        ("cielon-horizon", 1240., 820., "dark"),
        ("zeron-v2", 1240., 820., "light"),
    ] {
        let mut path = ui.join("shell_fixture.luau");
        if matches!(label, "cielon-liquid" | "cielon-horizon" | "zeron-v2") {
            // Exercise the installed UI and assets. Only the test entry point isn't bundled.
            live::compose(templates.path(), label, &Default::default(), false).unwrap();
            let root = templates.path().join(live::LIVE);
            let art = live::files(&root.join("assets/navigator_agents/waving"), |rel| rel.ends_with(".webp"));
            assert_eq!(art.len(), 32);
            for (file, asset) in art {
                let side = if file.ends_with("_body.webp") { 384 } else { 192 };
                assert_eq!(image::image_dimensions(asset).unwrap(), (side, side), "{file}");
            }
            std::fs::copy(&path, root.join("shell_fixture.luau")).unwrap();
            path = root.join("shell_fixture.luau");
        }
        let mut app = TestApp::new(|runtime| {
            let host = crate::plugins::lend_design_system(ScriptHost::new(runtime, path.clone()), &path);
            host.shared("zgx.window.size", zgx_script::window_size_value(w, h));
            host
        });
        app.ui.scene.borrow_mut().resize(w, h);
        let pw = w as u32;
        let ph = h as u32;
        let mut gpu = GpuRenderer::new(pw, ph).expect("gpu");
        for font in crate::fonts() {
            font.unwrap().install(&mut gpu.text_system().borrow_mut());
        }
        gpu.install_text(&mut app.ui.scene.borrow_mut());
        app.ui.refresh_text_geometry();
        assert!(app.host.run_command(&format!("theme_{theme}")));
        app.frames(25);
        if matches!(label, "cielon-liquid" | "cielon-horizon") {
            assert!(app.find("#liquid-composer").is_some());
        }
        if label == "cielon-horizon" {
            assert!(app.find("#horizon-constellation-rail").is_some());
        }
        let chat_arc = assert_chat_stage(&mut app);
        let chat_headline = app.bounds("#home-headline-row");
        let chat_switch = app.bounds("#home-kind-segmented");
        let chat_composer = app.bounds("#chat-composer");
        app.click("#home-kind-switch >> \"Navigator\"");
        app.frames(25);

        let headline = app.bounds("#home-headline-row");
        let logo = assert_captain_stage(&mut app);
        let switcher = app.bounds("#home-kind-segmented");
        let composer = app.bounds("#chat-composer");
        let controls = app.bounds("#home-navigator-controls");

        assert_eq!(headline.y, chat_headline.y, "{label}: headline shifted vertically between Chat and Navigator");
        assert_eq!(
            chat_arc.y + chat_arc.height,
            headline.y - 8.,
            "{label}: Chat Horizon Arc must anchor 8px above headline"
        );
        assert_eq!(
            logo.y + logo.height,
            headline.y - if app.bounds("#chat-home").height >= 560. { 18. } else { 6. },
            "{label}: leave room for the horizon above the heading"
        );
        if label == "wide" {
            assert_eq!(logo.width, 204., "{label}: wide window should render full 204px Navigator Captain");
        }

        assert!(
            headline.y + headline.height <= switcher.y,
            "{label}: headline ({headline:?}) overlapped switcher ({switcher:?})"
        );
        assert!(
            switcher.y + switcher.height <= composer.y - 8.,
            "{label}: switcher ({switcher:?}) overlapped composer ({composer:?})"
        );
        assert!(
            controls.y >= composer.y + composer.height + 8.,
            "{label}: controls ({controls:?}) overlapped composer ({composer:?})"
        );
        assert_eq!(switcher, chat_switch, "{label}: mode switch moved");
        assert_eq!(composer, chat_composer, "{label}: composer moved");

        // Read consecutive, incremental GPU frames. Toggle the preference on
        // the mounted rig to catch idle loops that survive reduced motion.
        let all = [Rect { x: 0., y: 0., width: w, height: h }];
        let hand = Rect {
            x: logo.x + logo.width * 0.75, y: logo.y + logo.height * 0.4,
            width: logo.width * 0.25, height: logo.height * 0.3,
        };
        let changed_pixels = |r: Rect, prev_rgba: &[u8], rgba: &[u8]| -> usize {
            let x0 = (r.x.max(0.) as u32).min(pw);
            let y0 = (r.y.max(0.) as u32).min(ph);
            let x1 = ((r.x + r.width).ceil().max(0.) as u32).min(pw);
            let y1 = ((r.y + r.height).ceil().max(0.) as u32).min(ph);
            let mut n = 0;
            for y in y0..y1 {
                for x in x0..x1 {
                    let i = ((y * pw + x) * 4) as usize;
                    if rgba[i..i + 4] != prev_rgba[i..i + 4] {
                        n += 1;
                    }
                }
            }
            n
        };
        for reduced in [false, true] {
            set_json_state(&app, "motion_reduce", json!(reduced));
            for _ in 0..3 {
                app.frame();
                let _ = app.ui.scene.borrow_mut().flush();
                gpu.render(&app.ui.scene.borrow(), &all).expect("warmup render");
            }
            let mut prev_rgba = gpu.readback().expect("readback");
            let (mut logo_diff, mut hand_diff) = (0, 0);
            for frame_idx in 0..8 {
                app.frame();
                let report = app.ui.scene.borrow_mut().flush();
                gpu.render(&app.ui.scene.borrow(), &report.damage).expect("incr render");
                let rgba = gpu.readback().expect("readback");
                let count_diff = |r| changed_pixels(r, &prev_rgba, &rgba);
                assert_eq!(count_diff(headline), 0, "{label} frame {frame_idx}: headline pixels flickered");
                assert_eq!(count_diff(switcher), 0, "{label} frame {frame_idx}: switcher pixels flickered");
                assert_eq!(count_diff(controls), 0, "{label} frame {frame_idx}: navigator controls pixels flickered");
                logo_diff += count_diff(logo);
                hand_diff += count_diff(hand);
                prev_rgba = rgba;
            }
            eprintln!("{label} {w}x{h} {logo:?} reduced={reduced}: {logo_diff} changed pixels, {hand_diff} in the hand");
            if reduced {
                assert_eq!(logo_diff, 0, "{label}: Captain moved with reduced motion");
            } else {
                assert!(logo_diff > 0 && hand_diff > 0, "{label}: the hand must wave on the GPU");
            }
        }
        if label == "minimum" {
            // Keep the pose frozen. Only an identity change should alter the face.
            let before = gpu.readback().expect("original identity");
            let current = state_json(&app, "navigator_random_avatar");
            let (pick_label, pick_id) = if current == "navigator_agent_16_matrix_green" {
                ("Volcanic Ruby", "navigator_agent_07_volcanic_ruby")
            } else {
                ("Matrix Green", "navigator_agent_16_matrix_green")
            };
            app.click("#home-navigator-logo");
            app.frames(12);
            let picker = app.bounds("#home-avatar-picker");
            assert_eq!(picker.intersection(all[0]), Some(picker), "picker must fit the smallest window");
            app.click(&format!("#home-avatar-picker >> role:radio \"{pick_label}\""));
            app.frames(20);
            assert_eq!(state_json(&app, "navigator_new_avatar"), pick_id);
            assert_eq!(assert_captain_stage(&mut app), logo);
            let _ = app.ui.scene.borrow_mut().flush();
            gpu.render(&app.ui.scene.borrow(), &all).expect("render new identity");
            let after = gpu.readback().expect("selected identity");
            let face = Rect {
                x: logo.x + logo.width * 0.36, y: logo.y + logo.height * 0.25,
                width: logo.width * 0.26, height: logo.height * 0.24,
            };
            let changed = changed_pixels(face, &before, &after);
            assert!(changed > (face.width * face.height * 0.5) as usize, "{pick_label} did not replace the face");
        }
        set_json_state(&app, "motion_reduce", json!(false));

        // Typing multiline text in Navigator mode must not jump the switcher above the anchored composer
        app.type_text("role:textbox \"Message\"", "Line one\nLine two\nLine three");
        for _ in 0..25 {
            app.frame();
            assert_eq!(app.bounds("#home-kind-segmented").y, switcher.y, "{label}: switcher moved");
            assert_eq!(app.bounds("#chat-composer").y, composer.y, "{label}: composer moved");
            assert!(app.shown("#home-compass"), "{label}: the horizon disappeared while folding");
            assert!(app.opacity("#home-navigator-hero") >= app.opacity("#home-headline-row"),
                "{label}: the heading should clear the Captain's path first");
        }
        assert!(!app.shown("#home-navigator-hero"));
        assert!(app.shown("#home-captain-badge"));
        assert!(!app.shown("#home-agent-badge"));
        let badge = app.bounds("#home-captain-badge");
        assert_eq!((badge.width, badge.height), (20., 20.), "{label}: the portrait must stay square");
        assert_eq!(badge.intersection(switcher), Some(badge));
        assert_navigator_clean(&app);
    }
}

#[test]
fn chat_horizon_arc_switches_agents_opens_picker_and_respects_reduced_motion() {
    use zgx_gpu::GpuRenderer;

    let (w, h) = (1240., 820.);
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/shell_fixture.luau");
    let mut app = TestApp::new(|runtime| {
        let host = crate::plugins::lend_design_system(ScriptHost::new(runtime, path.clone()), &path);
        host.shared("zgx.window.size", zgx_script::window_size_value(w, h));
        host
    });
    app.ui.scene.borrow_mut().resize(w, h);
    let mut gpu = GpuRenderer::new(w as u32, h as u32).expect("gpu");
    for font in crate::fonts() {
        font.unwrap().install(&mut gpu.text_system().borrow_mut());
    }
    gpu.install_text(&mut app.ui.scene.borrow_mut());
    app.ui.refresh_text_geometry();
    assert!(app.host.run_command("catalog_multi_agent"));
    app.frames(25);

    let arc = assert_chat_stage(&mut app);
    let zenith = app.bounds("#home-horizon-zenith");
    let add = app.bounds("#home-horizon-add");
    assert!(
        zenith.x >= arc.x && zenith.y >= arc.y && zenith.x + zenith.width <= arc.x + arc.width && zenith.y + zenith.height <= arc.y + arc.height,
        "zenith {zenith:?} must stay inside arc {arc:?}"
    );
    assert!(
        add.x >= arc.x && add.y >= arc.y && add.x + add.width <= arc.x + arc.width && add.y + add.height <= arc.y + arc.height,
        "add station {add:?} must stay inside arc {arc:?}"
    );
    assert!(app.find("#home-horizon-arc >> role:button \"Claude — Choose model\"").is_some()
        || app.find("#home-horizon-arc >> role:button \"Claude · Opus — Choose model\"").is_some());
    assert!(app.find("#home-horizon-arc >> role:button \"Switch to Codex\"").is_some());
    assert!(app.find("#home-horizon-arc >> role:button \"Switch to Gemini\"").is_some());
    assert!(app.find("#home-horizon-arc >> role:button \"Switch to Cursor\"").is_some());

    // Clicking a side station switches the active agent and promotes it to the zenith
    app.click("#home-horizon-arc >> role:button \"Switch to Codex\"");
    app.frames(20);
    assert_eq!(state_json(&app, "chat_model"), "codex/gpt-5.4");
    assert!(app.find("#home-horizon-arc >> role:button \"Switch to Claude\"").is_some());

    // Clicking the zenith opens the model picker
    app.click("#home-horizon-zenith");
    app.frames(20);
    assert!(
        app.find("role:option \"GPT-5.4 Codex\"").is_some() || app.find("role:textbox").is_some(),
        "clicking zenith must open the model picker"
    );
    app.keys("Escape");
    app.frames(15);

    // Verify GPU rendering: smooth halo breath in normal motion, zero arc pixel change under reduced motion
    let all = [Rect { x: 0., y: 0., width: w, height: h }];
    let pw = w as u32;
    let ph = h as u32;
    let headline = app.bounds("#home-headline-row");
    let switcher = app.bounds("#home-kind-segmented");
    let changed_pixels = |r: Rect, prev_rgba: &[u8], rgba: &[u8]| -> usize {
        let x0 = (r.x.max(0.) as u32).min(pw);
        let y0 = (r.y.max(0.) as u32).min(ph);
        let x1 = ((r.x + r.width).ceil().max(0.) as u32).min(pw);
        let y1 = ((r.y + r.height).ceil().max(0.) as u32).min(ph);
        let mut n = 0;
        for y in y0..y1 {
            for x in x0..x1 {
                let i = ((y * pw + x) * 4) as usize;
                if rgba[i..i + 4] != prev_rgba[i..i + 4] {
                    n += 1;
                }
            }
        }
        n
    };
    // Move focus and pointer back to the composer so resting state and reduced motion checks are clean
    app.click("role:textbox \"Message\"");
    app.frames(20);
    for reduced in [false, true] {
        set_json_state(&app, "motion_reduce", json!(reduced));
        for _ in 0..3 {
            app.frame();
            let _ = app.ui.scene.borrow_mut().flush();
            gpu.render(&app.ui.scene.borrow(), &all).expect("warmup");
        }
        let mut prev = gpu.readback().expect("readback");
        let mut arc_diff = 0usize;
        for _ in 0..8 {
            app.frame();
            let report = app.ui.scene.borrow_mut().flush();
            gpu.render(&app.ui.scene.borrow(), &report.damage).expect("incr");
            let rgba = gpu.readback().expect("readback");
            assert_eq!(changed_pixels(headline, &prev, &rgba), 0, "headline flickered");
            assert_eq!(changed_pixels(switcher, &prev, &rgba), 0, "switcher flickered");
            arc_diff += changed_pixels(arc, &prev, &rgba);
            prev = rgba;
        }
        if reduced {
            assert_eq!(arc_diff, 0, "Horizon Arc moved under reduced motion");
        } else {
            assert!(arc_diff > 0, "Horizon Arc zenith halo should gently breathe when motion is enabled");
        }
    }
    set_json_state(&app, "motion_reduce", json!(false));

    // The interactive wheel gives way to the compact horizon and selected agent.
    app.type_text("role:textbox \"Message\"", "Ship the Horizon Arc");
    app.frames(25);
    assert!(!app.shown("#home-chat-hero"));
    assert!(!app.shown("#home-headline-row"));
    assert_eq!(app.opacity("#home-chat-hero"), app.opacity("#home-headline-row"));
    assert!(app.shown("#home-compass"));
    assert!(app.shown("#home-agent-badge"));
    assert!(app.find("#home-agent-badge >> #home-badge-codex").is_some());

    // Clear draft, then click "+" station to open Providers settings
    set_json_state(&app, "chat.composer.text", json!(""));
    app.frames(25);
    assert!(app.shown("#home-chat-hero"));
    assert!(!app.shown("#home-compass"));
    assert!(!app.shown("#home-agent-badge"));
    app.click("#home-horizon-add");
    app.frames(20);
    assert!(app.find("#settings").is_some(), "clicking + station should open Settings");
}

#[test]
fn chat_horizon_arc_drag_spin_capture_wheel_and_keyboard() {
    use std::time::Duration;
    use zgx::cursor::Cursor;
    use zgx::input::{InputEvent, Key, Modifiers, PointerButton};

    let clock = zgx::clock::VirtualClock::new();
    let mut now = Duration::ZERO;
    let tick = |app: &mut TestApp, now: &mut Duration, n: usize| {
        for _ in 0..n {
            *now += Duration::from_secs_f64(1. / 60.);
            clock.advance(*now, || {});
            app.frame();
        }
    };
    let send = |app: &mut TestApp, event: InputEvent| {
        app.ui.dispatch_with_modifiers(event, Modifiers::default());
        app.settle();
    };
    let glide = |app: &mut TestApp, now: &mut Duration, from: (f32, f32), to: (f32, f32), steps: usize| {
        for i in 1..=steps {
            let t = i as f32 / steps as f32;
            let x = from.0 + (to.0 - from.0) * t;
            let y = from.1 + (to.1 - from.1) * t;
            send(app, InputEvent::PointerMove { x, y });
            tick(app, now, 1);
        }
    };

    let mut app = mount();
    assert!(app.host.run_command("catalog_multi_agent"));
    tick(&mut app, &mut now, 25);
    assert_eq!(state_json(&app, "chat_model"), "claude-code/opus");

    let arc = app.bounds("#home-horizon-arc");
    let zenith = app.bounds("#home-horizon-zenith");
    let add = app.bounds("#home-horizon-add");
    let zc = (zenith.x + zenith.width * 0.5, zenith.y + zenith.height * 0.5);
    let ac = (add.x + add.width * 0.5, add.y + add.height * 0.5);
    // Blank arc room between zenith and stations shows grab cursor; stations show pointer.
    let blank = (arc.x + 20., arc.y + arc.height - 20.);
    {
        let scene = app.ui.scene.borrow();
        assert_eq!(app.ui.input.cursor_at(&scene, blank.0, blank.1), Some(Cursor::Grab));
        assert_eq!(app.ui.input.cursor_at(&scene, zc.0, zc.1), Some(Cursor::Pointer));
        assert_eq!(app.ui.input.cursor_at(&scene, ac.0, ac.1), Some(Cursor::Pointer));
    }

    // Focus the composer first: spinning the Horizon Arc must leave caret focus in the composer.
    app.click("role:textbox \"Message\"");
    tick(&mut app, &mut now, 5);

    // 1. Slow drag starting directly ON the zenith station and ending outside the arc box:
    // pointer capture must keep tracking past the box edge, switch agent without opening picker,
    // and show Grabbing cursor while held.
    let btn = PointerButton::Primary;
    send(&mut app, InputEvent::PointerMove { x: zc.0, y: zc.1 });
    tick(&mut app, &mut now, 1);
    send(&mut app, InputEvent::PointerDown { x: zc.0, y: zc.1, button: btn });
    // Drag left ~1 station (~74px), then pause > STILL_MS so there is no flick carry, while moving below the arc box.
    glide(&mut app, &mut now, zc, (zc.0 - 76., arc.y + arc.height + 40.), 10);
    {
        let scene = app.ui.scene.borrow();
        let captured = app.ui.input.captured().expect("dragging from zenith must hold pointer capture outside the arc");
        assert_eq!(
            scene.cursor_for(captured),
            Some(Cursor::Grabbing),
            "captured station must show grabbing cursor while dragging"
        );
        assert_eq!(
            app.ui.input.cursor_at(&scene, blank.0, blank.1),
            Some(Cursor::Grabbing),
            "Horizon Arc backdrop must show grabbing cursor while held"
        );
    }
    tick(&mut app, &mut now, 6); // 100ms pause (> STILL_MS = 60ms) -> clean settle, no flick carry
    send(&mut app, InputEvent::PointerUp { x: zc.0 - 76., y: arc.y + arc.height + 40., button: btn });
    app.ui.input.forget_clicks();
    tick(&mut app, &mut now, 30);
    assert_eq!(state_json(&app, "chat_model"), "codex/gpt-5.4", "slow 1-station drag left should land on Codex");
    assert!(app.find("role:option \"GPT-5.4 Codex\"").is_none(), "drag starting on zenith must not open model picker");

    // Composer still holds keyboard focus after dragging the Horizon Arc.
    app.ui.dispatch(InputEvent::Text("hi".into()));
    app.settle();
    tick(&mut app, &mut now, 2);
    assert_eq!(state_json(&app, "chat.composer.text"), "hi", "dragging Horizon Arc must keep composer focus");
    set_json_state(&app, "chat.composer.text", json!(""));
    tick(&mut app, &mut now, 25);

    // 2. Dragging starting ON "+" turns the wheel and suppresses Settings navigation.
    send(&mut app, InputEvent::PointerMove { x: ac.0, y: ac.1 });
    tick(&mut app, &mut now, 1);
    send(&mut app, InputEvent::PointerDown { x: ac.0, y: ac.1, button: btn });
    glide(&mut app, &mut now, ac, (ac.0 - 76., ac.1), 10);
    tick(&mut app, &mut now, 6);
    send(&mut app, InputEvent::PointerUp { x: ac.0 - 76., y: ac.1, button: btn });
    app.ui.input.forget_clicks();
    tick(&mut app, &mut now, 30);
    assert_eq!(state_json(&app, "chat_model"), "gemini/2.5-pro", "drag starting on + should advance wheel to Gemini");
    assert!(app.find("#settings").is_none(), "drag starting on + must not open Settings");

    // 3. Fast flick carries momentum past the drag distance across multiple agents.
    let flick_start = (arc.x + arc.width * 0.5 + 80., zc.1);
    let flick_end = (arc.x + arc.width * 0.5 - 60., zc.1); // ~140px (~1.9 agents) in 3 frames (~50ms -> ~38 agents/s)
    send(&mut app, InputEvent::PointerMove { x: flick_start.0, y: flick_start.1 });
    tick(&mut app, &mut now, 1);
    send(&mut app, InputEvent::PointerDown { x: flick_start.0, y: flick_start.1, button: btn });
    glide(&mut app, &mut now, flick_start, flick_end, 3);
    send(&mut app, InputEvent::PointerUp { x: flick_end.0, y: flick_end.1, button: btn });
    app.ui.input.forget_clicks();
    let after_flick = state_json(&app, "chat_model");
    // 1.9 agents from Gemini (2) without carry would land on Claude (0); with carry (> 2 agents) it spins further.
    // Catch mid-spin after 4 frames by pressing and releasing on zenith without moving: must stop spin and not open picker.
    tick(&mut app, &mut now, 4);
    send(&mut app, InputEvent::PointerMove { x: zc.0, y: zc.1 });
    send(&mut app, InputEvent::PointerDown { x: zc.0, y: zc.1, button: btn });
    tick(&mut app, &mut now, 1);
    send(&mut app, InputEvent::PointerUp { x: zc.0, y: zc.1, button: btn });
    app.ui.input.forget_clicks();
    tick(&mut app, &mut now, 30);
    assert!(
        app.find("role:option \"Opus\"").is_none() && app.find("role:option \"GPT-5.4 Codex\"").is_none(),
        "catching a spinning wheel on zenith must not open the model picker (after_flick={after_flick})"
    );

    // Reset to Claude via explicit model state and verify flick lands past 1-step carry cleanly when uncaught.
    set_json_state(&app, "chat_model", json!("claude-code/opus"));
    tick(&mut app, &mut now, 30);
    let mid_start = (zc.0 + 30., zc.1);
    let mid_end = (zc.0 - 40., zc.1); // ~70px (~0.95 agents) in 4 frames (~67ms -> ~14 agents/s -> carries ~4+ agents)
    send(&mut app, InputEvent::PointerMove { x: mid_start.0, y: mid_start.1 });
    tick(&mut app, &mut now, 1);
    send(&mut app, InputEvent::PointerDown { x: mid_start.0, y: mid_start.1, button: btn });
    glide(&mut app, &mut now, mid_start, mid_end, 4);
    send(&mut app, InputEvent::PointerUp { x: mid_end.0, y: mid_end.1, button: btn });
    app.ui.input.forget_clicks();
    tick(&mut app, &mut now, 80);
    assert_ne!(
        state_json(&app, "chat_model"),
        "codex/gpt-5.4",
        "fast flick across ~1 station must carry past the immediate neighbor"
    );

    // 4. Micro-jitter below SLOP (< 4px) on a station still counts as a click.
    set_json_state(&app, "chat_model", json!("claude-code/opus"));
    tick(&mut app, &mut now, 30);
    let codex_btn = app.bounds("#home-horizon-arc >> role:button \"Switch to Codex\"");
    let cc = (codex_btn.x + codex_btn.width * 0.5, codex_btn.y + codex_btn.height * 0.5);
    send(&mut app, InputEvent::PointerMove { x: cc.0, y: cc.1 });
    send(&mut app, InputEvent::PointerDown { x: cc.0, y: cc.1, button: btn });
    send(&mut app, InputEvent::PointerMove { x: cc.0 + 2., y: cc.1 });
    send(&mut app, InputEvent::PointerUp { x: cc.0 + 2., y: cc.1, button: btn });
    app.ui.input.forget_clicks();
    tick(&mut app, &mut now, 25);
    assert_eq!(state_json(&app, "chat_model"), "codex/gpt-5.4", "press with <SLOP jitter must still click station");

    // 5. Horizontal trackpad / wheel scroll over the arc turns and settles onto the next agent.
    send(&mut app, InputEvent::Scroll { x: zc.0, y: zc.1, delta_x: 78., delta_y: 0. });
    tick(&mut app, &mut now, 15); // 250ms (> WHEEL_SETTLE_MS = 140ms) + settle
    tick(&mut app, &mut now, 25);
    assert_eq!(state_json(&app, "chat_model"), "gemini/2.5-pro", "horizontal scroll over arc should advance to Gemini");

    // 6. Focused station supports ArrowRight / ArrowLeft rotation.
    let zenith_node = app.find("#home-horizon-zenith").expect("zenith node");
    app.ui.input.focus(&app.ui.scene, Some(zenith_node));
    app.settle();
    app.key_with(Key::ArrowRight, Modifiers::default());
    tick(&mut app, &mut now, 25);
    assert_eq!(state_json(&app, "chat_model"), "cursor/auto", "ArrowRight on focused station should step forward");
    app.key_with(Key::ArrowLeft, Modifiers::default());
    tick(&mut app, &mut now, 25);
    assert_eq!(state_json(&app, "chat_model"), "gemini/2.5-pro", "ArrowLeft on focused station should step backward");

    // 7. Reduced motion snaps directly without flick carry.
    set_json_state(&app, "motion_reduce", json!(true));
    set_json_state(&app, "chat_model", json!("claude-code/opus"));
    tick(&mut app, &mut now, 5);
    send(&mut app, InputEvent::PointerMove { x: zc.0, y: zc.1 });
    send(&mut app, InputEvent::PointerDown { x: zc.0, y: zc.1, button: btn });
    glide(&mut app, &mut now, zc, (zc.0 - 76., zc.1), 2); // fast flick under reduced motion
    send(&mut app, InputEvent::PointerUp { x: zc.0 - 76., y: zc.1, button: btn });
    app.ui.input.forget_clicks();
    tick(&mut app, &mut now, 5);
    assert_eq!(
        state_json(&app, "chat_model"),
        "codex/gpt-5.4",
        "under reduced motion, a fast flick across 1 station must snap directly without extra carry"
    );
    set_json_state(&app, "motion_reduce", json!(false));

    // 8. Single-agent catalog disables turning and does not show grab cursor on empty arc space.
    let single = json!({
        "state": "ready",
        "complete": true,
        "harnesses": [{ "id": "claude-code", "label": "Claude", "mark": "claude" }],
        "models": [{ "value": "claude-code/opus", "label": "Opus", "harness": "claude-code", "default": true }]
    });
    set_json_state(&app, "chat.catalog", single);
    tick(&mut app, &mut now, 10);
    {
        let scene = app.ui.scene.borrow();
        assert_ne!(
            app.ui.input.cursor_at(&scene, blank.0, blank.1),
            Some(Cursor::Grab),
            "single agent should not show grab cursor on Horizon Arc"
        );
    }
}

#[test]
fn navigator_mission_accessible_from_cmd_r_panel_home() {
    let mut app = mount();

    // Standard (non-Navigator) chat: Cmd+R opens Panel Home without a Mission choice
    app.click("#shell-sidebar >> role:button \"Fix the build\"");
    app.frames(20);
    assert!(app.host.run_command("shell.toggle_files"));
    app.frames(30);
    assert!(app.find("#panel-open-files").is_some(), "Panel Home should show standard choices");
    assert!(
        app.find("#panel-open-mission").is_none(),
        "Standard chat Panel Home must not show Mission choice"
    );

    // Close panel, then turn this session into a Navigator chat
    assert!(app.host.run_command("shell.toggle_files"));
    app.frames(30);
    app.host
        .shared("chat.session", zgx_script::Value::Nil)
        .set(
            zgx_script::Value::from_json(
                r#"{
                    "id": "a1",
                    "state": "ready",
                    "title": "Fix the build",
                    "kind": "navigator",
                    "access": "full-access",
                    "navigator": {
                        "crewPresetId": "auto-crew",
                        "avatar": "navigator_agent_07_volcanic_ruby"
                    },
                    "mission": {
                        "missionId": "m-cmd-r",
                        "goal": "Verify Cmd+R Mission access",
                        "wave": 1,
                        "status": "active",
                        "updatedAt": "2026-12-21T19:00:00Z",
                        "tasks": []
                    }
                }"#,
            )
            .expect("valid navigator session json"),
        );
    app.frames(25);
    assert!(app.find("#mission-board-tab").is_some(), "Mission Board auto-opens for Navigator");

    // Close the Mission tab (Cmd+W / close) so the panel returns to Panel Home (or closes)
    assert!(app.host.run_command("shell.close"));
    app.frames(25);
    assert!(app.find("#mission-board-tab").is_none(), "Mission tab should close");

    // If panel closed with last tab, press Cmd+R (shell.toggle_files) to reopen Panel Home
    if app.find("#panel-open-files").is_none() {
        assert!(app.host.run_command("shell.toggle_files"));
        app.frames(30);
    }
    assert!(
        app.find("#panel-open-mission").is_some(),
        "Navigator Panel Home opened via Cmd+R must expose Mission choice"
    );
    assert!(
        app.find("#panel-open-mission >> \"Mission\"").is_some(),
        "Mission choice should display label"
    );
    assert!(
        app.find("#panel-open-mission >> \"M\"").is_some(),
        "Mission choice should show M keyboard shortcut"
    );

    // Clicking Mission opens the Mission Board tab
    app.click("#panel-open-mission");
    app.frames(25);
    assert!(
        app.find("#mission-board-tab").is_some(),
        "Clicking Mission on Navigator Panel Home should open Mission Board"
    );

    // Opening '+' (New Tab) and pressing 'm' activates the existing Mission tab without duplicating it
    app.click("role:button \"New Tab\"");
    app.frames(20);
    assert!(app.find("#panel-open-mission").is_some(), "Mission choice should show on + New Tab page");
    app.keys("m");
    app.frames(25);
    assert!(app.find("#mission-board-tab").is_some(), "Pressing M on Navigator Panel Home should focus Mission Board");
    let panel_json = state_json(&app, "panel_sessions");
    let mission_tabs = panel_json["chat:a1"]["tabs"]
        .as_array()
        .expect("chat:a1 tabs")
        .iter()
        .filter(|t| t["kind"].as_str() == Some("mission"))
        .count();
    assert_eq!(mission_tabs, 1, "Mission choice must reuse existing Mission tab instead of duplicating");
    assert_navigator_clean(&app);

    // Command palette (Cmd+K) also exposes Open Mission Board for Navigator chats
    assert!(app.host.run_command("shell.palette"));
    app.frames(20);
    app.type_text("role:textbox \"Search\"", "Mission");
    app.frames(15);
    assert!(
        app.find("role:option >> \"Open Mission Board\"").is_some()
            || app.find("\"Open Mission Board\"").is_some(),
        "Command palette should expose Open Mission Board when in a Navigator chat"
    );
    app.keys("Escape");
    app.frames(15);
    assert_eq!(app.error(), None);
}

#[test]
fn horizon_bundles_and_defaults_to_exo_2_and_azeret_mono() {
    use crate::plugins::{live, looks, official};

    // Every bundled font (including Exo 2 and Azeret Mono faces) must parse cleanly.
    let parsed: Vec<_> = crate::fonts().collect::<Result<Vec<_>, _>>().expect("all bundled fonts parse");
    assert!(parsed.len() >= 20, "expected Geist, Exo 2, Azeret Mono, and Instrument Serif faces");

    let ui = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui");
    let root = tempfile::tempdir().expect("tempdir");
    let templates = root.path().join("templates");
    live::sync_zeron(&ui, &templates).expect("sync_zeron");
    let installed = official::install(&ui, &templates);
    assert!(installed.iter().any(|id| id == "cielon-horizon"));

    // Horizon's theme.luau contributes font tokens only (no extra theme entry).
    let look = looks::Cache::default().look(&templates, "cielon-horizon");
    for scheme in ["light", "dark"] {
        assert_eq!(look[scheme]["tokens"]["font"]["sans"], "Exo 2", "{scheme}");
        assert_eq!(look[scheme]["tokens"]["font"]["mono"], "Azeret Mono", "{scheme}");
        assert!(look[scheme].get("palette").is_none(), "{scheme} must not add a palette");
    }

    // Mount composed Horizon shell and verify resolved theme tokens & Appearance defaults.
    live::compose(&templates, "cielon-horizon", &Default::default(), false).expect("compose cielon-horizon");
    let live_dir = templates.join(live::LIVE);
    for entry in std::fs::read_dir(&ui).expect("read ui dir").flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(".luau") && !live_dir.join(&name).exists() {
            std::fs::copy(entry.path(), live_dir.join(&name)).expect("copy fixture");
        }
    }
    let fixture = live_dir.join("shell_fixture.luau");
    let mut horizon = TestApp::new(|runtime| {
        crate::plugins::lend_design_system(ScriptHost::new(runtime, fixture.clone()), &fixture)
    });
    horizon.ui.scene.borrow_mut().resize(1240., 860.);
    horizon.frames(30);
    assert!(horizon.host.run_command("settings_stub.read_theme"));
    horizon.frames(5);
    let t = state_json(&horizon, "settings_stub_window_theme");
    assert_eq!(t["theme_sans"], "Exo 2", "Horizon default sans token must resolve to Exo 2");
    assert_eq!(t["theme_mono"], "Azeret Mono", "Horizon default mono token must resolve to Azeret Mono");
    assert_eq!(t["code_family"], "Azeret Mono", "Horizon code_family() must default to Azeret Mono");
    assert_eq!(t["sans"], serde_json::Value::Null, "no explicit user font override yet");
    assert_eq!(t["mono"], serde_json::Value::Null, "no explicit user font override yet");

    // Appearance pickers show Default (Exo 2) and Default (Azeret Mono).
    assert!(horizon.host.run_command("settings_stub.sign_in"));
    assert!(horizon.host.run_command("shell.settings"));
    horizon.frames(25);
    horizon.click("#settings-nav >> role:tab \"Appearance\"");
    horizon.frames(30);
    assert!(
        horizon.find("#settings-page >> role:button \"Interface font\" >> \"Default (Exo 2)\"").is_some(),
        "Horizon Interface font picker must advertise Default (Exo 2)"
    );
    assert!(
        horizon.find("#settings-page >> role:button \"Code font\" >> \"Default (Azeret Mono)\"").is_some(),
        "Horizon Code font picker must advertise Default (Azeret Mono)"
    );
    assert_eq!(horizon.error(), None);

    // Default Cielon v3 remains Geist / Geist Mono.
    let base_fixture = ui.join("shell_fixture.luau");
    let default_app = TestApp::new(|runtime| {
        crate::plugins::lend_design_system(ScriptHost::new(runtime, base_fixture.clone()), &base_fixture)
    });
    default_app.ui.scene.borrow_mut().resize(1240., 860.);
    default_app.frames(30);
    assert!(default_app.host.run_command("settings_stub.read_theme"));
    default_app.frames(5);
    let dt = state_json(&default_app, "settings_stub_window_theme");
    assert_eq!(dt["theme_sans"], "Geist", "Default Cielon v3 sans must remain Geist");
    assert_eq!(dt["theme_mono"], "Geist Mono", "Default Cielon v3 mono must remain Geist Mono");
    assert_eq!(dt["code_family"], "Geist Mono");
}
